//! HyperTK, no upstream counterpart: the item tree. Group A (tk-items).
//!
//! # Items
//!
//! An [`Item`] is a cheap handle (`Rc`) to an [`ItemData`], whose public
//! fields are the item's properties (`item.x.set(10.0)`,
//! `item.width.bind(...)`), reached through `Deref`. Elements
//! (`Rectangle`, `Text`, ...) are handles to their own data, which derefs
//! to their `Item`, so `rect.x` and `rect.color` both work, and every
//! element is `AsRef<Item>`.
//!
//! Geometry (QML's rules):
//! - `x`, `y` are relative to the parent's top-left; `width` and `height`
//!   start bound to `implicit_width` and `implicit_height` (an element
//!   sets those from its content, e.g. a text's natural size); assigning
//!   `width` breaks that binding (QML).
//! - The item's transform in its parent: translate(x, y) · translate(o) ·
//!   rotate(rotation, degrees clockwise) · scale(scale) · translate(−o) ·
//!   `transform`, with `o` the [`TransformOrigin`] point in the item
//!   (default `Center`, QML's).
//! - Paint order among siblings: increasing `z`, then insertion order (a
//!   stable sort); hit testing tries the reverse order.
//! - `visible` and `enabled` are the item's own flags; the effective ones
//!   ([`Item::effective_visible`], [`Item::effective_enabled`]) also need
//!   every ancestor's. `opacity` multiplies down the tree (an `Opacity`
//!   node; with `layer_enabled` the subtree is drawn into a `Layer` node
//!   first, so overlapping children blend once). `clip` clips the
//!   children (not the item's own content) to the item's rectangle.
//!
//! # Anchors
//!
//! [`Item::anchors`] sets bindings on `x`, `y`, `width` and `height` from
//! anchor lines of the parent or of siblings (QML's rule: only those), plus
//! margins and offsets that are themselves props (each side's margin starts
//! bound to `margins`). Horizontal: `left` and `right` set `x` and `width`;
//! `left` alone sets `x = line + left_margin`; `right` alone sets
//! `x = line − width − right_margin`; `horizontal_center` sets
//! `x = line − width/2 + horizontal_center_offset`; `fill(item)` is
//! left/right/top/bottom to the item's edges; `center_in(item)` both
//! centres. Lines of the parent are in the parent's coordinates (left = 0,
//! right = parent.width), lines of a sibling are its edges (left = x). A
//! line that is neither the parent's nor a sibling's is ignored with
//! `log::warn!`. Clearing an anchor removes the bindings it set (the props
//! keep their values).
//!
//! # Ownership and destruction
//!
//! A parent holds strong handles of its children. An item is destroyed by
//! [`Item::destroy`] (also called by Loader, Repeater, views and windows on
//! the items they create) or when the last handle drops. Destruction
//! removes it from its parent, destroys its children (deepest first),
//! clears its [`Scope`], every binding and handler of its props, its
//! pointer handlers, focus and accessibility state, and removes its scene
//! nodes from its window's scene at the next frame. A destroyed item stays
//! a valid handle: its props still read (their last values) but it has no
//! parent and never shows again.
//!
//! # Scene nodes and sync
//!
//! Each item that is in a window owns one subtree of that window's scene:
//! a `Transform` node (the local transform; hidden while the item is not
//! `visible` or fully transparent) → an `Opacity` node (a `Layer` with
//! `layer_enabled` or an effect element) → first a `Group` with the
//! content's nodes (from [`ItemContent::sync`]), then the children's
//! subtrees in paint order (inside a `Clip` node when `clip`), then, for
//! elements that draw over their children (`ClippingRectangle`'s border),
//! an overlay `Group`. A change of a prop that affects drawing marks the
//! item dirty and calls `Window::tree_changed`; the frame pass
//! (`crate::frame`) updates only dirty items. The window's whole item
//! tree hangs under one `Group` that is the first child of the scene's
//! root, so nodes added through `Window::scene()` draw on top of it.

use std::any::Any;
use std::cell::{Cell, OnceCell, RefCell};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::Deref;
use std::rc::{Rc, Weak};

use hypertk_core::geom::{Point, Rect, Transform};
use hypertk_image::ImageLoader;
use hypertk_render::Renderer;
use hypertk_scene::{ClipNode, Effect, NodeId, Scene};
use hypertk_text::{FontDb, Shaper};

use crate::reactive::{OwnedProp, Prop, Scope, SyncSink, batch, untracked};
use crate::screens::Screen;
use crate::window::{WeakWindow, Window};

/// An item's identity: unique in the process, never reused (also its
/// accessibility node id and its dispatch node).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct ItemId(pub u64);

/// The point scale and rotation happen about (QML `transformOrigin`).
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum TransformOrigin {
    /// Top-left corner.
    TopLeft,
    /// Middle of the top edge.
    Top,
    /// Top-right corner.
    TopRight,
    /// Middle of the left edge.
    Left,
    /// Centre (QML's default).
    #[default]
    Center,
    /// Middle of the right edge.
    Right,
    /// Bottom-left corner.
    BottomLeft,
    /// Middle of the bottom edge.
    Bottom,
    /// Bottom-right corner.
    BottomRight,
    /// A point in item coordinates.
    Point(Point),
}

impl TransformOrigin {
    /// The point in an item of `width` × `height`.
    fn point(self, width: f32, height: f32) -> Point {
        match self {
            TransformOrigin::TopLeft => Point::new(0.0, 0.0),
            TransformOrigin::Top => Point::new(width / 2.0, 0.0),
            TransformOrigin::TopRight => Point::new(width, 0.0),
            TransformOrigin::Left => Point::new(0.0, height / 2.0),
            TransformOrigin::Center => Point::new(width / 2.0, height / 2.0),
            TransformOrigin::Right => Point::new(width, height / 2.0),
            TransformOrigin::BottomLeft => Point::new(0.0, height),
            TransformOrigin::Bottom => Point::new(width / 2.0, height),
            TransformOrigin::BottomRight => Point::new(width, height),
            TransformOrigin::Point(point) => point,
        }
    }
}

/// The properties of an item (reached through `Deref` from [`Item`]).
pub struct ItemData {
    /// x in the parent (logical px).
    pub x: Prop<f32>,
    /// y in the parent.
    pub y: Prop<f32>,
    /// Width (starts bound to `implicit_width`).
    pub width: Prop<f32>,
    /// Height (starts bound to `implicit_height`).
    pub height: Prop<f32>,
    /// The natural width (elements set it from their content; 0 for a
    /// plain item; positioners set it from their children).
    pub implicit_width: Prop<f32>,
    /// The natural height.
    pub implicit_height: Prop<f32>,
    /// Stacking order among siblings (default 0).
    pub z: Prop<f32>,
    /// Visibility of the item itself (default true).
    pub visible: Prop<bool>,
    /// Whether it takes input (default true).
    pub enabled: Prop<bool>,
    /// Opacity 0..=1 (default 1).
    pub opacity: Prop<f32>,
    /// Clip the children to the item's rectangle (default false).
    pub clip: Prop<bool>,
    /// Scale about the transform origin (default 1).
    pub scale: Prop<f32>,
    /// Rotation in degrees, clockwise, about the transform origin
    /// (default 0).
    pub rotation: Prop<f32>,
    /// Where scale and rotation pivot (default `Center`).
    pub transform_origin: Prop<TransformOrigin>,
    /// An extra transform after scale and rotation, in item coordinates
    /// (QML `transform`; default identity).
    pub transform: Prop<Transform>,
    /// Draw the subtree into an offscreen layer (QML `layer.enabled`).
    pub layer_enabled: Prop<bool>,
    /// Private state of group A (tree, anchors, scene nodes, scope).
    pub(crate) core: ItemCore,
    /// Private state of group B (handlers, keys, focus).
    pub(crate) interaction: crate::dispatch::ItemInteraction,
    /// Private state of group B (accessibility).
    pub(crate) accessible: crate::semantics::ItemAccessible,
}

/// A window handle as a prop value (identity equality).
#[derive(Clone, Default)]
pub(crate) struct WindowRef(Option<WeakWindow>);

impl WindowRef {
    fn upgrade(&self) -> Option<Window> {
        self.0.as_ref().and_then(WeakWindow::upgrade)
    }
}

impl PartialEq for WindowRef {
    fn eq(&self, other: &Self) -> bool {
        self.upgrade() == other.upgrade()
    }
}

/// The scene nodes of an item in one window (see the module
/// documentation).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct ItemNodes {
    /// The frame pass (`ItemTreeHost`) whose scene holds them.
    pub(crate) host: u64,
    /// The `Transform` node (the subtree's root).
    pub(crate) transform: NodeId,
    /// The `Opacity` or `Layer` node.
    pub(crate) group: NodeId,
    /// The content's `Group`.
    pub(crate) content: NodeId,
    /// The `Clip` node holding the children (`clip`).
    pub(crate) clip: Option<NodeId>,
    /// The overlay `Group` (content drawn over the children).
    pub(crate) overlay: Option<NodeId>,
}

/// A containment test (`Item::set_containment`).
type Containment = Rc<dyn Fn(Point) -> bool>;

/// Group A's private part of an item.
pub(crate) struct ItemCore {
    pub(crate) id: u64,
    pub(crate) parent: Prop<WeakItem>,
    pub(crate) children: Prop<Vec<Item>>,
    window: Prop<WindowRef>,
    destroyed: Cell<bool>,
    scope: Scope,
    anchors: OnceCell<ItemAnchors>,
    content: RefCell<Option<Rc<dyn ItemContent>>>,
    containment: RefCell<Option<Containment>>,
    debug_name: RefCell<String>,
    owned: RefCell<Vec<Weak<dyn OwnedProp>>>,
    /// Tracks what the group nodes read.
    pub(crate) group_sink: SyncSink,
    /// Tracks what the content's `sync` read.
    pub(crate) content_sink: SyncSink,
    /// The scene nodes, while the item is in a window's scene.
    pub(crate) nodes: Cell<Option<ItemNodes>>,
    /// The frame pass must visit this item.
    pub(crate) dirty: Cell<bool>,
    /// The frame pass must visit a descendant.
    pub(crate) subtree_dirty: Cell<bool>,
}

/// The last item id handed out (process-wide; ids start at 1).
static NEXT_ITEM_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The next item id: unique in the process, never reused.
fn next_item_id() -> u64 {
    NEXT_ITEM_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
}

/// A handle to an item. Equality and hashing are identity.
#[derive(Clone)]
pub struct Item {
    data: Rc<ItemData>,
}

/// A weak handle to an item.
#[derive(Clone, Default)]
pub struct WeakItem {
    data: Weak<ItemData>,
}

impl PartialEq for WeakItem {
    fn eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.data, &other.data)
    }
}

impl fmt::Debug for WeakItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WeakItem")
    }
}

impl WeakItem {
    /// The item, if it still exists.
    pub fn upgrade(&self) -> Option<Item> {
        self.data.upgrade().map(|data| Item { data })
    }
}

impl Deref for Item {
    type Target = ItemData;
    fn deref(&self) -> &ItemData {
        &self.data
    }
}

impl AsRef<Item> for Item {
    fn as_ref(&self) -> &Item {
        self
    }
}

impl PartialEq for Item {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.data, &other.data)
    }
}

impl Eq for Item {}

impl Hash for Item {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (Rc::as_ptr(&self.data) as usize).hash(state);
    }
}

impl fmt::Debug for Item {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Item").field(&self.id()).finish()
    }
}

impl Default for Item {
    fn default() -> Self {
        Item::new()
    }
}

/// An edge or centre line of an item, for anchoring.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Edge {
    /// x = 0 of the item.
    Left,
    /// x = width.
    Right,
    /// y = 0.
    Top,
    /// y = height.
    Bottom,
    /// x = width / 2.
    HorizontalCenter,
    /// y = height / 2.
    VerticalCenter,
    /// The first line's baseline (`Text`, `TextInput`; `Top` for others).
    Baseline,
}

impl Edge {
    fn is_horizontal(self) -> bool {
        matches!(self, Edge::Left | Edge::Right | Edge::HorizontalCenter)
    }
}

/// An anchor line: an edge of an item (QML `parent.left`).
#[derive(Clone)]
pub struct AnchorLine {
    /// The item.
    pub item: WeakItem,
    /// The edge.
    pub edge: Edge,
}

impl fmt::Debug for AnchorLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnchorLine")
            .field("item", &self.item.upgrade().map(|item| item.id()))
            .field("edge", &self.edge)
            .finish()
    }
}

const BOUND_X: u8 = 1;
const BOUND_WIDTH: u8 = 2;
const BOUND_Y: u8 = 4;
const BOUND_HEIGHT: u8 = 8;

/// Which anchors are set and which props they bound.
#[derive(Default)]
struct AnchorState {
    left: Option<AnchorLine>,
    right: Option<AnchorLine>,
    horizontal_center: Option<AnchorLine>,
    top: Option<AnchorLine>,
    bottom: Option<AnchorLine>,
    vertical_center: Option<AnchorLine>,
    baseline: Option<AnchorLine>,
    bound: u8,
}

/// Which anchor a setter changes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Slot {
    Left,
    Right,
    HorizontalCenter,
    Top,
    Bottom,
    VerticalCenter,
    Baseline,
}

impl Slot {
    fn is_horizontal(self) -> bool {
        matches!(self, Slot::Left | Slot::Right | Slot::HorizontalCenter)
    }
}

/// An item's anchors (QML `anchors.*`), created on first use. The margins
/// and offsets are props; each side's margin starts bound to `margins`.
pub struct ItemAnchors {
    /// `anchors.margins` (default 0).
    pub margins: Prop<f32>,
    /// `anchors.leftMargin` (bound to `margins` until assigned).
    pub left_margin: Prop<f32>,
    /// `anchors.rightMargin`.
    pub right_margin: Prop<f32>,
    /// `anchors.topMargin`.
    pub top_margin: Prop<f32>,
    /// `anchors.bottomMargin`.
    pub bottom_margin: Prop<f32>,
    /// `anchors.horizontalCenterOffset` (default 0).
    pub horizontal_center_offset: Prop<f32>,
    /// `anchors.verticalCenterOffset` (default 0).
    pub vertical_center_offset: Prop<f32>,
    /// `anchors.baselineOffset` (default 0).
    pub baseline_offset: Prop<f32>,
    item: WeakItem,
    state: RefCell<AnchorState>,
}

/// The value of an anchor line in the coordinates of `me`'s parent
/// (tracked): the parent's own lines start at 0, a sibling's are its edges.
fn line_value(me: &WeakItem, line: &AnchorLine) -> f32 {
    let Some(target) = line.item.upgrade() else {
        return 0.0;
    };
    let is_parent = me
        .upgrade()
        .and_then(|me| me.parent())
        .is_some_and(|parent| parent == target);
    let (x, y) = if is_parent {
        (0.0, 0.0)
    } else if line.edge.is_horizontal() {
        (target.x.get(), 0.0)
    } else {
        (0.0, target.y.get())
    };
    match line.edge {
        Edge::Left => x,
        Edge::Right => x + target.width.get(),
        Edge::HorizontalCenter => x + centre_of(target.width.get()),
        Edge::Top => y,
        Edge::Bottom => y + target.height.get(),
        Edge::VerticalCenter => y + centre_of(target.height.get()),
        Edge::Baseline => y + target.baseline_offset(),
    }
}

/// The centre of a size as Qt's anchors place it (`anchors.alignWhenCentered`, default true; observed with Qt 6):
/// a size whose whole part is odd is centred at `(size + 1) / 2`, so that an odd-sized item centred in an even one
/// lands on a whole pixel (31 px in 48 px: at 8, not 8.5 rounded to 9).
fn centre_of(size: f32) -> f32 {
    if (size.trunc() as i64) % 2 != 0 {
        (size + 1.0) / 2.0
    } else {
        size / 2.0
    }
}

impl ItemAnchors {
    fn new(item: &Item) -> ItemAnchors {
        let margins = Prop::new(0.0f32);
        let side = || {
            let prop = Prop::new(0.0f32);
            let margins = margins.clone();
            prop.bind_default(move || margins.get());
            prop
        };
        let anchors = ItemAnchors {
            left_margin: side(),
            right_margin: side(),
            top_margin: side(),
            bottom_margin: side(),
            margins,
            horizontal_center_offset: Prop::new(0.0),
            vertical_center_offset: Prop::new(0.0),
            baseline_offset: Prop::new(0.0),
            item: item.downgrade(),
            state: RefCell::new(AnchorState::default()),
        };
        for prop in [
            &anchors.margins,
            &anchors.left_margin,
            &anchors.right_margin,
            &anchors.top_margin,
            &anchors.bottom_margin,
            &anchors.horizontal_center_offset,
            &anchors.vertical_center_offset,
            &anchors.baseline_offset,
        ] {
            item.own(prop);
        }
        anchors
    }

    /// `anchors.left` (`None` clears it).
    pub fn left(&self, line: Option<AnchorLine>) {
        self.set(&[(Slot::Left, line)]);
    }

    /// `anchors.right`.
    pub fn right(&self, line: Option<AnchorLine>) {
        self.set(&[(Slot::Right, line)]);
    }

    /// `anchors.top`.
    pub fn top(&self, line: Option<AnchorLine>) {
        self.set(&[(Slot::Top, line)]);
    }

    /// `anchors.bottom`.
    pub fn bottom(&self, line: Option<AnchorLine>) {
        self.set(&[(Slot::Bottom, line)]);
    }

    /// `anchors.horizontalCenter`.
    pub fn horizontal_center(&self, line: Option<AnchorLine>) {
        self.set(&[(Slot::HorizontalCenter, line)]);
    }

    /// `anchors.verticalCenter`.
    pub fn vertical_center(&self, line: Option<AnchorLine>) {
        self.set(&[(Slot::VerticalCenter, line)]);
    }

    /// `anchors.baseline`.
    pub fn baseline(&self, line: Option<AnchorLine>) {
        self.set(&[(Slot::Baseline, line)]);
    }

    /// `anchors.fill` (`None` clears the four edges).
    pub fn fill(&self, item: Option<&Item>) {
        self.set(&[
            (Slot::Left, item.map(Item::left)),
            (Slot::Right, item.map(Item::right)),
            (Slot::Top, item.map(Item::top)),
            (Slot::Bottom, item.map(Item::bottom)),
        ]);
    }

    /// `anchors.centerIn` (`None` clears both centres).
    pub fn center_in(&self, item: Option<&Item>) {
        self.set(&[
            (Slot::HorizontalCenter, item.map(Item::horizontal_center)),
            (Slot::VerticalCenter, item.map(Item::vertical_center)),
        ]);
    }

    /// Clears every anchor.
    pub fn clear(&self) {
        self.set(&[
            (Slot::Left, None),
            (Slot::Right, None),
            (Slot::HorizontalCenter, None),
            (Slot::Top, None),
            (Slot::Bottom, None),
            (Slot::VerticalCenter, None),
            (Slot::Baseline, None),
        ]);
    }

    /// Whether `line` may anchor this item (QML: the parent's or a
    /// sibling's lines, in the right orientation).
    fn valid(&self, slot: Slot, line: &AnchorLine) -> bool {
        let Some(me) = self.item.upgrade() else {
            return false;
        };
        let Some(target) = line.item.upgrade() else {
            log::warn!(
                "anchor of item {}: the target item is gone; ignored",
                me.id().0
            );
            return false;
        };
        if slot.is_horizontal() != line.edge.is_horizontal() {
            log::warn!(
                "anchor of item {}: {:?} cannot anchor to the {:?} line; ignored",
                me.id().0,
                slot,
                line.edge
            );
            return false;
        }
        let parent = me.parent_untracked();
        let is_parent = parent.as_ref() == Some(&target);
        let is_sibling = target != me && parent.is_some() && target.parent_untracked() == parent;
        if !is_parent && !is_sibling {
            log::warn!(
                "anchor of item {}: item {} is neither its parent nor a sibling; ignored",
                me.id().0,
                target.id().0
            );
            return false;
        }
        true
    }

    fn set(&self, changes: &[(Slot, Option<AnchorLine>)]) {
        let mut horizontal = false;
        let mut vertical = false;
        for (slot, line) in changes {
            if let Some(line) = line
                && !self.valid(*slot, line)
            {
                continue;
            }
            let mut state = self.state.borrow_mut();
            let place = match slot {
                Slot::Left => &mut state.left,
                Slot::Right => &mut state.right,
                Slot::HorizontalCenter => &mut state.horizontal_center,
                Slot::Top => &mut state.top,
                Slot::Bottom => &mut state.bottom,
                Slot::VerticalCenter => &mut state.vertical_center,
                Slot::Baseline => &mut state.baseline,
            };
            *place = line.clone();
            if slot.is_horizontal() {
                horizontal = true;
            } else {
                vertical = true;
            }
        }
        batch(|| {
            if horizontal {
                self.rebuild_horizontal();
            }
            if vertical {
                self.rebuild_vertical();
            }
        });
    }

    fn rebuild_horizontal(&self) {
        let Some(me) = self.item.upgrade() else {
            return;
        };
        let (left, right, center, bound) = {
            let state = self.state.borrow();
            (
                state.left.clone(),
                state.right.clone(),
                state.horizontal_center.clone(),
                state.bound,
            )
        };
        if bound & BOUND_X != 0 {
            me.x.unbind();
        }
        if bound & BOUND_WIDTH != 0 {
            me.width.unbind();
        }
        let mut bound = bound & !(BOUND_X | BOUND_WIDTH);
        let weak = self.item.clone();
        let lm = self.left_margin.clone();
        let rm = self.right_margin.clone();
        match (left, right, center) {
            (Some(left), Some(right), _) => {
                let (w, l, m) = (weak.clone(), left.clone(), lm.clone());
                me.x.bind(move || line_value(&w, &l) + m.get());
                let (w, l, r) = (weak, left, right);
                me.width.bind(move || {
                    (line_value(&w, &r) - rm.get()) - (line_value(&w, &l) + lm.get())
                });
                bound |= BOUND_X | BOUND_WIDTH;
            }
            (Some(left), None, _) => {
                me.x.bind(move || line_value(&weak, &left) + lm.get());
                bound |= BOUND_X;
            }
            (None, Some(right), _) => {
                me.x.bind(move || {
                    let width = weak.upgrade().map_or(0.0, |me| me.width.get());
                    line_value(&weak, &right) - width - rm.get()
                });
                bound |= BOUND_X;
            }
            (None, None, Some(center)) => {
                let offset = self.horizontal_center_offset.clone();
                me.x.bind(move || {
                    let width = weak.upgrade().map_or(0.0, |me| me.width.get());
                    // anchors.alignWhenCentered (default true): Qt's centre, then whole pixels.
                    (line_value(&weak, &center) - centre_of(width) + offset.get()).round()
                });
                bound |= BOUND_X;
            }
            (None, None, None) => {}
        }
        self.state.borrow_mut().bound = bound;
    }

    fn rebuild_vertical(&self) {
        let Some(me) = self.item.upgrade() else {
            return;
        };
        let (top, bottom, center, baseline, bound) = {
            let state = self.state.borrow();
            (
                state.top.clone(),
                state.bottom.clone(),
                state.vertical_center.clone(),
                state.baseline.clone(),
                state.bound,
            )
        };
        if bound & BOUND_Y != 0 {
            me.y.unbind();
        }
        if bound & BOUND_HEIGHT != 0 {
            me.height.unbind();
        }
        let mut bound = bound & !(BOUND_Y | BOUND_HEIGHT);
        let weak = self.item.clone();
        let tm = self.top_margin.clone();
        let bm = self.bottom_margin.clone();
        match (top, bottom, center, baseline) {
            (Some(top), Some(bottom), _, _) => {
                let (w, t, m) = (weak.clone(), top.clone(), tm.clone());
                me.y.bind(move || line_value(&w, &t) + m.get());
                let (w, t, b) = (weak, top, bottom);
                me.height.bind(move || {
                    (line_value(&w, &b) - bm.get()) - (line_value(&w, &t) + tm.get())
                });
                bound |= BOUND_Y | BOUND_HEIGHT;
            }
            (Some(top), None, _, _) => {
                me.y.bind(move || line_value(&weak, &top) + tm.get());
                bound |= BOUND_Y;
            }
            (None, Some(bottom), _, _) => {
                me.y.bind(move || {
                    let height = weak.upgrade().map_or(0.0, |me| me.height.get());
                    line_value(&weak, &bottom) - height - bm.get()
                });
                bound |= BOUND_Y;
            }
            (None, None, Some(center), _) => {
                let offset = self.vertical_center_offset.clone();
                me.y.bind(move || {
                    let height = weak.upgrade().map_or(0.0, |me| me.height.get());
                    (line_value(&weak, &center) - centre_of(height) + offset.get()).round()
                });
                bound |= BOUND_Y;
            }
            (None, None, None, Some(baseline)) => {
                let offset = self.baseline_offset.clone();
                me.y.bind(move || {
                    let own = weak.upgrade().map_or(0.0, |me| me.baseline_offset());
                    line_value(&weak, &baseline) - own + offset.get()
                });
                bound |= BOUND_Y;
            }
            (None, None, None, None) => {}
        }
        self.state.borrow_mut().bound = bound;
    }
}

/// What the frame pass gives an element to build or update its scene nodes.
pub struct SyncContext<'a> {
    /// The window's scene.
    pub scene: &'a mut Scene,
    /// The renderer, for textures (`None` in headless tests: elements then
    /// create no texture nodes).
    pub renderer: Option<&'a mut Renderer>,
    /// The fonts.
    pub fonts: &'a FontDb,
    /// A shaper to reuse.
    pub shaper: &'a mut Shaper,
    /// The image loader (`None` in headless tests).
    pub images: Option<&'a ImageLoader>,
    /// Device pixels per logical pixel of the window.
    pub scale: f32,
    /// The item's content group (create content nodes under it).
    pub content: NodeId,
}

/// The visual and hit-testing behaviour of an element. An item has at most
/// one content (`Item::set_content`); custom elements implement it too.
pub trait ItemContent: Any {
    /// Creates or updates the content's nodes under `cx.content` (called by
    /// the frame pass for a dirty item that is in a window, after settle).
    /// Must not write props.
    fn sync(&self, item: &Item, cx: &mut SyncContext<'_>);

    /// Forgets every node id and texture (the nodes were removed with the
    /// item's subtree: it left its window or was destroyed).
    fn detach_nodes(&self) {}

    /// Containment in item coordinates; `None` uses the item's rectangle.
    fn contains(&self, item: &Item, point: Point) -> Option<bool> {
        let _ = (item, point);
        None
    }

    /// The accessibility defaults of the element (role, name, value, ...);
    /// what the user sets through `Item::accessible` wins.
    fn semantics(&self, item: &Item, out: &mut crate::semantics::Semantics) {
        let _ = (item, out);
    }

    /// The baseline of the first line in item coordinates (anchors'
    /// `Baseline`); `None`: the top.
    fn baseline(&self, item: &Item) -> Option<f32> {
        let _ = item;
        None
    }

    /// `self` as `Any` (downcasting `Item::content`).
    fn as_any(&self) -> &dyn Any;

    /// The clip of the children instead of `Item::clip`'s rectangle
    /// (`ClippingRectangle`); read by the frame pass in a tracked context.
    #[doc(hidden)]
    fn children_clip(&self, item: &Item) -> Option<ClipNode> {
        let _ = item;
        None
    }

    /// Effects that turn the item's group node into a `Layer` (`Blur`,
    /// `MultiEffect`): the effects and the layer's bounds; tracked.
    #[doc(hidden)]
    fn group_effects(&self, item: &Item) -> Option<(Vec<Effect>, Option<Rect>)> {
        let _ = item;
        None
    }

    /// Whether the element draws over its children (`sync_overlay`).
    #[doc(hidden)]
    fn has_overlay(&self) -> bool {
        false
    }

    /// Creates or updates the nodes drawn over the children under
    /// `cx.content` (the overlay group), right after `sync`.
    #[doc(hidden)]
    fn sync_overlay(&self, item: &Item, cx: &mut SyncContext<'_>) {
        let _ = (item, cx);
    }
}

impl Item {
    /// A new item without parent (all props at their defaults).
    pub fn new() -> Item {
        batch(|| {
            let data = Rc::new_cyclic(|weak: &Weak<ItemData>| {
                let notify = |weak: Weak<ItemData>| {
                    move || {
                        if let Some(data) = weak.upgrade() {
                            Item { data }.mark_dirty();
                        }
                    }
                };
                ItemData {
                    x: Prop::new(0.0),
                    y: Prop::new(0.0),
                    width: Prop::new(0.0),
                    height: Prop::new(0.0),
                    implicit_width: Prop::new(0.0),
                    implicit_height: Prop::new(0.0),
                    z: Prop::new(0.0),
                    visible: Prop::new(true),
                    enabled: Prop::new(true),
                    opacity: Prop::new(1.0),
                    clip: Prop::new(false),
                    scale: Prop::new(1.0),
                    rotation: Prop::new(0.0),
                    transform_origin: Prop::new(TransformOrigin::Center),
                    transform: Prop::new(Transform::IDENTITY),
                    layer_enabled: Prop::new(false),
                    core: ItemCore {
                        id: next_item_id(),
                        parent: Prop::new(WeakItem::default()),
                        children: Prop::new(Vec::new()),
                        window: Prop::new(WindowRef::default()),
                        destroyed: Cell::new(false),
                        scope: Scope::new(),
                        anchors: OnceCell::new(),
                        content: RefCell::new(None),
                        containment: RefCell::new(None),
                        debug_name: RefCell::new(String::new()),
                        owned: RefCell::new(Vec::new()),
                        group_sink: SyncSink::new(notify(weak.clone())),
                        content_sink: SyncSink::new(notify(weak.clone())),
                        nodes: Cell::new(None),
                        dirty: Cell::new(true),
                        subtree_dirty: Cell::new(false),
                    },
                    interaction: Default::default(),
                    accessible: Default::default(),
                }
            });
            let item = Item { data };
            let implicit_width = item.implicit_width.clone();
            item.width.bind_default(move || implicit_width.get());
            let implicit_height = item.implicit_height.clone();
            item.height.bind_default(move || implicit_height.get());
            item.own(&item.x);
            item.own(&item.y);
            item.own(&item.width);
            item.own(&item.height);
            item.own(&item.implicit_width);
            item.own(&item.implicit_height);
            item.own(&item.z);
            item.own(&item.visible);
            item.own(&item.enabled);
            item.own(&item.opacity);
            item.own(&item.clip);
            item.own(&item.scale);
            item.own(&item.rotation);
            item.own(&item.transform_origin);
            item.own(&item.transform);
            item.own(&item.layer_enabled);
            item
        })
    }

    /// The item's id.
    pub fn id(&self) -> ItemId {
        ItemId(self.core.id)
    }

    /// A weak handle.
    pub fn downgrade(&self) -> WeakItem {
        WeakItem {
            data: Rc::downgrade(&self.data),
        }
    }

    /// Registers a prop of this item or of its element: it gets the item
    /// as owner (Behaviors run on the item's window clock) and is cleared
    /// when the item is destroyed.
    pub(crate) fn own<T: Clone + PartialEq + 'static>(&self, prop: &Prop<T>) {
        let owned = prop.set_owner(self.downgrade());
        self.core.owned.borrow_mut().push(owned);
    }

    /// The parent (tracked).
    pub fn parent(&self) -> Option<Item> {
        self.core.parent.with(WeakItem::upgrade)
    }

    /// The parent (untracked).
    pub(crate) fn parent_untracked(&self) -> Option<Item> {
        untracked(|| self.parent())
    }

    /// Re-parents to the end of `parent`'s children (`None`: detaches; the
    /// item lives while a handle exists). Moving into another window moves
    /// its scene nodes.
    pub fn set_parent(&self, parent: Option<&Item>) {
        match parent {
            Some(parent) => parent.add_child(self),
            None => batch(|| self.detach_from_parent(true)),
        }
    }

    /// Appends a child (re-parenting it).
    pub fn add_child(&self, child: impl AsRef<Item>) {
        self.insert_child(usize::MAX, child);
    }

    /// Inserts a child at `index` among the children (clamped).
    pub fn insert_child(&self, index: usize, child: impl AsRef<Item>) {
        let child = child.as_ref();
        if self.is_destroyed() || child.is_destroyed() {
            log::warn!(
                "item {}: cannot add item {}: destroyed",
                self.id().0,
                child.id().0
            );
            return;
        }
        let mut ancestor = Some(self.clone());
        while let Some(item) = ancestor {
            if item == *child {
                log::warn!(
                    "item {}: cannot add item {}: it is the item or one of its ancestors",
                    self.id().0,
                    child.id().0
                );
                return;
            }
            ancestor = item.parent_untracked();
        }
        batch(|| {
            if child.parent_untracked().as_ref() == Some(self) {
                let mut children = self.core.children.get_untracked();
                if let Some(position) = children.iter().position(|c| c == child) {
                    children.remove(position);
                }
                let index = index.min(children.len());
                children.insert(index, child.clone());
                self.core.children.set(children);
                return;
            }
            // Nodes stay when the item moves within one window's scene
            // (the new parent's reconciliation reparents them).
            let keep_nodes = match (child.core.nodes.get(), self.core.nodes.get()) {
                (Some(own), Some(parent)) => own.host == parent.host,
                _ => false,
            };
            child.detach_from_parent(!keep_nodes);
            let mut children = self.core.children.get_untracked();
            let index = index.min(children.len());
            children.insert(index, child.clone());
            self.core.children.set(children);
            child.core.parent.set(self.downgrade());
            child.mark_dirty();
        });
    }

    /// Removes a child (it keeps living while handled; not destroyed).
    pub fn remove_child(&self, child: impl AsRef<Item>) {
        let child = child.as_ref();
        if child.parent_untracked().as_ref() == Some(self) {
            batch(|| child.detach_from_parent(true));
        }
    }

    /// Makes `items` children of this item placed right after `anchor`
    /// (one of its children), in that order (`Repeater`'s delegates).
    pub(crate) fn place_after(&self, anchor: &Item, items: &[Item]) {
        if self.is_destroyed() {
            return;
        }
        batch(|| {
            for item in items {
                if item.is_destroyed() || item.parent_untracked().as_ref() == Some(self) {
                    continue;
                }
                let keep_nodes = match (item.core.nodes.get(), self.core.nodes.get()) {
                    (Some(own), Some(parent)) => own.host == parent.host,
                    _ => false,
                };
                item.detach_from_parent(!keep_nodes);
                item.core.parent.set(self.downgrade());
                item.mark_dirty();
            }
            let current = self.core.children.get_untracked();
            let placed: std::collections::HashSet<ItemId> = items
                .iter()
                .filter(|item| !item.is_destroyed())
                .map(Item::id)
                .collect();
            let mut children: Vec<Item> = Vec::with_capacity(current.len() + items.len());
            let mut inserted = false;
            for child in &current {
                if placed.contains(&child.id()) {
                    continue;
                }
                children.push(child.clone());
                if child == anchor {
                    children.extend(items.iter().filter(|item| !item.is_destroyed()).cloned());
                    inserted = true;
                }
            }
            if !inserted {
                children.extend(items.iter().filter(|item| !item.is_destroyed()).cloned());
            }
            self.core.children.set(children);
        });
    }

    /// Leaves the parent; `release` drops the scene nodes.
    fn detach_from_parent(&self, release: bool) {
        if release {
            self.release_nodes();
        }
        let Some(parent) = self.parent_untracked() else {
            return;
        };
        let mut children = parent.core.children.get_untracked();
        children.retain(|c| c != self);
        parent.core.children.set(children);
        self.core.parent.set(WeakItem::default());
    }

    /// Queues the removal of the item's scene nodes (if any) and resets
    /// the subtree so that it is built again wherever it shows next.
    pub(crate) fn release_nodes(&self) {
        let Some(nodes) = self.core.nodes.get() else {
            return;
        };
        crate::frame::queue_removal(nodes.host, nodes.transform);
        if let Some(window) = untracked(|| self.window()) {
            window.tree_changed();
        }
        self.reset_subtree();
    }

    /// Forgets the nodes of the whole subtree (they were removed or will
    /// be) and marks every item for a full sync.
    pub(crate) fn reset_subtree(&self) {
        let mut stack = vec![self.clone()];
        while let Some(item) = stack.pop() {
            let core = &item.core;
            core.nodes.set(None);
            core.dirty.set(true);
            core.subtree_dirty.set(true);
            core.group_sink.invalidate_quiet();
            core.content_sink.invalidate_quiet();
            let content = core.content.borrow().clone();
            if let Some(content) = content {
                content.detach_nodes();
            }
            stack.extend(core.children.get_untracked());
        }
    }

    /// The children in insertion order (tracked).
    pub fn children(&self) -> Vec<Item> {
        self.core.children.get()
    }

    /// The children in paint order: increasing `z`, then insertion order
    /// (tracked).
    pub(crate) fn paint_order(&self) -> Vec<Item> {
        let mut children = self.children();
        if children.len() > 1 {
            let zs: Vec<f32> = children.iter().map(|child| child.z.get()).collect();
            if zs.windows(2).any(|pair| pair[1] < pair[0]) {
                let mut indexed: Vec<(f32, Item)> = zs.into_iter().zip(children).collect();
                indexed.sort_by(|a, b| a.0.total_cmp(&b.0));
                children = indexed.into_iter().map(|(_, item)| item).collect();
            }
        }
        children
    }

    /// The number of children (tracked).
    pub fn child_count(&self) -> usize {
        self.core.children.with(Vec::len)
    }

    /// Destroys the item (see the module documentation). Idempotent.
    pub fn destroy(&self) {
        if self.core.destroyed.get() {
            return;
        }
        batch(|| {
            self.release_nodes();
            self.destroy_inner();
            self.detach_from_parent(false);
        });
    }

    fn destroy_inner(&self) {
        if self.core.destroyed.replace(true) {
            return;
        }
        let children = self.core.children.get_untracked();
        self.core.children.set(Vec::new());
        for child in children {
            child.core.parent.set(WeakItem::default());
            child.destroy_inner();
        }
        self.core.scope.clear();
        self.clear_interaction();
        if let Some(anchors) = self.core.anchors.get() {
            *anchors.state.borrow_mut() = AnchorState::default();
        }
        let owned = std::mem::take(&mut *self.core.owned.borrow_mut());
        for prop in owned.iter().filter_map(Weak::upgrade) {
            prop.clear_for_destroy();
        }
        self.core.group_sink.clear();
        self.core.content_sink.clear();
        *self.core.containment.borrow_mut() = None;
        self.core.window.set(WindowRef::default());
    }

    /// Drops group B's per-item state (the module documentation: destruction
    /// clears the pointer handlers): the handlers of a running gesture get
    /// `cancel`, then every pointer and key handler is released. Handlers
    /// that hold their item (a `Flickable`'s data is its own handler) would
    /// otherwise keep a destroyed item alive in a cycle.
    fn clear_interaction(&self) {
        let interaction = &self.interaction;
        let gesture = std::mem::take(&mut *interaction.gesture.borrow_mut());
        for handler in &gesture {
            handler.cancel();
        }
        let handlers = std::mem::take(&mut *interaction.handlers.borrow_mut());
        let keys = std::mem::take(&mut *interaction.keys.borrow_mut());
        let hovers = std::mem::take(&mut *interaction.hovers.borrow_mut());
        let taps = std::mem::take(&mut *interaction.taps.borrow_mut());
        let flickable = interaction.flickable.borrow_mut().take();
        // Dropped outside the borrows: a handler's data may own items.
        drop((gesture, handlers, keys, hovers, taps, flickable));
    }

    /// Whether it was destroyed.
    pub fn is_destroyed(&self) -> bool {
        self.core.destroyed.get()
    }

    /// The window of the root of its tree (tracked).
    pub fn window(&self) -> Option<Window> {
        let mut item = self.clone();
        while let Some(parent) = item.parent() {
            item = parent;
        }
        item.core.window.with(WindowRef::upgrade)
    }

    /// The screen of its window (tracked).
    pub fn screen(&self) -> Option<Screen> {
        self.window().and_then(|window| window.screen())
    }

    /// Group C: makes this item the root of `window` (`None`: no longer).
    pub(crate) fn set_window(&self, window: Option<WeakWindow>) {
        self.core.window.set(WindowRef(window));
        self.mark_dirty();
    }

    /// The scope that lives and dies with the item.
    pub fn scope(&self) -> &Scope {
        &self.core.scope
    }

    /// The anchors (created on first use).
    pub fn anchors(&self) -> &ItemAnchors {
        self.core.anchors.get_or_init(|| ItemAnchors::new(self))
    }

    /// The left edge line (`parent.left` in QML).
    pub fn left(&self) -> AnchorLine {
        self.line(Edge::Left)
    }

    /// The right edge line.
    pub fn right(&self) -> AnchorLine {
        self.line(Edge::Right)
    }

    /// The top edge line.
    pub fn top(&self) -> AnchorLine {
        self.line(Edge::Top)
    }

    /// The bottom edge line.
    pub fn bottom(&self) -> AnchorLine {
        self.line(Edge::Bottom)
    }

    /// The horizontal centre line.
    pub fn horizontal_center(&self) -> AnchorLine {
        self.line(Edge::HorizontalCenter)
    }

    /// The vertical centre line.
    pub fn vertical_center(&self) -> AnchorLine {
        self.line(Edge::VerticalCenter)
    }

    /// The baseline.
    pub fn baseline(&self) -> AnchorLine {
        self.line(Edge::Baseline)
    }

    /// An anchor line of this item.
    pub fn line(&self, edge: Edge) -> AnchorLine {
        AnchorLine {
            item: self.downgrade(),
            edge,
        }
    }

    /// The baseline in item coordinates (the content's, else 0; tracked).
    pub(crate) fn baseline_offset(&self) -> f32 {
        let content = self.core.content.borrow().clone();
        content
            .and_then(|content| content.baseline(self))
            .unwrap_or(0.0)
    }

    /// `(x, y, width, height)` in the parent (tracked).
    pub fn geometry(&self) -> Rect {
        Rect::new(
            self.x.get(),
            self.y.get(),
            self.width.get(),
            self.height.get(),
        )
    }

    /// Visible and every ancestor visible (tracked).
    pub fn effective_visible(&self) -> bool {
        self.visible.get()
            && self
                .parent()
                .is_none_or(|parent| parent.effective_visible())
    }

    /// Enabled and every ancestor enabled (tracked).
    pub fn effective_enabled(&self) -> bool {
        self.enabled.get()
            && self
                .parent()
                .is_none_or(|parent| parent.effective_enabled())
    }

    /// The item's transform in its parent (see the module documentation;
    /// tracked).
    pub fn local_transform(&self) -> Transform {
        let mut transform = self.transform.get();
        let scale = self.scale.get();
        let rotation = self.rotation.get();
        if scale != 1.0 || rotation != 0.0 {
            let origin = self
                .transform_origin
                .get()
                .point(self.width.get(), self.height.get());
            transform = transform
                .then(Transform::translate(-origin.x, -origin.y))
                .then(Transform::scale(scale, scale))
                .then(Transform::rotate(rotation.to_radians()))
                .then(Transform::translate(origin.x, origin.y));
        }
        transform.then(Transform::translate(self.x.get(), self.y.get()))
    }

    /// The transform from this item's coordinates to its root's (the
    /// window content item's), untracked.
    fn to_root(&self) -> Transform {
        untracked(|| {
            let mut transform = Transform::IDENTITY;
            let mut item = self.clone();
            while let Some(parent) = item.parent() {
                transform = transform.then(item.local_transform());
                item = parent;
            }
            transform
        })
    }

    /// Maps `point` from this item's coordinates to `other`'s (`None`: the
    /// window's); untracked, from the current values.
    pub fn map_to_item(&self, point: Point, other: Option<&Item>) -> Point {
        let in_root = self.to_root().map_point(point);
        match other {
            None => in_root,
            Some(other) => other
                .to_root()
                .inverse()
                .map_or(in_root, |inverse| inverse.map_point(in_root)),
        }
    }

    /// Maps `point` from `other`'s coordinates (`None`: the window's) to
    /// this item's.
    pub fn map_from_item(&self, point: Point, other: Option<&Item>) -> Point {
        let in_root = match other {
            None => point,
            Some(other) => other.to_root().map_point(point),
        };
        self.to_root()
            .inverse()
            .map_or(in_root, |inverse| inverse.map_point(in_root))
    }

    /// The item's rectangle mapped into the window (bounding box).
    pub fn window_bounds(&self) -> Rect {
        let size = untracked(|| (self.width.get(), self.height.get()));
        self.to_root().map_rect(Rect::new(0.0, 0.0, size.0, size.1))
    }

    /// Whether `point` (item coordinates) is inside: the containment
    /// function if set, else the content's `contains`, else the rectangle.
    pub fn contains(&self, point: Point) -> bool {
        let containment = self.core.containment.borrow().clone();
        if let Some(containment) = containment {
            return containment(point);
        }
        let content = self.core.content.borrow().clone();
        if let Some(content) = content
            && let Some(inside) = content.contains(self, point)
        {
            return inside;
        }
        let (width, height) = untracked(|| (self.width.get(), self.height.get()));
        Rect::new(0.0, 0.0, width, height).contains(point)
    }

    /// Replaces the containment test (QML `containmentMask`).
    pub fn set_containment(&self, contains: Option<Rc<dyn Fn(Point) -> bool>>) {
        *self.core.containment.borrow_mut() = contains;
    }

    /// The topmost visible child containing `point` (item coordinates),
    /// QML `childAt`.
    pub fn child_at(&self, point: Point) -> Option<Item> {
        untracked(|| {
            self.paint_order().into_iter().rev().find(|child| {
                child.visible.get()
                    && child
                        .local_transform()
                        .inverse()
                        .is_some_and(|inverse| child.contains(inverse.map_point(point)))
            })
        })
    }

    /// Sets the element content (once, by the element's constructor).
    pub fn set_content(&self, content: Rc<dyn ItemContent>) {
        let had = self.core.content.borrow_mut().replace(content);
        if had.is_some() {
            // The old content's nodes go with the item's subtree, which is
            // built again (only when the content is replaced).
            batch(|| self.release_nodes());
        }
        if let Some(old) = had {
            old.detach_nodes();
        }
        self.core.content_sink.invalidate();
        self.core.group_sink.invalidate();
    }

    /// The content.
    pub fn content(&self) -> Option<Rc<dyn ItemContent>> {
        self.core.content.borrow().clone()
    }

    /// Marks the content dirty: its `sync` runs in the next frame (elements
    /// call it from their props' change handlers).
    pub fn request_sync(&self) {
        self.core.content_sink.invalidate();
    }

    /// A name for logs and debugging.
    pub fn set_debug_name(&self, name: &str) {
        *self.core.debug_name.borrow_mut() = name.to_owned();
    }

    /// The debugging name ("" when unset).
    pub fn debug_name(&self) -> String {
        self.core.debug_name.borrow().clone()
    }

    /// The frame pass must visit this item: flags it and its ancestors and
    /// tells the window.
    pub(crate) fn mark_dirty(&self) {
        if self.core.destroyed.get() {
            return;
        }
        self.core.dirty.set(true);
        let mut root = self.clone();
        while let Some(parent) = root.parent_untracked() {
            parent.core.subtree_dirty.set(true);
            root = parent;
        }
        let window = untracked(|| root.core.window.get().upgrade());
        if let Some(window) = window {
            window.tree_changed();
        }
    }
}

impl Drop for ItemCore {
    fn drop(&mut self) {
        // An item dropped while still in a scene (its window's host never
        // detached it) leaves its nodes to the host's next frame.
        if let Some(nodes) = self.nodes.get() {
            crate::frame::queue_removal(nodes.host, nodes.transform);
        }
    }
}

#[cfg(test)]
mod tests;
