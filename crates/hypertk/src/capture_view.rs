//! HyperTK, no upstream counterpart: `CaptureView`, the element that shows
//! a live capture (QML's `ScreencopyView`; Quickshell's documented
//! behaviour, never its code). Owner: the svc-wayland-capture agent
//! (batch 3), contract `docs/api/hypertk-svc-wayland.md` section 4.
//!
//! - **Source.** [`CaptureViewData::source`] is a `hypertk_scene::LiveTexture`
//!   (`hypertk_svc_wayland::LiveCapture::texture`); the toolkit does not
//!   depend on the services. While the item is effectively visible and in a
//!   window, the element holds a `LiveDemand` on the source (the capture
//!   requests frames only then); it drops it when hidden, removed from its
//!   window, destroyed, or when the source changes.
//! - **Frames.** A frame callback on the source marks the item dirty; the
//!   sync puts a `TransformNode` under the content group with
//!   `BufferTransform::display_transform(width, height, target)` and an
//!   `ImageNode` at `(0, 0, width, height)` in the buffer's texels with the
//!   frame's `TextureId` and `texture_size`, `FillMode::Stretch`,
//!   [`CaptureViewData::smooth`]; `target` is the upright picture placed in
//!   the item by [`CaptureViewData::fill_mode`] (`PreserveAspectFit`:
//!   centred, fitted; `PreserveAspectCrop`: centred, covering, clipped to
//!   the item with a `ClipNode`; every other mode as `Stretch`: the item).
//!   A frame of the same texture (a new serial) changes nothing in the
//!   node, so the sync calls `Scene::damage_node` for the image node. No
//!   frame: no nodes.
//! - **Sizes.** [`CaptureViewData::source_size`] is the frame's upright size
//!   in texels (QML `sourceSize`), [`CaptureViewData::has_content`] whether
//!   a frame is shown (QML `hasContent`). The implicit size is the source
//!   size ÷ the window's scale, fitted into
//!   [`CaptureViewData::constraint_size`] when set (QML `constraintSize`),
//!   zero without a frame.
//! - Headless windows (no renderer) still track demand and sizes; they
//!   create no nodes, like `Image` without a renderer.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use hypertk_core::Subscription;
use hypertk_core::geom::{Color, Rect, Size};
use hypertk_scene::{
    ClipNode, CornerRadii, FillMode, ImageNode, LiveDemand, LiveFrame, LiveTexture, NodeId,
    NodeKind, TransformNode,
};

use crate::item::{Item, ItemContent, SyncContext};
use crate::reactive::{Memo, Prop, batch, watch};

/// The data of a [`CaptureView`].
pub struct CaptureViewData {
    /// The item.
    pub item: Item,
    /// The frames to show; `None`: nothing (QML `captureSource`, with the
    /// capture itself made by `hypertk-svc-wayland`).
    pub source: Prop<Option<LiveTexture>>,
    /// How the picture fills the item (default `Stretch`).
    pub fill_mode: Prop<FillMode>,
    /// Linear filtering (default true).
    pub smooth: Prop<bool>,
    /// The size the implicit size is fitted into (QML `constraintSize`).
    pub constraint_size: Prop<Option<Size>>,
    /// Whether a frame is shown (read-only; QML `hasContent`).
    pub has_content: Memo<bool>,
    /// The frame's upright size in texels, zero without one (read-only;
    /// QML `sourceSize`).
    pub source_size: Memo<Size>,
}

element_handle! {
    /// Shows the frames of a live capture (QML `ScreencopyView`).
    CaptureView => CaptureViewData
}

/// The nodes of the shown frame: content → [clip →] transform → image.
struct Nodes {
    /// The node under the content group (the clip or the transform).
    root: NodeId,
    transform: NodeId,
    image: NodeId,
    clipped: bool,
    serial: u64,
}

/// The content of a [`CaptureView`].
struct CaptureContent {
    /// The current frame (also read by the sync).
    frame: Prop<Option<LiveFrame>>,
    fill_mode: Prop<FillMode>,
    smooth: Prop<bool>,
    nodes: RefCell<Option<Nodes>>,
    /// The source's frame subscription and the demand while shown.
    frames: RefCell<Option<Subscription>>,
    demand: RefCell<Option<LiveDemand>>,
    /// The source the subscriptions belong to.
    subscribed: RefCell<Option<LiveTexture>>,
    synced_once: Cell<bool>,
}

impl CaptureContent {
    fn remove_nodes(&self, cx: &mut SyncContext<'_>) {
        if let Some(nodes) = self.nodes.borrow_mut().take()
            && cx.scene.contains(nodes.root)
        {
            cx.scene.remove(nodes.root);
        }
    }
}

/// Where the upright picture of `upright` texels goes in an item of
/// `width × height` (and whether it is clipped to the item).
fn target_rect(fill_mode: FillMode, width: f32, height: f32, upright: (u32, u32)) -> (Rect, bool) {
    let (uw, uh) = (upright.0.max(1) as f32, upright.1.max(1) as f32);
    match fill_mode {
        FillMode::PreserveAspectFit | FillMode::PreserveAspectCrop => {
            let scale = if fill_mode == FillMode::PreserveAspectFit {
                (width / uw).min(height / uh)
            } else {
                (width / uw).max(height / uh)
            };
            let (tw, th) = (uw * scale, uh * scale);
            (
                Rect::new((width - tw) / 2.0, (height - th) / 2.0, tw, th),
                fill_mode == FillMode::PreserveAspectCrop,
            )
        }
        _ => (Rect::new(0.0, 0.0, width, height), false),
    }
}

impl ItemContent for CaptureContent {
    fn sync(&self, item: &Item, cx: &mut SyncContext<'_>) {
        let frame = self.frame.get();
        let (width, height) = (item.width.get(), item.height.get());
        let fill_mode = self.fill_mode.get();
        let smooth = self.smooth.get();
        self.synced_once.set(true);
        let Some(frame) = frame.filter(|_| cx.renderer.is_some()) else {
            self.remove_nodes(cx);
            return;
        };
        let (bw, bh) = (frame.size.0 as f32, frame.size.1 as f32);
        let (target, clipped) = target_rect(fill_mode, width, height, frame.upright_size());
        let transform = TransformNode {
            transform: frame.transform.display_transform(bw, bh, target),
        };
        let image = ImageNode {
            rect: Rect::new(0.0, 0.0, bw, bh),
            texture: frame.texture,
            texture_size: frame.size,
            source_rect: None,
            fill_mode: FillMode::Stretch,
            smooth,
            mipmap: false,
            tint: Color::WHITE,
        };
        let reusable = self.nodes.borrow().as_ref().is_some_and(|n| {
            n.clipped == clipped
                && cx.scene.contains(n.root)
                && cx.scene.contains(n.transform)
                && cx.scene.contains(n.image)
        });
        if !reusable {
            self.remove_nodes(cx);
            let (root, parent) = if clipped {
                let clip = cx.scene.append(
                    cx.content,
                    NodeKind::Clip(ClipNode {
                        rect: Rect::new(0.0, 0.0, width, height),
                        radii: CornerRadii::default(),
                    }),
                );
                (clip, clip)
            } else {
                (cx.content, cx.content)
            };
            let transform_id = cx.scene.append(parent, NodeKind::Transform(transform));
            let image_id = cx.scene.append(transform_id, NodeKind::Image(image));
            *self.nodes.borrow_mut() = Some(Nodes {
                root: if clipped { root } else { transform_id },
                transform: transform_id,
                image: image_id,
                clipped,
                serial: frame.serial,
            });
            return;
        }
        let mut nodes = self.nodes.borrow_mut();
        let nodes = nodes.as_mut().expect("checked above");
        if clipped {
            let clip = NodeKind::Clip(ClipNode {
                rect: Rect::new(0.0, 0.0, width, height),
                radii: CornerRadii::default(),
            });
            if *cx.scene.kind(nodes.root) != clip {
                cx.scene.set_kind(nodes.root, clip);
            }
        }
        let transform = NodeKind::Transform(transform);
        if *cx.scene.kind(nodes.transform) != transform {
            cx.scene.set_kind(nodes.transform, transform);
        }
        let image = NodeKind::Image(image);
        if *cx.scene.kind(nodes.image) != image {
            cx.scene.set_kind(nodes.image, image);
        } else if nodes.serial != frame.serial {
            // A new frame in the same texture: the node is unchanged.
            cx.scene.damage_node(nodes.image);
        }
        nodes.serial = frame.serial;
    }

    fn detach_nodes(&self) {
        *self.nodes.borrow_mut() = None;
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The implicit size of an upright `source` at `scale`, fitted into
/// `constraint` (a zero or missing dimension does not constrain).
fn implicit_size(source: Size, scale: f64, constraint: Option<Size>) -> Size {
    if source.width <= 0.0 || source.height <= 0.0 {
        return Size::new(0.0, 0.0);
    }
    let scale = if scale > 0.0 { scale as f32 } else { 1.0 };
    let (w, h) = (source.width / scale, source.height / scale);
    let Some(constraint) = constraint else {
        return Size::new(w, h);
    };
    let fx = (constraint.width > 0.0).then(|| constraint.width / w);
    let fy = (constraint.height > 0.0).then(|| constraint.height / h);
    let factor = match (fx, fy) {
        (Some(x), Some(y)) => x.min(y),
        (Some(x), None) => x,
        (None, Some(y)) => y,
        (None, None) => 1.0,
    };
    Size::new(w * factor, h * factor)
}

impl CaptureView {
    /// A view without a source.
    pub fn new() -> CaptureView {
        batch(|| {
            let item = Item::new();
            let source: Prop<Option<LiveTexture>> = Prop::new(None);
            let fill_mode = Prop::new(FillMode::Stretch);
            let smooth = Prop::new(true);
            let constraint_size: Prop<Option<Size>> = Prop::new(None);
            let has_content = Prop::new(false);
            let source_size = Prop::new(Size::new(0.0, 0.0));
            let content = Rc::new(CaptureContent {
                frame: Prop::new(None),
                fill_mode: fill_mode.clone(),
                smooth: smooth.clone(),
                nodes: RefCell::new(None),
                frames: RefCell::new(None),
                demand: RefCell::new(None),
                subscribed: RefCell::new(None),
                synced_once: Cell::new(false),
            });
            item.set_content(content.clone());

            // The source: its frames, and the demand while shown in a window.
            let key = {
                let (source, item) = (source.clone(), item.downgrade());
                move || {
                    let shown = item
                        .upgrade()
                        .is_some_and(|item| item.effective_visible() && item.window().is_some());
                    (source.get(), shown)
                }
            };
            let action = {
                let content = Rc::downgrade(&content);
                move |(source, shown): (Option<LiveTexture>, bool)| {
                    let Some(content) = content.upgrade() else {
                        return;
                    };
                    if *content.subscribed.borrow() != source {
                        drop(content.demand.borrow_mut().take());
                        drop(content.frames.borrow_mut().take());
                        *content.subscribed.borrow_mut() = source.clone();
                        content
                            .frame
                            .set(source.as_ref().and_then(LiveTexture::frame));
                        if let Some(texture) = &source {
                            let weak = Rc::downgrade(&content);
                            let subscription = texture.subscribe(move |frame| {
                                if let Some(content) = weak.upgrade() {
                                    let frame = frame.copied();
                                    batch(|| content.frame.set(frame));
                                }
                            });
                            *content.frames.borrow_mut() = Some(subscription);
                        }
                    }
                    let want = shown && source.is_some();
                    let has = content.demand.borrow().is_some();
                    if want && !has {
                        let demand = source.as_ref().map(LiveTexture::demand);
                        *content.demand.borrow_mut() = demand;
                    } else if !want && has {
                        drop(content.demand.borrow_mut().take());
                    }
                }
            };
            item.scope().add(watch(key, action).into_subscription());

            // Sizes from the frame.
            let key = {
                let (frame, constraint, item) = (
                    content.frame.clone(),
                    constraint_size.clone(),
                    item.downgrade(),
                );
                move || {
                    let scale = item
                        .upgrade()
                        .and_then(|item| item.window())
                        .map_or(1.0, |window| window.scale());
                    (
                        frame.get().map(|f| f.upright_size()),
                        constraint.get(),
                        scale,
                    )
                }
            };
            let action = {
                let (item, has_content, source_size) =
                    (item.downgrade(), has_content.clone(), source_size.clone());
                move |(upright, constraint, scale): (Option<(u32, u32)>, Option<Size>, f64)| {
                    let size =
                        upright.map_or(Size::new(0.0, 0.0), |(w, h)| Size::new(w as f32, h as f32));
                    has_content.set(upright.is_some());
                    source_size.set(size);
                    if let Some(item) = item.upgrade() {
                        let implicit = implicit_size(size, scale, constraint);
                        item.implicit_width.set(implicit.width);
                        item.implicit_height.set(implicit.height);
                    }
                }
            };
            item.scope().add(watch(key, action).into_subscription());

            // Destroyed items release the source.
            {
                let content = Rc::downgrade(&content);
                item.scope()
                    .add(crate::reactive::Subscription::new(move || {
                        if let Some(content) = content.upgrade() {
                            drop(content.demand.borrow_mut().take());
                            drop(content.frames.borrow_mut().take());
                            *content.subscribed.borrow_mut() = None;
                        }
                    }));
            }

            let data = CaptureViewData {
                source,
                fill_mode,
                smooth,
                constraint_size,
                has_content: has_content.read_only(),
                source_size: source_size.read_only(),
                item,
            };
            let item = &data.item;
            item.own(&data.source);
            item.own(&data.fill_mode);
            item.own(&data.smooth);
            item.own(&data.constraint_size);
            item.own(data.has_content.prop());
            item.own(data.source_size.prop());
            CaptureView(Rc::new(data))
        })
    }
}

impl Default for CaptureView {
    fn default() -> CaptureView {
        CaptureView::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn implicit_size_follows_scale_and_constraint() {
        let s = implicit_size(Size::new(600.0, 800.0), 2.0, None);
        assert_eq!((s.width, s.height), (300.0, 400.0));
        let s = implicit_size(Size::new(600.0, 800.0), 1.0, Some(Size::new(300.0, 300.0)));
        assert_eq!((s.width, s.height), (225.0, 300.0));
        let s = implicit_size(Size::new(600.0, 800.0), 1.0, Some(Size::new(150.0, 0.0)));
        assert_eq!((s.width, s.height), (150.0, 200.0));
        let s = implicit_size(Size::new(0.0, 0.0), 1.0, None);
        assert_eq!((s.width, s.height), (0.0, 0.0));
    }

    #[test]
    fn target_rects_fit_and_crop() {
        let (r, clip) = target_rect(FillMode::PreserveAspectFit, 100.0, 100.0, (200, 100));
        assert_eq!(
            (r.x, r.y, r.width, r.height, clip),
            (0.0, 25.0, 100.0, 50.0, false)
        );
        let (r, clip) = target_rect(FillMode::PreserveAspectCrop, 100.0, 100.0, (200, 100));
        assert_eq!(
            (r.x, r.y, r.width, r.height, clip),
            (-50.0, 0.0, 200.0, 100.0, true)
        );
        let (r, clip) = target_rect(FillMode::Tile, 100.0, 50.0, (200, 100));
        assert_eq!(
            (r.x, r.y, r.width, r.height, clip),
            (0.0, 0.0, 100.0, 50.0, false)
        );
    }
}
