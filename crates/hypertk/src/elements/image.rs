//! HyperTK, no upstream counterpart: `Image` and `Icon`. Group A
//! (tk-items).
//!
//! **Image** loads through the thread's `hypertk_image::ImageLoader`
//! (`elements::image_loader`), always asynchronously (QML's `asynchronous:
//! true`; there is no blocking load): a change of `source` or of the decode
//! size starts a load (dropping the previous `LoadHandle` cancels it),
//! `status` is `Loading` until the callback, then `Ready` (the pixmap is
//! uploaded with `Renderer::create_texture(Rgba8Premultiplied, mipmap)` at
//! the next sync) or `Error`. The decode size in device pixels is
//! `source_size × window scale` when `source_size` is set, else the image's
//! own size (SVG: its intrinsic size × the window's integer buffer scale).
//! `implicit_width/height` are the decoded size ÷ window scale. The node is
//! an `ImageNode` with `fill_mode`, `smooth`, `mipmap`. The texture is
//! dropped when the item leaves its window or the source changes.
//!
//! **Icon** is either a Material Symbols glyph (`IconSource::Symbol`: the
//! name is shaped as text in `symbol_family`, whose ligatures turn it into
//! one glyph, with the variable axes `FILL` = filled ? 1 : 0, `wght` =
//! weight, `GRAD` = grade, `opsz` = optical size or `max(20, min(48,
//! size))` (hyper-shell's `Widgets/Icon.qml`), centred in a `size` square,
//! in `color`), or a freedesktop theme icon (`IconSource::Theme`: a name or
//! absolute path loaded as `ImageSource::Icon` at `size × scale` device
//! pixels, drawn `PreserveAspectFit`). `implicit_width = implicit_height =
//! size`. A symbol whose ligature is missing (the shaped run is not one
//! glyph) shows nothing and has status `Error`.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use hypertk_core::geom::{Color, Point, Rect, Size};
use hypertk_image::{ImageError, ImageSource, LoadHandle, LoadRequest, Pixmap};
use hypertk_render::{Renderer, Texture, TextureFormat};
use hypertk_scene::{FillMode, ImageNode, NodeId, NodeKind, TextNode, TextureId};
use hypertk_text::{Family, ParagraphStyle, RichText, Tag, TextLayout, TextStyle, Variation};

use crate::elements::text::TextSlot;
use crate::item::{Item, ItemContent, SyncContext};
use crate::reactive::{Memo, Prop, batch, watch};

/// The state of an image (QML `Image.status`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum ImageStatus {
    /// No source.
    #[default]
    Null,
    /// Loading.
    Loading,
    /// Loaded and shown.
    Ready,
    /// The load failed (logged at `debug`).
    Error,
}

/// A decoded image, its upload and its node (shared by `Image` and theme
/// `Icon`s).
#[derive(Default)]
pub(crate) struct Picture {
    pixmap: RefCell<Option<Arc<Pixmap>>>,
    /// Bumped for every new pixmap.
    generation: Cell<u64>,
    texture: RefCell<Option<(Texture, u64, bool)>>,
    node: Cell<Option<NodeId>>,
    handle: RefCell<Option<LoadHandle>>,
}

impl Picture {
    /// The texture of the current pixmap, uploading it first.
    pub(crate) fn ensure_texture(
        &self,
        renderer: &mut Renderer,
        mipmap: bool,
    ) -> Option<(TextureId, (u32, u32))> {
        let pixmap = self.pixmap.borrow().clone()?;
        let generation = self.generation.get();
        let current = self
            .texture
            .borrow()
            .as_ref()
            .is_some_and(|(_, g, m)| *g == generation && *m == mipmap);
        if !current {
            let texture = match renderer.create_texture(
                pixmap.width,
                pixmap.height,
                TextureFormat::Rgba8Premultiplied,
                &pixmap.data,
                mipmap,
            ) {
                Ok(texture) => texture,
                Err(e) => {
                    log::warn!("image upload failed: {e}");
                    return None;
                }
            };
            *self.texture.borrow_mut() = Some((texture, generation, mipmap));
        }
        self.texture
            .borrow()
            .as_ref()
            .map(|(texture, _, _)| (texture.id(), texture.size()))
    }

    /// Shows the image in `rect` (or nothing) under the content group.
    fn show(
        &self,
        cx: &mut SyncContext<'_>,
        rect: Rect,
        fill_mode: FillMode,
        smooth: bool,
        mipmap: bool,
    ) {
        let texture = match cx.renderer.as_deref_mut() {
            Some(renderer) => self.ensure_texture(renderer, mipmap),
            None => None,
        };
        let node = texture.map(|(texture, texture_size)| ImageNode {
            rect,
            texture,
            texture_size,
            source_rect: None,
            fill_mode,
            smooth,
            mipmap,
            tint: Color::WHITE,
        });
        let existing = self.node.get().filter(|id| cx.scene.contains(*id));
        match (node, existing) {
            (Some(node), Some(id)) => {
                let kind = NodeKind::Image(node);
                if *cx.scene.kind(id) != kind {
                    cx.scene.set_kind(id, kind);
                }
            }
            (Some(node), None) => {
                let parent = cx.content;
                self.node
                    .set(Some(cx.scene.append(parent, NodeKind::Image(node))));
            }
            (None, Some(id)) => {
                cx.scene.remove(id);
                self.node.set(None);
            }
            (None, None) => {}
        }
    }

    fn forget(&self) {
        self.node.set(None);
        drop(self.texture.borrow_mut().take());
    }

    fn clear(&self) {
        drop(self.handle.borrow_mut().take());
        *self.pixmap.borrow_mut() = None;
        self.generation.set(self.generation.get() + 1);
    }

    fn set(&self, pixmap: Arc<Pixmap>) {
        *self.pixmap.borrow_mut() = Some(pixmap);
        self.generation.set(self.generation.get() + 1);
    }
}

/// Starts a load of `request` into `picture`; `done` gets the result (at
/// once when cached). Returns false without a loader.
fn start_load(
    picture: &Rc<Picture>,
    request: LoadRequest,
    done: impl Fn(&Picture, Result<Arc<Pixmap>, ImageError>) + 'static,
) -> bool {
    let Some(loader) = crate::elements::image_loader() else {
        picture.clear();
        return false;
    };
    picture.clear();
    if let Some(pixmap) = loader.cached(&request) {
        done(picture, Ok(pixmap));
        return true;
    }
    let weak: Weak<Picture> = Rc::downgrade(picture);
    let handle = loader.load(request, move |result| {
        if let Some(picture) = weak.upgrade() {
            drop(picture.handle.borrow_mut().take());
            batch(|| done(&picture, result));
        }
    });
    *picture.handle.borrow_mut() = Some(handle);
    true
}

/// The window's scale for an item (tracked; 1 without a window).
fn window_scale(item: &Item) -> f64 {
    item.window().map_or(1.0, |window| window.scale())
}

/// The content of an [`Image`].
struct ImageContent {
    picture: Rc<Picture>,
    fill_mode: Prop<FillMode>,
    smooth: Prop<bool>,
    mipmap: Prop<bool>,
    /// Bumped when a load finishes (sync reads it).
    loaded: Prop<u64>,
}

impl ItemContent for ImageContent {
    fn sync(&self, item: &Item, cx: &mut SyncContext<'_>) {
        let _ = self.loaded.get();
        let rect = Rect::new(0.0, 0.0, item.width.get(), item.height.get());
        self.picture.show(
            cx,
            rect,
            self.fill_mode.get(),
            self.smooth.get(),
            self.mipmap.get(),
        );
    }

    fn detach_nodes(&self) {
        self.picture.forget();
    }

    fn semantics(&self, item: &Item, out: &mut crate::semantics::Semantics) {
        if !item.accessible().name.get().is_empty() {
            out.role = hypertk_a11y::Role::Image;
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The props of an [`Image`].
pub struct ImageData {
    /// The item.
    pub item: Item,
    /// What to show.
    pub source: Prop<Option<ImageSource>>,
    /// The size to decode at, in logical px (QML `sourceSize`).
    pub source_size: Prop<Option<Size>>,
    /// How the image fills the item (default `Stretch`).
    pub fill_mode: Prop<FillMode>,
    /// Linear filtering (default true).
    pub smooth: Prop<bool>,
    /// Mipmaps for downscaling (default false).
    pub mipmap: Prop<bool>,
    /// The load state (read-only).
    pub status: Memo<ImageStatus>,
    /// The decoded size in device px (read-only).
    pub source_dimensions: Memo<Option<(u32, u32)>>,
    content: Rc<ImageContent>,
}

impl ImageData {
    /// The texture of the loaded image (uploaded on first use), for shader
    /// effects; `None` until `Ready`.
    pub(crate) fn texture(&self, renderer: &mut Renderer) -> Option<(TextureId, (u32, u32))> {
        self.content
            .picture
            .ensure_texture(renderer, self.mipmap.get_untracked())
    }

    /// Bumped when a load finishes (tracked).
    pub(crate) fn load_generation(&self) -> u64 {
        self.content.loaded.get()
    }
}

element_handle! {
    /// A raster or SVG image (QML `Image`).
    Image => ImageData
}

impl Image {
    /// An image without source.
    pub fn new() -> Image {
        batch(|| {
            let item = Item::new();
            let source: Prop<Option<ImageSource>> = Prop::new(None);
            let source_size: Prop<Option<Size>> = Prop::new(None);
            let fill_mode = Prop::new(FillMode::Stretch);
            let smooth = Prop::new(true);
            let mipmap = Prop::new(false);
            let status = Prop::new(ImageStatus::Null);
            let dimensions: Prop<Option<(u32, u32)>> = Prop::new(None);
            let content = Rc::new(ImageContent {
                picture: Rc::new(Picture::default()),
                fill_mode: fill_mode.clone(),
                smooth: smooth.clone(),
                mipmap: mipmap.clone(),
                loaded: Prop::new(0),
            });
            item.set_content(content.clone());

            let key = {
                let (source, source_size, item) =
                    (source.clone(), source_size.clone(), item.downgrade());
                move || {
                    let scale = item.upgrade().map_or(1.0, |item| window_scale(&item));
                    let _ = crate::elements::image_loader_version();
                    (source.get(), source_size.get(), scale)
                }
            };
            let action = {
                let item = item.downgrade();
                let (content, status, dimensions) =
                    (content.clone(), status.clone(), dimensions.clone());
                move |(source, source_size, scale): (Option<ImageSource>, Option<Size>, f64)| {
                    let Some(item) = item.upgrade() else {
                        return;
                    };
                    let picture = &content.picture;
                    let Some(source) = source else {
                        picture.clear();
                        status.set(ImageStatus::Null);
                        dimensions.set(None);
                        item.implicit_width.set(0.0);
                        item.implicit_height.set(0.0);
                        content.loaded.update(|g| *g += 1);
                        return;
                    };
                    let size = source_size.map(|size| {
                        (
                            (f64::from(size.width) * scale).round().max(1.0) as u32,
                            (f64::from(size.height) * scale).round().max(1.0) as u32,
                        )
                    });
                    let request = LoadRequest {
                        source,
                        size,
                        scale: scale.ceil().max(1.0) as u32,
                    };
                    let (weak, loaded) = (item.downgrade(), content.loaded.clone());
                    let (status_done, dimensions_done) = (status.clone(), dimensions.clone());
                    let started = start_load(picture, request, move |picture, result| {
                        match result {
                            Ok(pixmap) => {
                                let (width, height) = (pixmap.width, pixmap.height);
                                picture.set(pixmap);
                                dimensions_done.set(Some((width, height)));
                                if let Some(item) = weak.upgrade() {
                                    let scale = scale as f32;
                                    item.implicit_width.set(width as f32 / scale);
                                    item.implicit_height.set(height as f32 / scale);
                                }
                                status_done.set(ImageStatus::Ready);
                            }
                            Err(e) => {
                                log::debug!("image load failed: {e}");
                                dimensions_done.set(None);
                                status_done.set(ImageStatus::Error);
                            }
                        }
                        loaded.update(|g| *g += 1);
                    });
                    if !started {
                        status.set(ImageStatus::Null);
                        dimensions.set(None);
                    } else if content.picture.pixmap.borrow().is_none() {
                        // Not answered from the cache.
                        status.set(ImageStatus::Loading);
                    }
                    content.loaded.update(|g| *g += 1);
                }
            };
            item.scope().add(watch(key, action).into_subscription());

            let data = ImageData {
                source,
                source_size,
                fill_mode,
                smooth,
                mipmap,
                status: status.read_only(),
                source_dimensions: dimensions.read_only(),
                content,
                item,
            };
            let item = &data.item;
            item.own(&data.source);
            item.own(&data.source_size);
            item.own(&data.fill_mode);
            item.own(&data.smooth);
            item.own(&data.mipmap);
            item.own(data.status.prop());
            item.own(data.source_dimensions.prop());
            Image(Rc::new(data))
        })
    }

    /// An image of `source`.
    pub fn with_source(source: ImageSource) -> Image {
        let image = Image::new();
        image.source.set(Some(source));
        image
    }
}

impl Default for Image {
    fn default() -> Self {
        Image::new()
    }
}

/// What an [`Icon`] shows.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub enum IconSource {
    /// Nothing.
    #[default]
    None,
    /// A Material Symbols name (`battery_full`).
    Symbol(String),
    /// A freedesktop icon name (`firefox`) or an absolute path.
    Theme(String),
}

/// The props of an [`Icon`].
pub struct IconData {
    /// The item.
    pub item: Item,
    /// What to show.
    pub source: Prop<IconSource>,
    /// The square's side in px (default 24).
    pub size: Prop<f32>,
    /// The glyph's colour (symbols; default black).
    pub color: Prop<Color>,
    /// The filled variant (`FILL` 1).
    pub filled: Prop<bool>,
    /// `wght` (default 400).
    pub weight: Prop<f32>,
    /// `GRAD` (default 0).
    pub grade: Prop<f32>,
    /// `opsz` (`None`: `max(20, min(48, size))`).
    pub optical_size: Prop<Option<f32>>,
    /// The symbols font family (default `"Material Symbols Rounded"`).
    pub symbol_family: Prop<String>,
    /// The load state (read-only).
    pub status: Memo<ImageStatus>,
}

element_handle! {
    /// A Material Symbols or freedesktop icon.
    Icon => IconData
}

/// A symbol glyph's layout compared by content.
#[derive(Clone)]
struct GlyphRef(Rc<TextLayout>);

impl PartialEq for GlyphRef {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0) || *self.0 == *other.0
    }
}

/// The optical size of a symbol: `opsz` or `max(20, min(48, size))`
/// (hyper-shell's `Widgets/Icon.qml`).
pub(crate) fn optical_size(size: f32, optical: Option<f32>) -> f32 {
    optical.unwrap_or_else(|| size.clamp(20.0, 48.0))
}

/// The variable axes of a symbol.
pub(crate) fn symbol_variations(
    filled: bool,
    weight: f32,
    grade: f32,
    optical: f32,
) -> Vec<Variation> {
    vec![
        Variation {
            tag: Tag::new(b"FILL"),
            value: if filled { 1.0 } else { 0.0 },
        },
        Variation {
            tag: Tag::new(b"wght"),
            value: weight,
        },
        Variation {
            tag: Tag::new(b"GRAD"),
            value: grade,
        },
        Variation {
            tag: Tag::new(b"opsz"),
            value: optical,
        },
    ]
}

/// The content of an [`Icon`].
struct IconContent {
    source: Prop<IconSource>,
    color: Prop<Color>,
    /// The symbol's layout when its ligature formed one glyph.
    glyph: Memo<Option<GlyphRef>>,
    picture: Rc<Picture>,
    loaded: Prop<u64>,
    text: TextSlot,
}

impl ItemContent for IconContent {
    fn sync(&self, item: &Item, cx: &mut SyncContext<'_>) {
        let source = self.source.get();
        match source {
            IconSource::Symbol(_) => {
                self.picture
                    .show(cx, Rect::ZERO, FillMode::Stretch, true, false);
                let node = self.glyph.get().map(|glyph| {
                    let layout = &glyph.0;
                    let width = item.width.get();
                    let height = item.height.get();
                    TextNode {
                        origin: Point::new(
                            (width - layout.size.width) / 2.0,
                            (height - layout.size.height) / 2.0,
                        ),
                        runs: layout.runs.clone().into(),
                        color: self.color.get(),
                        decorations: Vec::new(),
                    }
                });
                let parent = cx.content;
                self.text.show(cx, parent, node);
            }
            IconSource::Theme(_) => {
                let parent = cx.content;
                self.text.show(cx, parent, None);
                let _ = self.loaded.get();
                let rect = Rect::new(0.0, 0.0, item.width.get(), item.height.get());
                self.picture
                    .show(cx, rect, FillMode::PreserveAspectFit, true, false);
            }
            IconSource::None => {
                let parent = cx.content;
                self.text.show(cx, parent, None);
                self.picture
                    .show(cx, Rect::ZERO, FillMode::Stretch, true, false);
            }
        }
    }

    fn detach_nodes(&self) {
        self.text.forget();
        self.picture.forget();
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Icon {
    /// An empty icon.
    pub fn new() -> Icon {
        batch(|| {
            let item = Item::new();
            let source = Prop::new(IconSource::None);
            let size = Prop::new(24.0f32);
            let color = Prop::new(Color::BLACK);
            let filled = Prop::new(false);
            let weight = Prop::new(400.0f32);
            let grade = Prop::new(0.0f32);
            let optical: Prop<Option<f32>> = Prop::new(None);
            let symbol_family = Prop::new("Material Symbols Rounded".to_owned());
            let status = Prop::new(ImageStatus::Null);

            let glyph = {
                let (source, size, filled, weight, grade, optical, family) = (
                    source.clone(),
                    size.clone(),
                    filled.clone(),
                    weight.clone(),
                    grade.clone(),
                    optical.clone(),
                    symbol_family.clone(),
                );
                Memo::new(move || {
                    let IconSource::Symbol(name) = source.get() else {
                        return None;
                    };
                    let size = size.get();
                    let style = TextStyle {
                        families: vec![Family::Name(family.get())],
                        size,
                        variations: symbol_variations(
                            filled.get(),
                            weight.get(),
                            grade.get(),
                            optical_size(size, optical.get()),
                        ),
                        ..TextStyle::default()
                    };
                    let layout = crate::elements::layout_text(
                        &RichText::plain(&name),
                        &style,
                        &ParagraphStyle::default(),
                    );
                    let one_glyph = layout.runs.len() == 1 && layout.runs[0].glyphs.len() == 1;
                    one_glyph.then(|| GlyphRef(Rc::new(layout)))
                })
            };
            {
                let size = size.clone();
                item.implicit_width.bind({
                    let size = size.clone();
                    move || size.get()
                });
                item.implicit_height.bind(move || size.get());
            }
            let content = Rc::new(IconContent {
                source: source.clone(),
                color: color.clone(),
                glyph: glyph.clone(),
                picture: Rc::new(Picture::default()),
                loaded: Prop::new(0),
                text: TextSlot::default(),
            });
            item.set_content(content.clone());

            let key = {
                let (source, size, glyph, item) = (
                    source.clone(),
                    size.clone(),
                    glyph.clone(),
                    item.downgrade(),
                );
                move || {
                    let source = source.get();
                    let symbol_ok = match source {
                        IconSource::Symbol(_) => glyph.with(Option::is_some),
                        _ => false,
                    };
                    let scale = item.upgrade().map_or(1.0, |item| window_scale(&item));
                    let _ = crate::elements::image_loader_version();
                    (source, size.get(), scale, symbol_ok)
                }
            };
            let action = {
                let (content, status) = (content.clone(), status.clone());
                move |(source, size, scale, symbol_ok): (IconSource, f32, f64, bool)| {
                    let picture = &content.picture;
                    match source {
                        IconSource::None => {
                            picture.clear();
                            status.set(ImageStatus::Null);
                        }
                        IconSource::Symbol(_) => {
                            picture.clear();
                            status.set(if symbol_ok {
                                ImageStatus::Ready
                            } else {
                                ImageStatus::Error
                            });
                        }
                        IconSource::Theme(name) => {
                            let pixels = (f64::from(size) * scale).round().max(1.0) as u32;
                            let source = if name.starts_with('/') {
                                ImageSource::Path(name.into())
                            } else {
                                ImageSource::Icon(name)
                            };
                            let request = LoadRequest {
                                source,
                                size: Some((pixels, pixels)),
                                scale: scale.ceil().max(1.0) as u32,
                            };
                            let (status_done, loaded) = (status.clone(), content.loaded.clone());
                            let started = start_load(picture, request, move |picture, result| {
                                match result {
                                    Ok(pixmap) => {
                                        picture.set(pixmap);
                                        status_done.set(ImageStatus::Ready);
                                    }
                                    Err(e) => {
                                        log::debug!("icon load failed: {e}");
                                        status_done.set(ImageStatus::Error);
                                    }
                                }
                                loaded.update(|g| *g += 1);
                            });
                            if !started {
                                status.set(ImageStatus::Null);
                            } else if picture.pixmap.borrow().is_none() {
                                status.set(ImageStatus::Loading);
                            }
                        }
                    }
                    content.loaded.update(|g| *g += 1);
                }
            };
            item.scope().add(watch(key, action).into_subscription());

            let data = IconData {
                source,
                size,
                color,
                filled,
                weight,
                grade,
                optical_size: optical,
                symbol_family,
                status: status.read_only(),
                item,
            };
            let item = &data.item;
            item.own(&data.source);
            item.own(&data.size);
            item.own(&data.color);
            item.own(&data.filled);
            item.own(&data.weight);
            item.own(&data.grade);
            item.own(&data.optical_size);
            item.own(&data.symbol_family);
            item.own(data.status.prop());
            Icon(Rc::new(data))
        })
    }

    /// A Material Symbols icon.
    pub fn symbol(name: &str) -> Icon {
        let icon = Icon::new();
        icon.source.set(IconSource::Symbol(name.to_owned()));
        icon
    }

    /// A theme icon.
    pub fn themed(name: &str) -> Icon {
        let icon = Icon::new();
        icon.source.set(IconSource::Theme(name.to_owned()));
        icon
    }
}

impl Default for Icon {
    fn default() -> Self {
        Icon::new()
    }
}
