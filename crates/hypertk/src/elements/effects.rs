//! HyperTK, no upstream counterpart: shader and effect elements. Group A
//! (tk-items).
//!
//! - **ShaderEffect**: a `ShaderNode` over the item's rectangle with a
//!   `hypertk_shaders::ShaderModule` compiled at build time (Qt's
//!   `ShaderEffect` contract, ARCHITECTURE.md section 7). Uniforms are
//!   written by name with `UniformWriter` into a buffer of the block at
//!   binding 0 (unknown names are ignored with one `log::warn!` per name);
//!   `qt_Matrix` and `qt_Opacity` are the renderer's. `UniformValue::Color`
//!   is written as a straight (not premultiplied) sRGB vec4, as
//!   hyper-shell's shaders expect. Textures: by sampler name, from an
//!   `Image` element's texture (`ShaderSource::Image`; unbound while the
//!   image is not `Ready`).
//! - **Blur**: draws its children into a `Layer` node with
//!   `Effect::Blur { radius }`.
//! - **MultiEffect**: draws its children into a `Layer` node with, in this
//!   order, `Blur { radius: blur × blur_max }` when `blur_enabled`,
//!   `Colorize { color: colorization_color with alpha × colorization }`
//!   when `colorization > 0`, and `DropShadow { offset, blur: shadow_blur ×
//!   blur_max, spread: 0, color: shadow_color with alpha × shadow_opacity }`
//!   when `shadow_enabled` (QML MultiEffect's meaning of the props;
//!   brightness, contrast, saturation and masks are not supported: use
//!   `ClippingRectangle` for rounded masks). With `auto_padding_enabled`
//!   the layer's bounds grow by the effects' reach.
//! - **Shadow**: QML's `RectangularShadow`: an analytic shadow of the
//!   item's rectangle (`Effect::RectangularShadow` on an empty `Layer`
//!   node), drawn below the item's children.
//! - **ClippingRectangle**: Quickshell's `ClippingRectangle`: a rectangle
//!   whose children are clipped to its rounded shape (a `Clip` node with
//!   the radii), the fill under the children and the border over them;
//!   with `content_inside_border` the clip is the shape inset by the
//!   border width.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use hypertk_core::geom::{Color, CornerRadii, Point, Rect, Size};
use hypertk_scene::{ClipNode, Effect, Fill, LayerNode, NodeId, NodeKind, ShaderNode};
use hypertk_shaders::{ShaderModule, UniformWriter};

use crate::elements::image::Image;
use crate::elements::rectangle::{RectSlot, corner_prop, rect_node};
use crate::item::{Item, ItemContent, SyncContext};
use crate::reactive::{Memo, Prop, batch};

/// A compiled shader module, compared by address.
#[derive(Clone, Copy, Debug)]
pub struct ShaderRef(pub &'static ShaderModule);

impl PartialEq for ShaderRef {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self.0, other.0)
    }
}

/// A uniform value.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum UniformValue {
    /// `float`.
    Float(f32),
    /// `vec2`.
    Vec2([f32; 2]),
    /// `vec3`.
    Vec3([f32; 3]),
    /// `vec4`.
    Vec4([f32; 4]),
    /// `int`.
    Int(i32),
    /// `uint`.
    Uint(u32),
    /// `bool`.
    Bool(bool),
    /// `mat4` (column-major, as GLSL).
    Mat4([[f32; 4]; 4]),
    /// `vec4` with straight sRGB-encoded r, g, b, a.
    Color(Color),
    /// `vec2` (x, y).
    Point(Point),
    /// `vec2` (width, height).
    Size(Size),
    /// `vec4` (x, y, width, height).
    Rect(Rect),
}

/// A texture for a shader's sampler.
#[derive(Clone, PartialEq, Debug)]
pub enum ShaderSource {
    /// The texture of an `Image` element.
    Image(Image),
}

/// The props of a [`ShaderEffect`].
pub struct ShaderEffectData {
    /// The item.
    pub item: Item,
    /// The fragment shader (`None`: draws nothing).
    pub shader: Prop<Option<ShaderRef>>,
    /// Blend with what is under it (default true).
    pub blending: Prop<bool>,
}

element_handle! {
    /// A custom fragment shader over the item (QML `ShaderEffect`).
    ShaderEffect => ShaderEffectData
}

/// A uniform's value: set or bound.
enum Uniform {
    Value(UniformValue),
    Bound(Memo<UniformValue>),
}

/// The content of a [`ShaderEffect`].
struct ShaderContent {
    shader: Prop<Option<ShaderRef>>,
    blending: Prop<bool>,
    uniforms: RefCell<Vec<(String, Uniform)>>,
    textures: RefCell<Vec<(String, Option<ShaderSource>)>>,
    /// Bumped by `set_uniform` and `set_texture` (sync reads it).
    revision: Prop<u64>,
    warned: RefCell<HashSet<String>>,
    node: Cell<Option<NodeId>>,
}

impl ShaderContent {
    fn warn_once(&self, what: &str, name: &str, shader: &ShaderModule) {
        if self.warned.borrow_mut().insert(format!("{what} {name}")) {
            log::warn!(
                "ShaderEffect: {} has no {what} named {name} of that type; ignored",
                shader.name
            );
        }
    }

    fn uniforms(&self, shader: &'static ShaderModule) -> Vec<u8> {
        let Some(block) = shader.block(0) else {
            return Vec::new();
        };
        let mut data = vec![0u8; block.size as usize];
        let values: Vec<(String, UniformValue)> = self
            .uniforms
            .borrow()
            .iter()
            .map(|(name, uniform)| {
                let value = match uniform {
                    Uniform::Value(value) => *value,
                    Uniform::Bound(memo) => memo.get(),
                };
                (name.clone(), value)
            })
            .collect();
        let mut writer = UniformWriter::new(block, &mut data);
        for (name, value) in values {
            let ok = match value {
                UniformValue::Float(v) => writer.set_f32(&name, v),
                UniformValue::Vec2(v) => writer.set_vec2(&name, v),
                UniformValue::Vec3(v) => writer.set_vec3(&name, v),
                UniformValue::Vec4(v) => writer.set_vec4(&name, v),
                UniformValue::Int(v) => writer.set_i32(&name, v),
                UniformValue::Uint(v) => writer.set_u32(&name, v),
                UniformValue::Bool(v) => writer.set_bool(&name, v),
                UniformValue::Mat4(v) => writer.set_mat4(&name, v),
                UniformValue::Color(c) => writer.set_vec4(&name, [c.r, c.g, c.b, c.a]),
                UniformValue::Point(p) => writer.set_vec2(&name, [p.x, p.y]),
                UniformValue::Size(s) => writer.set_vec2(&name, [s.width, s.height]),
                UniformValue::Rect(r) => writer.set_vec4(&name, [r.x, r.y, r.width, r.height]),
            };
            if !ok {
                self.warn_once("uniform", &name, shader);
            }
        }
        data
    }
}

impl ItemContent for ShaderContent {
    fn sync(&self, item: &Item, cx: &mut SyncContext<'_>) {
        let _ = self.revision.get();
        let node = self.shader.get().map(|shader| {
            let shader = shader.0;
            let uniforms = self.uniforms(shader);
            let sources: Vec<(String, Option<ShaderSource>)> = self.textures.borrow().clone();
            let mut textures = Vec::new();
            for (name, source) in sources {
                let Some(ShaderSource::Image(image)) = source else {
                    continue;
                };
                let Some(binding) = shader.texture(&name) else {
                    self.warn_once("sampler", &name, shader);
                    continue;
                };
                let _ = image.load_generation();
                if image.status.get() != crate::elements::ImageStatus::Ready {
                    continue;
                }
                if let Some(renderer) = cx.renderer.as_deref_mut()
                    && let Some((texture, _)) = image.texture(renderer)
                {
                    textures.push((binding.texture_binding, texture));
                }
            }
            ShaderNode {
                rect: Rect::new(0.0, 0.0, item.width.get(), item.height.get()),
                shader,
                uniforms,
                textures,
                blending: self.blending.get(),
            }
        });
        let existing = self.node.get().filter(|id| cx.scene.contains(*id));
        match (node, existing) {
            (Some(node), Some(id)) => {
                let kind = NodeKind::Shader(node);
                if *cx.scene.kind(id) != kind {
                    cx.scene.set_kind(id, kind);
                }
            }
            (Some(node), None) => {
                let parent = cx.content;
                self.node
                    .set(Some(cx.scene.append(parent, NodeKind::Shader(node))));
            }
            (None, Some(id)) => {
                cx.scene.remove(id);
                self.node.set(None);
            }
            (None, None) => {}
        }
    }

    fn detach_nodes(&self) {
        self.node.set(None);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl ShaderEffectData {
    fn content(&self) -> Rc<dyn ItemContent> {
        self.item.content().expect("a ShaderEffect has its content")
    }

    fn with_content<R>(&self, f: impl FnOnce(&ShaderContent) -> R) -> R {
        let content = self.content();
        let shader = content
            .as_any()
            .downcast_ref::<ShaderContent>()
            .expect("a ShaderEffect's content");
        f(shader)
    }
}

impl ShaderEffect {
    /// An effect without shader.
    pub fn new() -> ShaderEffect {
        batch(|| {
            let item = Item::new();
            let shader: Prop<Option<ShaderRef>> = Prop::new(None);
            let blending = Prop::new(true);
            item.own(&shader);
            item.own(&blending);
            item.set_content(Rc::new(ShaderContent {
                shader: shader.clone(),
                blending: blending.clone(),
                uniforms: RefCell::new(Vec::new()),
                textures: RefCell::new(Vec::new()),
                revision: Prop::new(0),
                warned: RefCell::new(HashSet::new()),
                node: Cell::new(None),
            }));
            ShaderEffect(Rc::new(ShaderEffectData {
                item,
                shader,
                blending,
            }))
        })
    }

    /// An effect with `shader`.
    pub fn with_shader(shader: &'static ShaderModule) -> ShaderEffect {
        let effect = ShaderEffect::new();
        effect.shader.set(Some(ShaderRef(shader)));
        effect
    }

    /// Sets a uniform of the block at binding 0 (replaces a binding of the
    /// same name).
    pub fn set_uniform(&self, name: &str, value: UniformValue) {
        self.put_uniform(name, Uniform::Value(value));
    }

    /// Binds a uniform to a closure (tracked like a prop binding).
    pub fn bind_uniform(&self, name: &str, value: impl Fn() -> UniformValue + 'static) {
        let memo = Memo::new(value);
        self.item.own(memo.prop());
        self.put_uniform(name, Uniform::Bound(memo));
    }

    fn put_uniform(&self, name: &str, uniform: Uniform) {
        self.with_content(|content| {
            {
                let mut uniforms = content.uniforms.borrow_mut();
                match uniforms.iter_mut().find(|(n, _)| n == name) {
                    Some(slot) => slot.1 = uniform,
                    None => uniforms.push((name.to_owned(), uniform)),
                }
            }
            content.revision.update(|r| *r += 1);
        });
    }

    /// Sets (or clears) the texture of the sampler `name`.
    pub fn set_texture(&self, name: &str, source: Option<ShaderSource>) {
        self.with_content(|content| {
            {
                let mut textures = content.textures.borrow_mut();
                match textures.iter_mut().find(|(n, _)| n == name) {
                    Some(slot) => slot.1 = source,
                    None => textures.push((name.to_owned(), source)),
                }
            }
            content.revision.update(|r| *r += 1);
        });
    }
}

/// The props of a [`Blur`].
pub struct BlurData {
    /// The item.
    pub item: Item,
    /// Blur radius in logical px (default 16).
    pub radius: Prop<f32>,
}

element_handle! {
    /// Blurs its children.
    Blur => BlurData
}

/// The content of a [`Blur`]: its group becomes a blurring layer.
struct BlurContent {
    radius: Prop<f32>,
}

impl ItemContent for BlurContent {
    fn sync(&self, _item: &Item, _cx: &mut SyncContext<'_>) {}

    fn group_effects(&self, _item: &Item) -> Option<(Vec<Effect>, Option<Rect>)> {
        let radius = self.radius.get().max(0.0);
        Some((vec![Effect::Blur { radius }], None))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Blur {
    /// A blur of radius 16.
    pub fn new() -> Blur {
        batch(|| {
            let item = Item::new();
            let radius = Prop::new(16.0f32);
            item.own(&radius);
            item.set_content(Rc::new(BlurContent {
                radius: radius.clone(),
            }));
            Blur(Rc::new(BlurData { item, radius }))
        })
    }
}

/// The props of a [`MultiEffect`] (QML MultiEffect's names and defaults).
pub struct MultiEffectData {
    /// The item.
    pub item: Item,
    /// Blur on (default false).
    pub blur_enabled: Prop<bool>,
    /// Blur amount 0..=1 (default 0).
    pub blur: Prop<f32>,
    /// The radius of blur 1 in px (default 32).
    pub blur_max: Prop<f32>,
    /// Shadow on (default false).
    pub shadow_enabled: Prop<bool>,
    /// Shadow colour (default black).
    pub shadow_color: Prop<Color>,
    /// Shadow opacity (default 1).
    pub shadow_opacity: Prop<f32>,
    /// Shadow blur 0..=1 (default 1).
    pub shadow_blur: Prop<f32>,
    /// Shadow offset x in px (default 0).
    pub shadow_horizontal_offset: Prop<f32>,
    /// Shadow offset y in px (default 0).
    pub shadow_vertical_offset: Prop<f32>,
    /// Colorization amount 0..=1 (default 0).
    pub colorization: Prop<f32>,
    /// Colorization colour (default `#ff0000`).
    pub colorization_color: Prop<Color>,
    /// Grow the layer by the effects' reach (default true).
    pub auto_padding_enabled: Prop<bool>,
}

element_handle! {
    /// Blur, colorization and drop shadow of its children (QML MultiEffect
    /// over its children).
    MultiEffect => MultiEffectData
}

/// The content of a [`MultiEffect`]: clones of its props.
struct MultiEffectContent {
    blur_enabled: Prop<bool>,
    blur: Prop<f32>,
    blur_max: Prop<f32>,
    shadow_enabled: Prop<bool>,
    shadow_color: Prop<Color>,
    shadow_opacity: Prop<f32>,
    shadow_blur: Prop<f32>,
    shadow_horizontal_offset: Prop<f32>,
    shadow_vertical_offset: Prop<f32>,
    colorization: Prop<f32>,
    colorization_color: Prop<Color>,
    auto_padding_enabled: Prop<bool>,
}

impl ItemContent for MultiEffectContent {
    fn sync(&self, _item: &Item, _cx: &mut SyncContext<'_>) {}

    fn group_effects(&self, item: &Item) -> Option<(Vec<Effect>, Option<Rect>)> {
        let mut effects = Vec::new();
        let blur_max = self.blur_max.get().max(0.0);
        if self.blur_enabled.get() {
            effects.push(Effect::Blur {
                radius: self.blur.get().clamp(0.0, 1.0) * blur_max,
            });
        }
        let colorization = self.colorization.get().clamp(0.0, 1.0);
        if colorization > 0.0 {
            let color = self.colorization_color.get();
            effects.push(Effect::Colorize {
                color: color.with_alpha(color.a * colorization),
            });
        }
        if self.shadow_enabled.get() {
            let color = self.shadow_color.get();
            effects.push(Effect::DropShadow {
                offset: Point::new(
                    self.shadow_horizontal_offset.get(),
                    self.shadow_vertical_offset.get(),
                ),
                blur: self.shadow_blur.get().clamp(0.0, 1.0) * blur_max,
                spread: 0.0,
                color: color.with_alpha(color.a * self.shadow_opacity.get().clamp(0.0, 1.0)),
            });
        }
        let bounds = (!self.auto_padding_enabled.get())
            .then(|| Rect::new(0.0, 0.0, item.width.get(), item.height.get()));
        Some((effects, bounds))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl MultiEffect {
    /// A multi-effect with everything off.
    pub fn new() -> MultiEffect {
        batch(|| {
            let item = Item::new();
            let data = MultiEffectData {
                blur_enabled: Prop::new(false),
                blur: Prop::new(0.0),
                blur_max: Prop::new(32.0),
                shadow_enabled: Prop::new(false),
                shadow_color: Prop::new(Color::BLACK),
                shadow_opacity: Prop::new(1.0),
                shadow_blur: Prop::new(1.0),
                shadow_horizontal_offset: Prop::new(0.0),
                shadow_vertical_offset: Prop::new(0.0),
                colorization: Prop::new(0.0),
                colorization_color: Prop::new(Color::from_rgba8(0xff, 0, 0, 0xff)),
                auto_padding_enabled: Prop::new(true),
                item,
            };
            let item = &data.item;
            item.own(&data.blur_enabled);
            item.own(&data.blur);
            item.own(&data.blur_max);
            item.own(&data.shadow_enabled);
            item.own(&data.shadow_color);
            item.own(&data.shadow_opacity);
            item.own(&data.shadow_blur);
            item.own(&data.shadow_horizontal_offset);
            item.own(&data.shadow_vertical_offset);
            item.own(&data.colorization);
            item.own(&data.colorization_color);
            item.own(&data.auto_padding_enabled);
            item.set_content(Rc::new(MultiEffectContent {
                blur_enabled: data.blur_enabled.clone(),
                blur: data.blur.clone(),
                blur_max: data.blur_max.clone(),
                shadow_enabled: data.shadow_enabled.clone(),
                shadow_color: data.shadow_color.clone(),
                shadow_opacity: data.shadow_opacity.clone(),
                shadow_blur: data.shadow_blur.clone(),
                shadow_horizontal_offset: data.shadow_horizontal_offset.clone(),
                shadow_vertical_offset: data.shadow_vertical_offset.clone(),
                colorization: data.colorization.clone(),
                colorization_color: data.colorization_color.clone(),
                auto_padding_enabled: data.auto_padding_enabled.clone(),
            }));
            MultiEffect(Rc::new(data))
        })
    }
}

/// The props of a [`Shadow`] (QML RectangularShadow's names and defaults).
pub struct ShadowData {
    /// The item.
    pub item: Item,
    /// Colour (default black).
    pub color: Prop<Color>,
    /// Blur in px (default 10).
    pub blur: Prop<f32>,
    /// Spread in px (default 0).
    pub spread: Prop<f32>,
    /// Corner radius (default 0).
    pub radius: Prop<f32>,
    /// Offset (default 0, 0).
    pub offset: Prop<Point>,
}

element_handle! {
    /// An analytic shadow of a rounded rectangle (QML RectangularShadow).
    Shadow => ShadowData
}

/// The content of a [`Shadow`]: an empty layer casting the shadow.
struct ShadowContent {
    color: Prop<Color>,
    blur: Prop<f32>,
    spread: Prop<f32>,
    radius: Prop<f32>,
    offset: Prop<Point>,
    node: Cell<Option<NodeId>>,
}

impl ItemContent for ShadowContent {
    fn sync(&self, item: &Item, cx: &mut SyncContext<'_>) {
        let size = Size::new(item.width.get(), item.height.get());
        let rect = Rect::from_size(size);
        let blur = self.blur.get().max(0.0);
        let spread = self.spread.get();
        let offset = self.offset.get();
        let reach = blur + spread.max(0.0);
        let bounds = rect
            .union(rect.translate(offset.x, offset.y))
            .inflate(reach, reach);
        let layer = NodeKind::Layer(LayerNode {
            opacity: 1.0,
            effects: vec![Effect::RectangularShadow {
                rect,
                radii: CornerRadii::uniform(self.radius.get()).clamped(size),
                offset,
                blur,
                spread,
                color: self.color.get(),
            }],
            bounds: Some(bounds),
        });
        match self.node.get().filter(|id| cx.scene.contains(*id)) {
            Some(id) => {
                if *cx.scene.kind(id) != layer {
                    cx.scene.set_kind(id, layer);
                }
            }
            None => {
                let parent = cx.content;
                self.node.set(Some(cx.scene.append(parent, layer)));
            }
        }
    }

    fn detach_nodes(&self) {
        self.node.set(None);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Shadow {
    /// A black shadow of blur 10.
    pub fn new() -> Shadow {
        batch(|| {
            let item = Item::new();
            let data = ShadowData {
                color: Prop::new(Color::BLACK),
                blur: Prop::new(10.0),
                spread: Prop::new(0.0),
                radius: Prop::new(0.0),
                offset: Prop::new(Point::ZERO),
                item,
            };
            let item = &data.item;
            item.own(&data.color);
            item.own(&data.blur);
            item.own(&data.spread);
            item.own(&data.radius);
            item.own(&data.offset);
            item.set_content(Rc::new(ShadowContent {
                color: data.color.clone(),
                blur: data.blur.clone(),
                spread: data.spread.clone(),
                radius: data.radius.clone(),
                offset: data.offset.clone(),
                node: Cell::new(None),
            }));
            Shadow(Rc::new(data))
        })
    }
}

/// The props of a [`ClippingRectangle`].
pub struct ClippingRectangleData {
    /// The item.
    pub item: Item,
    /// Fill colour (default white).
    pub color: Prop<Color>,
    /// Corner radius (default 0).
    pub radius: Prop<f32>,
    /// Top-left radius (bound to `radius` until assigned).
    pub top_left_radius: Prop<f32>,
    /// Top-right radius.
    pub top_right_radius: Prop<f32>,
    /// Bottom-right radius.
    pub bottom_right_radius: Prop<f32>,
    /// Bottom-left radius.
    pub bottom_left_radius: Prop<f32>,
    /// Border width (default 0).
    pub border_width: Prop<f32>,
    /// Border colour (default black).
    pub border_color: Prop<Color>,
    /// Clip to the inside of the border (default false).
    pub content_inside_border: Prop<bool>,
}

element_handle! {
    /// A rectangle that clips its children to its rounded shape.
    ClippingRectangle => ClippingRectangleData
}

/// The content of a [`ClippingRectangle`].
struct ClippingContent {
    color: Prop<Color>,
    radii: [Prop<f32>; 4],
    border_width: Prop<f32>,
    border_color: Prop<Color>,
    content_inside_border: Prop<bool>,
    fill: RectSlot,
    border: RectSlot,
}

impl ClippingContent {
    fn radii(&self) -> CornerRadii {
        CornerRadii {
            top_left: self.radii[0].get(),
            top_right: self.radii[1].get(),
            bottom_right: self.radii[2].get(),
            bottom_left: self.radii[3].get(),
        }
    }
}

impl ItemContent for ClippingContent {
    fn sync(&self, item: &Item, cx: &mut SyncContext<'_>) {
        let size = Size::new(item.width.get(), item.height.get());
        let node = rect_node(
            size,
            Fill::Solid(self.color.get()),
            self.radii(),
            0.0,
            Color::TRANSPARENT,
            true,
        );
        let parent = cx.content;
        self.fill.show(cx, parent, node);
    }

    fn has_overlay(&self) -> bool {
        true
    }

    fn sync_overlay(&self, item: &Item, cx: &mut SyncContext<'_>) {
        let size = Size::new(item.width.get(), item.height.get());
        let node = rect_node(
            size,
            Fill::Solid(Color::TRANSPARENT),
            self.radii(),
            self.border_width.get(),
            self.border_color.get(),
            true,
        );
        let parent = cx.content;
        self.border.show(cx, parent, node);
    }

    fn detach_nodes(&self) {
        self.fill.forget();
        self.border.forget();
    }

    fn children_clip(&self, item: &Item) -> Option<ClipNode> {
        let size = Size::new(item.width.get(), item.height.get());
        let radii = self.radii().clamped(size);
        let border = self.border_width.get().max(0.0);
        if self.content_inside_border.get() && border > 0.0 {
            let inset = |r: f32| (r - border).max(0.0);
            Some(ClipNode {
                rect: Rect::new(
                    border,
                    border,
                    (size.width - 2.0 * border).max(0.0),
                    (size.height - 2.0 * border).max(0.0),
                ),
                radii: CornerRadii {
                    top_left: inset(radii.top_left),
                    top_right: inset(radii.top_right),
                    bottom_right: inset(radii.bottom_right),
                    bottom_left: inset(radii.bottom_left),
                },
            })
        } else {
            Some(ClipNode {
                rect: Rect::from_size(size),
                radii,
            })
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl ClippingRectangle {
    /// A white clipping rectangle.
    pub fn new() -> ClippingRectangle {
        batch(|| {
            let item = Item::new();
            let radius = Prop::new(0.0f32);
            item.own(&radius);
            let data = ClippingRectangleData {
                color: Prop::new(Color::WHITE),
                top_left_radius: corner_prop(&item, &radius),
                top_right_radius: corner_prop(&item, &radius),
                bottom_right_radius: corner_prop(&item, &radius),
                bottom_left_radius: corner_prop(&item, &radius),
                radius,
                border_width: Prop::new(0.0),
                border_color: Prop::new(Color::BLACK),
                content_inside_border: Prop::new(false),
                item,
            };
            let item = &data.item;
            item.own(&data.color);
            item.own(&data.border_width);
            item.own(&data.border_color);
            item.own(&data.content_inside_border);
            item.set_content(Rc::new(ClippingContent {
                color: data.color.clone(),
                radii: [
                    data.top_left_radius.clone(),
                    data.top_right_radius.clone(),
                    data.bottom_right_radius.clone(),
                    data.bottom_left_radius.clone(),
                ],
                border_width: data.border_width.clone(),
                border_color: data.border_color.clone(),
                content_inside_border: data.content_inside_border.clone(),
                fill: RectSlot::default(),
                border: RectSlot::default(),
            }));
            ClippingRectangle(Rc::new(data))
        })
    }
}

impl Default for ShaderEffect {
    fn default() -> Self {
        ShaderEffect::new()
    }
}

impl Default for Blur {
    fn default() -> Self {
        Blur::new()
    }
}

impl Default for MultiEffect {
    fn default() -> Self {
        MultiEffect::new()
    }
}

impl Default for Shadow {
    fn default() -> Self {
        Shadow::new()
    }
}

impl Default for ClippingRectangle {
    fn default() -> Self {
        ClippingRectangle::new()
    }
}
