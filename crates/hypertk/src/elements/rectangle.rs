//! HyperTK, no upstream counterpart: `Rectangle`. Group A (tk-items).
//!
//! A `RectNode` (SDF): fill colour or gradient, per-corner radii (each
//! corner starts bound to `radius`; radii are clamped to half the smaller
//! side, as QML does), border inside the rectangle. A transparent
//! rectangle without border creates no node.

use std::any::Any;
use std::cell::Cell;
use std::rc::Rc;

use hypertk_core::geom::{Color, CornerRadii, Point, Rect, Size};
use hypertk_scene::{
    Border, Fill, GradientStop, LinearGradient, NodeId, NodeKind, RadialGradient, RectNode,
};

use crate::item::{Item, ItemContent, SyncContext};
use crate::reactive::Prop;

/// A fill gradient (QML `Gradient`; coordinates of `Linear` and `Radial`
/// are in item coordinates).
#[derive(Clone, PartialEq, Debug)]
pub enum Gradient {
    /// Top to bottom (QML's default orientation).
    Vertical(Vec<GradientStop>),
    /// Left to right (`Gradient.Horizontal`).
    Horizontal(Vec<GradientStop>),
    /// Between two points.
    Linear(LinearGradient),
    /// Around a centre.
    Radial(RadialGradient),
}

/// The props of a [`Rectangle`].
pub struct RectangleData {
    /// The item.
    pub item: Item,
    /// Fill colour (default white, QML's).
    pub color: Prop<Color>,
    /// Gradient (wins over `color`).
    pub gradient: Prop<Option<Gradient>>,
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
    /// Border width (default 0: none).
    pub border_width: Prop<f32>,
    /// Border colour (default black).
    pub border_color: Prop<Color>,
    /// Antialiased edges (default true).
    pub antialiasing: Prop<bool>,
}

element_handle! {
    /// A filled, optionally rounded and bordered rectangle (QML `Rectangle`).
    Rectangle => RectangleData
}

impl Gradient {
    /// The fill of a `width` × `height` rectangle at the origin.
    pub(crate) fn fill(&self, size: Size) -> Fill {
        match self {
            Gradient::Vertical(stops) => Fill::Linear(LinearGradient {
                start: Point::new(0.0, 0.0),
                end: Point::new(0.0, size.height),
                stops: stops.clone(),
            }),
            Gradient::Horizontal(stops) => Fill::Linear(LinearGradient {
                start: Point::new(0.0, 0.0),
                end: Point::new(size.width, 0.0),
                stops: stops.clone(),
            }),
            Gradient::Linear(gradient) => Fill::Linear(gradient.clone()),
            Gradient::Radial(gradient) => Fill::Radial(gradient.clone()),
        }
    }
}

/// Per-corner radius props bound to one `radius` prop until assigned.
pub(crate) fn corner_prop(item: &Item, radius: &Prop<f32>) -> Prop<f32> {
    let prop = Prop::new(0.0f32);
    let radius = radius.clone();
    prop.bind_default(move || radius.get());
    item.own(&prop);
    prop
}

/// A rounded rectangle node kept in a content group.
#[derive(Default)]
pub(crate) struct RectSlot {
    node: Cell<Option<NodeId>>,
}

impl RectSlot {
    /// Shows `rect` (or nothing) under `parent`.
    pub(crate) fn show(&self, cx: &mut SyncContext<'_>, parent: NodeId, rect: Option<RectNode>) {
        let existing = self.node.get().filter(|id| cx.scene.contains(*id));
        match (rect, existing) {
            (Some(rect), Some(id)) => {
                let kind = NodeKind::Rect(rect);
                if *cx.scene.kind(id) != kind {
                    cx.scene.set_kind(id, kind);
                }
            }
            (Some(rect), None) => {
                self.node
                    .set(Some(cx.scene.append(parent, NodeKind::Rect(rect))));
            }
            (None, Some(id)) => {
                cx.scene.remove(id);
                self.node.set(None);
            }
            (None, None) => self.node.set(None),
        }
    }

    /// Forgets the node (removed with the item's subtree).
    pub(crate) fn forget(&self) {
        self.node.set(None);
    }
}

/// The node of a rectangle of `size` with `fill`, radii (clamped to half
/// the smaller side, QML) and a border; `None` when it draws nothing.
pub(crate) fn rect_node(
    size: Size,
    fill: Fill,
    radii: CornerRadii,
    border_width: f32,
    border_color: Color,
    antialiasing: bool,
) -> Option<RectNode> {
    let border = (border_width > 0.0 && border_color.a > 0.0).then_some(Border {
        width: border_width,
        color: border_color,
    });
    let transparent = matches!(fill, Fill::Solid(color) if color.a <= 0.0);
    if (transparent && border.is_none()) || size.width <= 0.0 || size.height <= 0.0 {
        return None;
    }
    Some(RectNode {
        rect: Rect::from_size(size),
        fill,
        radii: radii.clamped(size),
        border,
        antialiasing,
    })
}

/// The content of a [`Rectangle`]: clones of the props it draws.
struct RectangleContent {
    color: Prop<Color>,
    gradient: Prop<Option<Gradient>>,
    radii: [Prop<f32>; 4],
    border_width: Prop<f32>,
    border_color: Prop<Color>,
    antialiasing: Prop<bool>,
    slot: RectSlot,
}

impl RectangleContent {
    fn node(&self, item: &Item) -> Option<RectNode> {
        let size = Size::new(item.width.get(), item.height.get());
        let fill = match self.gradient.get() {
            Some(gradient) => gradient.fill(size),
            None => Fill::Solid(self.color.get()),
        };
        let radii = CornerRadii {
            top_left: self.radii[0].get(),
            top_right: self.radii[1].get(),
            bottom_right: self.radii[2].get(),
            bottom_left: self.radii[3].get(),
        };
        rect_node(
            size,
            fill,
            radii,
            self.border_width.get(),
            self.border_color.get(),
            self.antialiasing.get(),
        )
    }
}

impl ItemContent for RectangleContent {
    fn sync(&self, item: &Item, cx: &mut SyncContext<'_>) {
        let node = self.node(item);
        let parent = cx.content;
        self.slot.show(cx, parent, node);
    }

    fn detach_nodes(&self) {
        self.slot.forget();
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl RectangleData {
    /// The corner radii as drawn: each corner's radius clamped to half the
    /// smaller side (tracked).
    pub fn effective_radii(&self) -> CornerRadii {
        let size = Size::new(self.item.width.get(), self.item.height.get());
        CornerRadii {
            top_left: self.top_left_radius.get(),
            top_right: self.top_right_radius.get(),
            bottom_right: self.bottom_right_radius.get(),
            bottom_left: self.bottom_left_radius.get(),
        }
        .clamped(size)
    }
}

impl Rectangle {
    /// A white 0×0 rectangle.
    pub fn new() -> Rectangle {
        crate::reactive::batch(|| {
            let item = Item::new();
            let radius = Prop::new(0.0f32);
            item.own(&radius);
            let data = RectangleData {
                color: Prop::new(Color::WHITE),
                gradient: Prop::new(None),
                top_left_radius: corner_prop(&item, &radius),
                top_right_radius: corner_prop(&item, &radius),
                bottom_right_radius: corner_prop(&item, &radius),
                bottom_left_radius: corner_prop(&item, &radius),
                radius,
                border_width: Prop::new(0.0),
                border_color: Prop::new(Color::BLACK),
                antialiasing: Prop::new(true),
                item,
            };
            let item = &data.item;
            item.own(&data.color);
            item.own(&data.gradient);
            item.own(&data.border_width);
            item.own(&data.border_color);
            item.own(&data.antialiasing);
            item.set_content(Rc::new(RectangleContent {
                color: data.color.clone(),
                gradient: data.gradient.clone(),
                radii: [
                    data.top_left_radius.clone(),
                    data.top_right_radius.clone(),
                    data.bottom_right_radius.clone(),
                    data.bottom_left_radius.clone(),
                ],
                border_width: data.border_width.clone(),
                border_color: data.border_color.clone(),
                antialiasing: data.antialiasing.clone(),
                slot: RectSlot::default(),
            }));
            Rectangle(Rc::new(data))
        })
    }
}

impl Default for Rectangle {
    fn default() -> Self {
        Rectangle::new()
    }
}
