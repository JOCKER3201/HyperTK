//! HyperTK, no upstream counterpart: `Flickable` with Android's scrolling.
//! Group B (tk-interaction).
//!
//! A flickable shows its content item (children added with
//! [`Flickable::add_content`] go into it) moved by `−content_x`,
//! `−content_y`, clipped when `clip` is set (QML: not by default). The
//! content item has the flickable's size (children anchored to it fill the
//! viewport); `content_width`/`content_height` are the scrollable extent.
//!
//! - **Dragging** (by default with every device class, as QtQuick's
//!   `Flickable` drags with the mouse too; `drag_devices` narrows it):
//!   Android's `ScrollView`/`RecyclerView` behaviour: after the touch slop
//!   (`ViewConfiguration::touch_slop`, pointer slop for mouse) along a
//!   scrollable direction the flickable intercepts the gesture from its
//!   descendants and follows the pointer 1:1 (the slop itself is not
//!   scrolled, as in `RecyclerView`); at release the velocity from
//!   a `hypertk_input::velocity::VelocityTracker` (LSQ2), clamped to
//!   `maximum_flick_velocity`, starts a fling when it exceeds
//!   `ViewConfiguration::minimum_fling_velocity`.
//! - **Fling**: `hypertk_anim::OverScroller::fling` with the window's dp
//!   and the bounds `0..=max(0, content_size − size)`; positions follow
//!   `compute_scroll_offset` on the window's frame clock (the scroller
//!   starts at the first frame after the release). A press during a
//!   fling stops it (and that press does not reach the children: Android's
//!   "catch" of a moving list).
//! - **Bounds** (`bounds_behavior`): `StopAtBounds` (Android's default)
//!   clamps dragging and flings; `DragOverBounds` lets a drag pass the
//!   bounds with half the movement (HyperTK's choice: Android stretches
//!   the content with `EdgeEffect` instead) and springs back with
//!   `OverScroller::spring_back`; `OvershootBounds` lets flings overshoot
//!   by `ViewConfiguration`'s
//!   overfling distance (6 dp) and spring back; `DragAndOvershootBounds`
//!   both. A release outside the bounds springs back instead of flinging.
//!   When the content shrinks while nothing moves, the position is clamped
//!   into the new bounds.
//! - **Wheel and touchpad**: a wheel notch (120) scrolls by Android's
//!   `ViewConfiguration.getScaledVerticalScrollFactor()` (64 dp, the
//!   default `config_verticalScrollFactor`) with an
//!   `OverScroller::start_scroll` of 250 ms (smooth scrolling); notches
//!   arriving during that animation add to its end position. Touchpad
//!   pixel deltas scroll 1:1, and the sequence's `axis_stop` flings with
//!   the velocity of the last 100 ms of deltas. Both stay within the
//!   bounds. Scroll events are taken only while `interactive` and only
//!   when the flickable can scroll in that direction (else they bubble to
//!   an ancestor).
//! - `moving` is true while dragging, flinging, during a smooth scroll and
//!   a touchpad scroll sequence; `movement_started` and `movement_ended`
//!   bracket it; `flick_started`/`flick_ended` a fling.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use hypertk_a11y::{Actions, Role};
use hypertk_anim::OverScroller;
use hypertk_core::geom::Point;
use hypertk_input::velocity::{Strategy, VelocityTracker};
use hypertk_input::{DeviceSet, MotionAction};

use crate::animation::FrameClock;
use crate::dispatch::config_for;
use crate::handlers::{Handler, PointerEvent, Response};
use crate::item::{Item, ItemContent, SyncContext};
use crate::reactive::{Memo, Prop, Signal, Subscription, untracked};

#[cfg(test)]
mod tests;

/// `ViewConfiguration.OVERFLING_DISTANCE` (dp; `ViewConfiguration.java`).
pub const OVERFLING_DISTANCE: f32 = 6.0;

/// `config_verticalScrollFactor` and `config_horizontalScrollFactor` (dp;
/// `core/res/res/values/config.xml`): the distance of one wheel notch.
pub const SCROLL_FACTOR: f32 = 64.0;

/// `Scroller.DEFAULT_DURATION`: the smooth scroll of a wheel notch.
pub const SMOOTH_SCROLL_DURATION: Duration = Duration::from_millis(250);

/// Scrollable directions (QML `flickableDirection`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum FlickableDirection {
    /// Vertical if the content is taller, horizontal if wider, both if both
    /// (QML `AutoFlickDirection`).
    #[default]
    Auto,
    /// Only horizontal.
    Horizontal,
    /// Only vertical.
    Vertical,
    /// Both.
    Both,
}

/// What happens at the content's edges (QML `boundsBehavior`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum BoundsBehavior {
    /// Never past the edges (Android's lists).
    #[default]
    StopAtBounds,
    /// Dragging past the edges with resistance, then spring back.
    DragOverBounds,
    /// Flings overshoot and spring back.
    OvershootBounds,
    /// Both.
    DragAndOvershootBounds,
}

impl BoundsBehavior {
    fn drag_over(self) -> bool {
        matches!(
            self,
            BoundsBehavior::DragOverBounds | BoundsBehavior::DragAndOvershootBounds
        )
    }

    fn overshoot(self) -> bool {
        matches!(
            self,
            BoundsBehavior::OvershootBounds | BoundsBehavior::DragAndOvershootBounds
        )
    }
}

/// A pointer drag being followed.
#[derive(Clone, Copy, Debug)]
struct DragTrack {
    id: i32,
    down_time: Duration,
    start: Point,
    last: Point,
    dragging: bool,
    /// The unresisted content position while dragging (for
    /// `DragOverBounds`).
    raw: Point,
}

/// A scroller animation waiting for its first frame.
#[derive(Clone, Copy, Debug)]
enum Pending {
    /// A fling with the scroller's velocity (px/s, content direction).
    Fling(f64, f64),
    /// A smooth scroll to a position.
    ScrollTo(f64, f64),
    /// Back into the bounds.
    SpringBack,
}

/// What the running animation is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AnimKind {
    Fling,
    Scroll,
    SpringBack,
}

/// A touchpad scroll sequence.
#[derive(Clone, Debug)]
struct TouchpadTrack {
    accumulated: Point,
    last_time: Duration,
    tracker: VelocityTracker,
}

struct FlickState {
    drag: Option<DragTrack>,
    tracker: VelocityTracker,
    scroller: Option<OverScroller>,
    pending: Option<Pending>,
    kind: Option<AnimKind>,
    ticking: bool,
    ticker: Option<Subscription>,
    touchpad: Option<TouchpadTrack>,
    moving: bool,
}

/// The props of a [`Flickable`].
pub struct FlickableData {
    /// The item (the viewport).
    pub item: Item,
    /// The content item (moved by the scroll position).
    pub content_item: Item,
    /// Horizontal scroll position (QML `contentX`; writing it scrolls).
    pub content_x: Prop<f32>,
    /// Vertical scroll position.
    pub content_y: Prop<f32>,
    /// The content's width (default: bound to the content item's
    /// children's extent; QML requires setting it).
    pub content_width: Prop<f32>,
    /// The content's height.
    pub content_height: Prop<f32>,
    /// Extra scrollable room after the content's right edge (QML `rightMargin`, default 0): the largest
    /// `content_x` is `content_width + right_margin - width`.
    pub right_margin: Prop<f32>,
    /// Extra scrollable room below the content (QML `bottomMargin`, default 0): the largest `content_y` is
    /// `content_height + bottom_margin - height`.
    pub bottom_margin: Prop<f32>,
    /// Whether the user can scroll it (default true).
    pub interactive: Prop<bool>,
    /// Directions.
    pub flickable_direction: Prop<FlickableDirection>,
    /// Edges.
    pub bounds_behavior: Prop<BoundsBehavior>,
    /// The devices whose drags scroll (default `DeviceSet::ALL`, as
    /// QtQuick's `Flickable`, which drags with the mouse too; narrow it,
    /// e.g. to `DeviceSet::TOUCH`, for Android's "drags are touch's"). Wheel
    /// and touchpad scrolling do not depend on it.
    pub drag_devices: Prop<DeviceSet>,
    /// The fastest fling in px/s (default
    /// `ViewConfiguration::maximum_fling_velocity`).
    pub maximum_flick_velocity: Prop<Option<f32>>,
    /// Dragging or flinging (read-only).
    pub moving: Memo<bool>,
    /// Dragging (read-only).
    pub dragging: Memo<bool>,
    /// Flinging (read-only).
    pub flicking: Memo<bool>,
    /// At the left edge (read-only).
    pub at_x_beginning: Memo<bool>,
    /// At the right edge (read-only).
    pub at_x_end: Memo<bool>,
    /// At the top (read-only).
    pub at_y_beginning: Memo<bool>,
    /// At the bottom (read-only).
    pub at_y_end: Memo<bool>,
    /// Movement started.
    pub movement_started: Signal<()>,
    /// Movement ended (the position is at rest).
    pub movement_ended: Signal<()>,
    /// A fling started.
    pub flick_started: Signal<()>,
    /// A fling ended.
    pub flick_ended: Signal<()>,
    dragging_prop: Prop<bool>,
    flicking_prop: Prop<bool>,
    animating_prop: Prop<bool>,
    state: RefCell<FlickState>,
    weak_self: RefCell<Weak<FlickableData>>,
}

element_handle! {
    /// A scrollable viewport (QML `Flickable`) with Android's scrolling.
    Flickable => FlickableData
}

/// The flickable's element content: its accessibility semantics (no
/// nodes of its own).
pub(crate) struct FlickableContent {
    data: Weak<FlickableData>,
    /// The role it exports (`ScrollView`; views set `List`/`Grid`).
    pub(crate) role: Cell<Role>,
}

impl ItemContent for FlickableContent {
    fn sync(&self, _item: &Item, _cx: &mut SyncContext<'_>) {}

    fn semantics(&self, _item: &Item, out: &mut crate::semantics::Semantics) {
        out.role = self.role.get();
        if let Some(data) = self.data.upgrade() {
            let (horizontal, vertical) = untracked(|| data.axes());
            let mut actions = Actions::NONE;
            if vertical {
                actions = actions | Actions::SCROLL_UP | Actions::SCROLL_DOWN;
            }
            if horizontal {
                actions = actions | Actions::SCROLL_LEFT | Actions::SCROLL_RIGHT;
            }
            out.actions = out.actions | actions;
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Flickable {
    /// An empty flickable.
    pub fn new() -> Flickable {
        let item = Item::new();
        let content_item = Item::new();
        item.add_child(&content_item);
        let content_x = Prop::new(0.0f32);
        let content_y = Prop::new(0.0f32);
        let content_width = {
            let content = content_item.downgrade();
            Prop::bound(move || {
                content.upgrade().map_or(0.0, |content| {
                    content
                        .children()
                        .iter()
                        .map(|c| c.x.get() + c.width.get())
                        .fold(0.0f32, f32::max)
                })
            })
        };
        let content_height = {
            let content = content_item.downgrade();
            Prop::bound(move || {
                content.upgrade().map_or(0.0, |content| {
                    content
                        .children()
                        .iter()
                        .map(|c| c.y.get() + c.height.get())
                        .fold(0.0f32, f32::max)
                })
            })
        };
        {
            let x = content_x.clone();
            content_item.x.bind(move || -x.get());
            let y = content_y.clone();
            content_item.y.bind(move || -y.get());
            let viewport = item.downgrade();
            content_item
                .width
                .bind(move || viewport.upgrade().map_or(0.0, |v| v.width.get()));
            let viewport = item.downgrade();
            content_item
                .height
                .bind(move || viewport.upgrade().map_or(0.0, |v| v.height.get()));
        }
        let dragging_prop = Prop::new(false);
        let flicking_prop = Prop::new(false);
        let animating_prop = Prop::new(false);
        let moving = {
            let (d, f, a) = (
                dragging_prop.clone(),
                flicking_prop.clone(),
                animating_prop.clone(),
            );
            Memo::new(move || d.get() || f.get() || a.get())
        };
        let right_margin = Prop::new(0.0f32);
        let bottom_margin = Prop::new(0.0f32);
        let edge = |position: &Prop<f32>,
                    extent: &Prop<f32>,
                    margin: &Prop<f32>,
                    size: Box<dyn Fn() -> f32>,
                    end: bool| {
            let (position, extent, margin) = (position.clone(), extent.clone(), margin.clone());
            Memo::new(move || {
                if end {
                    position.get() >= (extent.get() + margin.get().max(0.0) - size()).max(0.0)
                } else {
                    position.get() <= 0.0
                }
            })
        };
        let width_of = |item: &Item| -> Box<dyn Fn() -> f32> {
            let weak = item.downgrade();
            Box::new(move || weak.upgrade().map_or(0.0, |i| i.width.get()))
        };
        let height_of = |item: &Item| -> Box<dyn Fn() -> f32> {
            let weak = item.downgrade();
            Box::new(move || weak.upgrade().map_or(0.0, |i| i.height.get()))
        };
        let data = Rc::new(FlickableData {
            at_x_beginning: edge(
                &content_x,
                &content_width,
                &right_margin,
                width_of(&item),
                false,
            ),
            at_x_end: edge(
                &content_x,
                &content_width,
                &right_margin,
                width_of(&item),
                true,
            ),
            at_y_beginning: edge(
                &content_y,
                &content_height,
                &bottom_margin,
                height_of(&item),
                false,
            ),
            at_y_end: edge(
                &content_y,
                &content_height,
                &bottom_margin,
                height_of(&item),
                true,
            ),
            item: item.clone(),
            content_item,
            content_x,
            content_y,
            content_width,
            content_height,
            right_margin,
            bottom_margin,
            interactive: Prop::new(true),
            flickable_direction: Prop::new(FlickableDirection::Auto),
            bounds_behavior: Prop::new(BoundsBehavior::StopAtBounds),
            drag_devices: Prop::new(DeviceSet::ALL),
            maximum_flick_velocity: Prop::new(None),
            moving,
            dragging: dragging_prop.read_only(),
            flicking: flicking_prop.read_only(),
            movement_started: Signal::new(),
            movement_ended: Signal::new(),
            flick_started: Signal::new(),
            flick_ended: Signal::new(),
            dragging_prop,
            flicking_prop,
            animating_prop,
            state: RefCell::new(FlickState {
                drag: None,
                tracker: VelocityTracker::new(Strategy::Lsq2),
                scroller: None,
                pending: None,
                kind: None,
                ticking: false,
                ticker: None,
                touchpad: None,
                moving: false,
            }),
            weak_self: RefCell::new(Weak::new()),
        });
        *data.weak_self.borrow_mut() = Rc::downgrade(&data);
        item.handlers().add(data.clone());
        *item.interaction.flickable.borrow_mut() = Some(Rc::downgrade(&data));
        item.set_content(Rc::new(FlickableContent {
            data: Rc::downgrade(&data),
            role: Cell::new(Role::ScrollView),
        }));
        // Content that shrinks under a resting position: clamp into bounds.
        {
            let weak = Rc::downgrade(&data);
            item.scope().effect(move || {
                let Some(data) = weak.upgrade() else {
                    return;
                };
                let max = data.max_tracked();
                let moving = data.moving.get();
                untracked(|| {
                    if moving {
                        return;
                    }
                    let x = data.content_x.get_untracked();
                    let y = data.content_y.get_untracked();
                    if x > max.x && x > 0.0 {
                        data.content_x.set(max.x.max(0.0));
                    }
                    if y > max.y && y > 0.0 {
                        data.content_y.set(max.y.max(0.0));
                    }
                });
            });
        }
        Flickable(data)
    }

    /// Adds a child to the content item.
    pub fn add_content(&self, child: impl AsRef<Item>) {
        self.content_item.add_child(child);
    }

    /// Starts a fling with `velocity` in px/s (QML `flick`): the velocity
    /// of the content's movement, as a finger would move it (positive y
    /// moves the content down, towards the beginning).
    pub fn flick(&self, velocity: Point) {
        let (horizontal, vertical) = untracked(|| self.axes());
        let vx = if horizontal { -velocity.x } else { 0.0 };
        let vy = if vertical { -velocity.y } else { 0.0 };
        if vx == 0.0 && vy == 0.0 {
            return;
        }
        self.0.start(Pending::Fling(f64::from(vx), f64::from(vy)));
    }

    /// Stops a fling where it is (QML `cancelFlick`).
    pub fn cancel_flick(&self) {
        self.0.stop_animation();
        self.0.maybe_end_moving();
    }

    /// Springs back inside the bounds (QML `returnToBounds`).
    pub fn return_to_bounds(&self) {
        if untracked(|| self.0.out_of_bounds()) {
            self.0.start(Pending::SpringBack);
        }
    }

    /// Scrolls smoothly to a position (an `OverScroller::start_scroll` of
    /// 250 ms; clamped to the bounds).
    pub fn scroll_to(&self, position: Point) {
        let max = untracked(|| self.max());
        let x = position.x.clamp(0.0, max.x);
        let y = position.y.clamp(0.0, max.y);
        self.0.start(Pending::ScrollTo(f64::from(x), f64::from(y)));
    }
}

impl FlickableData {
    /// The largest scroll positions (tracked).
    fn max_tracked(&self) -> Point {
        Point::new(
            (self.scroll_width_tracked() - self.item.width.get()).max(0.0),
            (self.scroll_height_tracked() - self.item.height.get()).max(0.0),
        )
    }

    /// The scrollable width: the content's and the right margin (tracked).
    fn scroll_width_tracked(&self) -> f32 {
        self.content_width.get() + self.right_margin.get().max(0.0)
    }

    /// The scrollable height: the content's and the bottom margin (tracked).
    fn scroll_height_tracked(&self) -> f32 {
        self.content_height.get() + self.bottom_margin.get().max(0.0)
    }

    /// The largest scroll positions.
    pub(crate) fn max(&self) -> Point {
        untracked(|| self.max_tracked())
    }

    /// The scrollable axes (horizontal, vertical).
    pub(crate) fn axes(&self) -> (bool, bool) {
        let width = self.item.width.get_untracked();
        let height = self.item.height.get_untracked();
        match self.flickable_direction.get_untracked() {
            FlickableDirection::Auto => untracked(|| {
                (
                    self.scroll_width_tracked() > width,
                    self.scroll_height_tracked() > height,
                )
            }),
            FlickableDirection::Horizontal => (true, false),
            FlickableDirection::Vertical => (false, true),
            FlickableDirection::Both => (true, true),
        }
    }

    fn position(&self) -> Point {
        Point::new(
            self.content_x.get_untracked(),
            self.content_y.get_untracked(),
        )
    }

    fn out_of_bounds(&self) -> bool {
        let p = self.position();
        let max = self.max();
        p.x < 0.0 || p.y < 0.0 || p.x > max.x || p.y > max.y
    }

    fn px_per_dp(&self) -> f32 {
        untracked(|| self.item.window())
            .map_or(1.0, |w| w.dp().get_untracked())
            .max(f32::MIN_POSITIVE)
    }

    fn clock(&self) -> FrameClock {
        untracked(|| self.item.window())
            .map(|w| w.clock())
            .unwrap_or_else(FrameClock::app)
    }

    /// Sets the scroll position on the scrollable axes.
    fn set_position(&self, position: Point) {
        let (horizontal, vertical) = self.axes();
        if horizontal {
            self.content_x.set(position.x);
        }
        if vertical {
            self.content_y.set(position.y);
        }
    }

    fn start_moving(&self) {
        let start = {
            let mut state = self.state.borrow_mut();
            !std::mem::replace(&mut state.moving, true)
        };
        if start {
            self.movement_started.emit(());
        }
    }

    fn maybe_end_moving(&self) {
        let end = {
            let mut state = self.state.borrow_mut();
            let busy = state.drag.is_some_and(|d| d.dragging)
                || state.kind.is_some()
                || state.pending.is_some()
                || state.touchpad.is_some();
            if !busy && state.moving {
                state.moving = false;
                true
            } else {
                false
            }
        };
        if end {
            self.movement_ended.emit(());
        }
    }

    /// Starts a scroller animation at the next frame.
    fn start(&self, pending: Pending) {
        let was_fling = self.stop_animation_quiet();
        let kind = match pending {
            Pending::Fling(..) => AnimKind::Fling,
            Pending::ScrollTo(..) => AnimKind::Scroll,
            Pending::SpringBack => AnimKind::SpringBack,
        };
        let add_ticker = {
            let mut state = self.state.borrow_mut();
            state.pending = Some(pending);
            state.kind = Some(kind);
            !std::mem::replace(&mut state.ticking, true)
        };
        if add_ticker {
            let weak = self.weak_self.borrow().clone();
            let subscription = self
                .clock()
                .add_ticker(move |now| weak.upgrade().is_some_and(|data| data.tick(now)));
            self.state.borrow_mut().ticker = Some(subscription);
        }
        self.start_moving();
        if was_fling && kind != AnimKind::Fling {
            self.flicking_prop.set(false);
            self.flick_ended.emit(());
        }
        self.animating_prop.set(true);
        if kind == AnimKind::Fling {
            self.flicking_prop.set(true);
            if !was_fling {
                self.flick_started.emit(());
            }
        }
    }

    /// Stops the animation without signals; returns whether it was a fling.
    fn stop_animation_quiet(&self) -> bool {
        let mut state = self.state.borrow_mut();
        state.scroller = None;
        state.pending = None;
        state.kind.take() == Some(AnimKind::Fling)
    }

    /// Stops the animation where it is.
    fn stop_animation(&self) {
        let was_fling = self.stop_animation_quiet();
        self.animating_prop.set(false);
        if was_fling {
            self.flicking_prop.set(false);
            self.flick_ended.emit(());
        }
    }

    /// One frame of the scroller.
    fn tick(&self, now: Duration) -> bool {
        let pending = self.state.borrow_mut().pending.take();
        if let Some(pending) = pending {
            let start = self.position();
            let max = self.max();
            let mut scroller = OverScroller::new(self.px_per_dp());
            let start64 = (f64::from(start.x), f64::from(start.y));
            let max64 = (f64::from(max.x), f64::from(max.y));
            match pending {
                Pending::Fling(vx, vy) => {
                    let over = if self.bounds_behavior.get_untracked().overshoot() {
                        f64::from(OVERFLING_DISTANCE * self.px_per_dp())
                    } else {
                        0.0
                    };
                    scroller.fling(now, start64, (vx, vy), (0.0, 0.0), max64, (over, over));
                }
                Pending::ScrollTo(x, y) => {
                    scroller.start_scroll(
                        now,
                        start64,
                        (x - start64.0, y - start64.1),
                        SMOOTH_SCROLL_DURATION,
                    );
                }
                Pending::SpringBack => {
                    scroller.spring_back(now, start64, (0.0, 0.0), max64);
                }
            }
            self.state.borrow_mut().scroller = Some(scroller);
            return true;
        }
        let step = {
            let mut state = self.state.borrow_mut();
            match state.scroller.as_mut() {
                Some(scroller) => {
                    let running = scroller.compute_scroll_offset(now);
                    Some((running, scroller.current()))
                }
                None => None,
            }
        };
        let Some((running, (x, y))) = step else {
            self.state.borrow_mut().ticking = false;
            return false;
        };
        self.set_position(Point::new(x as f32, y as f32));
        if running {
            return true;
        }
        // Finished.
        let kind = {
            let mut state = self.state.borrow_mut();
            state.scroller = None;
            state.ticking = false;
            state.kind.take()
        };
        self.animating_prop.set(false);
        if kind == Some(AnimKind::Fling) {
            self.flicking_prop.set(false);
            self.flick_ended.emit(());
        }
        self.maybe_end_moving();
        false
    }

    /// Applies a drag movement of the pointer (`delta` = finger movement).
    fn drag_by(&self, delta: Point) {
        let (horizontal, vertical) = self.axes();
        let max = self.max();
        let drag_over = self.bounds_behavior.get_untracked().drag_over();
        let raw = {
            let mut state = self.state.borrow_mut();
            let Some(drag) = state.drag.as_mut() else {
                return;
            };
            if horizontal {
                drag.raw.x -= delta.x;
            }
            if vertical {
                drag.raw.y -= delta.y;
            }
            drag.raw
        };
        let resist = |raw: f32, max: f32| -> f32 {
            if !drag_over {
                raw.clamp(0.0, max)
            } else if raw < 0.0 {
                raw / 2.0
            } else if raw > max {
                max + (raw - max) / 2.0
            } else {
                raw
            }
        };
        self.set_position(Point::new(resist(raw.x, max.x), resist(raw.y, max.y)));
    }

    /// The unresisted position that shows as the current one.
    fn raw_position(&self) -> Point {
        let p = self.position();
        let max = self.max();
        let unresist = |v: f32, max: f32| -> f32 {
            if v < 0.0 {
                v * 2.0
            } else if v > max {
                max + (v - max) * 2.0
            } else {
                v
            }
        };
        Point::new(unresist(p.x, max.x), unresist(p.y, max.y))
    }

    /// A press of a drag device: starts following it. Returns whether the
    /// press caught a moving content (and is taken from the children).
    fn press(&self, event: &PointerEvent<'_>) -> bool {
        let motion = event.motion;
        {
            let state = self.state.borrow();
            if let Some(drag) = state.drag
                && drag.down_time == motion.down_time
                && drag.start == event.position
            {
                // The same press seen through intercept and handle.
                return drag.dragging;
            }
        }
        let moving = {
            let state = self.state.borrow();
            state.kind.is_some() || state.pending.is_some()
        };
        if moving {
            self.stop_animation();
        }
        let raw = self.raw_position();
        let id = motion.pointers.first().map_or(0, |p| p.id);
        {
            let mut state = self.state.borrow_mut();
            state.tracker.clear();
            let mut local = motion.clone();
            local.pointers = event.pointers.clone();
            state.tracker.add_movement(&local);
            state.drag = Some(DragTrack {
                id,
                down_time: motion.down_time,
                start: event.position,
                last: event.position,
                dragging: moving,
                raw,
            });
        }
        if moving {
            self.dragging_prop.set(true);
        } else {
            self.maybe_end_moving();
        }
        moving
    }

    /// A movement of the followed press; returns `(dragging, started)`.
    fn movement(&self, event: &PointerEvent<'_>) -> (bool, bool) {
        let (horizontal, vertical) = self.axes();
        let slop = config_for(&self.item).slop_for(event.motion.device);
        let (delta, started, dragging) = {
            let mut state = self.state.borrow_mut();
            let mut local = event.motion.clone();
            local.pointers = event.pointers.clone();
            state.tracker.add_movement(&local);
            let Some(drag) = state.drag.as_mut() else {
                return (false, false);
            };
            let position = event
                .pointers
                .iter()
                .find(|p| p.id == drag.id)
                .map_or(event.position, |p| p.position);
            let mut started = false;
            if !drag.dragging {
                let total = position - drag.start;
                let past_x = horizontal && total.x.abs() > slop;
                let past_y = vertical && total.y.abs() > slop;
                if past_x || past_y {
                    drag.dragging = true;
                    started = true;
                    // RecyclerView: the slop itself is not scrolled.
                    if past_x {
                        drag.last.x = drag.start.x + slop * total.x.signum();
                    }
                    if past_y {
                        drag.last.y = drag.start.y + slop * total.y.signum();
                    }
                }
            }
            if !drag.dragging {
                return (false, false);
            }
            let delta = position - drag.last;
            drag.last = position;
            (delta, started, drag.dragging)
        };
        if started {
            self.dragging_prop.set(true);
            self.start_moving();
        }
        if delta != Point::ZERO {
            self.drag_by(delta);
        }
        (dragging, started)
    }

    /// The release of the followed press.
    fn release(&self, event: &PointerEvent<'_>) {
        let (dragging, velocity) = {
            let mut state = self.state.borrow_mut();
            // A pointer that rested before lifting has no velocity left.
            let mut local = event.motion.clone();
            local.pointers = event.pointers.clone();
            state.tracker.add_movement(&local);
            let Some(drag) = state.drag.take() else {
                return;
            };
            let max = self
                .maximum_flick_velocity
                .get_untracked()
                .unwrap_or_else(|| config_for(&self.item).maximum_fling_velocity);
            let (vx, vy) = state.tracker.velocity(drag.id, max);
            state.tracker.clear();
            (drag.dragging, Point::new(vx, vy))
        };
        if !dragging {
            return;
        }
        self.dragging_prop.set(false);
        self.settle_after(velocity);
    }

    /// After a drag or touchpad scroll: fling with the content velocity
    /// `velocity` (finger direction), spring back, or rest.
    fn settle_after(&self, finger_velocity: Point) {
        if self.out_of_bounds() {
            self.start(Pending::SpringBack);
            return;
        }
        let (horizontal, vertical) = self.axes();
        let min = config_for(&self.item).minimum_fling_velocity;
        let vx = if horizontal && finger_velocity.x.abs() >= min {
            -finger_velocity.x
        } else {
            0.0
        };
        let vy = if vertical && finger_velocity.y.abs() >= min {
            -finger_velocity.y
        } else {
            0.0
        };
        if vx != 0.0 || vy != 0.0 {
            self.start(Pending::Fling(f64::from(vx), f64::from(vy)));
        } else {
            self.maybe_end_moving();
        }
    }

    /// A press or drag of this device scrolls.
    fn drags_with(&self, event: &PointerEvent<'_>) -> bool {
        self.interactive.get_untracked()
            && self
                .drag_devices
                .get_untracked()
                .contains(event.motion.device)
    }

    /// A wheel or touchpad scroll event.
    fn scroll(&self, event: &PointerEvent<'_>) -> Response {
        let motion = event.motion;
        let Some(scroll) = motion.scroll else {
            return Response::Ignore;
        };
        if !self.interactive.get_untracked() {
            return Response::Ignore;
        }
        let (horizontal, vertical) = self.axes();
        let position = self.position();
        let max = self.max();
        let can_scroll = |delta: Point| {
            (horizontal
                && ((delta.x > 0.0 && position.x < max.x) || (delta.x < 0.0 && position.x > 0.0)))
                || (vertical
                    && ((delta.y > 0.0 && position.y < max.y)
                        || (delta.y < 0.0 && position.y > 0.0)))
        };
        if scroll.value120 != (0, 0) {
            // Wheel notches: a smooth scroll of 64 dp per notch.
            let factor = SCROLL_FACTOR * self.px_per_dp();
            let delta = Point::new(
                scroll.value120.0 as f32 / 120.0 * factor,
                scroll.value120.1 as f32 / 120.0 * factor,
            );
            if !can_scroll(delta) {
                return Response::Ignore;
            }
            let base = {
                let state = self.state.borrow();
                match (state.kind, state.pending, state.scroller.as_ref()) {
                    (Some(AnimKind::Scroll), Some(Pending::ScrollTo(x, y)), _) => {
                        Point::new(x as f32, y as f32)
                    }
                    (Some(AnimKind::Scroll), _, Some(scroller)) => {
                        let (x, y) = scroller.final_position();
                        Point::new(x as f32, y as f32)
                    }
                    _ => position,
                }
            };
            let target = Point::new(
                if horizontal {
                    (base.x + delta.x).clamp(0.0, max.x)
                } else {
                    position.x
                },
                if vertical {
                    (base.y + delta.y).clamp(0.0, max.y)
                } else {
                    position.y
                },
            );
            self.start(Pending::ScrollTo(f64::from(target.x), f64::from(target.y)));
            return Response::Take;
        }
        // Touchpad or continuous: pixels 1:1.
        let active = self.state.borrow().touchpad.is_some();
        if scroll.stop {
            if !active {
                return Response::Ignore;
            }
            let track = self.state.borrow_mut().touchpad.take();
            let mut velocity = Point::ZERO;
            if let Some(track) = track {
                let max_v = self
                    .maximum_flick_velocity
                    .get_untracked()
                    .unwrap_or_else(|| config_for(&self.item).maximum_fling_velocity);
                // A sequence that rested before the fingers lifted has no
                // velocity left (VelocityTracker's 40 ms rule).
                if motion.time.saturating_sub(track.last_time) <= Duration::from_millis(40) {
                    let (vx, vy) = track.tracker.velocity(0, max_v);
                    // The deltas move the content position: as a finger
                    // moving the other way.
                    velocity = Point::new(-vx, -vy);
                }
            }
            self.animating_prop.set(false);
            self.settle_after(velocity);
            return Response::Take;
        }
        let delta = scroll.delta;
        if delta == Point::ZERO {
            return if active {
                Response::Take
            } else {
                Response::Ignore
            };
        }
        if !active && !can_scroll(delta) {
            return Response::Ignore;
        }
        if !active {
            self.stop_animation();
            self.state.borrow_mut().touchpad = Some(TouchpadTrack {
                accumulated: Point::ZERO,
                last_time: motion.time,
                tracker: VelocityTracker::new(Strategy::Lsq2),
            });
            self.animating_prop.set(true);
            self.start_moving();
        }
        {
            let mut state = self.state.borrow_mut();
            if let Some(track) = state.touchpad.as_mut() {
                track.accumulated = track.accumulated + delta;
                track.last_time = motion.time;
                let a = track.accumulated;
                track.tracker.add_point(0, motion.time, a.x, a.y);
            }
        }
        let target = Point::new(
            if horizontal {
                (position.x + delta.x).clamp(0.0, max.x)
            } else {
                position.x
            },
            if vertical {
                (position.y + delta.y).clamp(0.0, max.y)
            } else {
                position.y
            },
        );
        self.set_position(target);
        Response::Take
    }

    /// Sets the role the flickable exports (views: `List`, `Grid`).
    pub(crate) fn set_role(&self, role: Role) {
        if let Some(content) = self.item.content()
            && let Some(content) = content.as_any().downcast_ref::<FlickableContent>()
        {
            content.role.set(role);
        }
    }

    /// Stops any animation and places the content at `position` (views'
    /// `position_view_at_index`).
    pub(crate) fn jump_to(&self, position: Point) {
        self.stop_animation();
        self.set_position(position);
        self.maybe_end_moving();
    }

    /// Scrolls by a page for accessibility (viewport size minus 10 %).
    pub(crate) fn scroll_page(&self, dx: f32, dy: f32) {
        let width = self.item.width.get_untracked();
        let height = self.item.height.get_untracked();
        let position = self.position();
        let max = self.max();
        let target = Point::new(
            (position.x + dx * width * 0.9).clamp(0.0, max.x),
            (position.y + dy * height * 0.9).clamp(0.0, max.y),
        );
        self.start(Pending::ScrollTo(f64::from(target.x), f64::from(target.y)));
    }

    /// Scrolls (without animation) so that `rect` (content coordinates) is
    /// visible.
    pub(crate) fn ensure_visible(&self, rect: hypertk_core::geom::Rect) {
        let width = self.item.width.get_untracked();
        let height = self.item.height.get_untracked();
        let position = self.position();
        let max = self.max();
        let fit = |pos: f32, start: f32, len: f32, view: f32, max: f32| -> f32 {
            let target = if start < pos {
                start
            } else if start + len > pos + view {
                (start + len - view).min(start)
            } else {
                pos
            };
            target.clamp(0.0, max)
        };
        self.stop_animation();
        self.set_position(Point::new(
            fit(position.x, rect.x, rect.width, width, max.x),
            fit(position.y, rect.y, rect.height, height, max.y),
        ));
    }
}

impl Handler for FlickableData {
    fn devices(&self) -> DeviceSet {
        self.drag_devices.get_untracked() | DeviceSet::POINTER
    }

    fn is_enabled(&self) -> bool {
        self.interactive.get_untracked()
    }

    fn handle(&self, event: &PointerEvent<'_>) -> Response {
        match event.motion.action {
            MotionAction::Scroll => self.scroll(event),
            MotionAction::Down => {
                if !self.drags_with(event) {
                    // Another device's press still stops an animation.
                    if self.state.borrow().kind.is_some() {
                        self.stop_animation();
                        self.maybe_end_moving();
                    }
                    return Response::Ignore;
                }
                if self.press(event) {
                    Response::Exclusive
                } else {
                    Response::Take
                }
            }
            MotionAction::Move | MotionAction::PointerDown | MotionAction::PointerUp => {
                if self.state.borrow().drag.is_none() {
                    return Response::Ignore;
                }
                match self.movement(event) {
                    (_, true) => Response::Exclusive,
                    _ => Response::Take,
                }
            }
            MotionAction::Up => {
                if self.state.borrow().drag.is_none() {
                    return Response::Ignore;
                }
                self.release(event);
                Response::Take
            }
            _ => Response::Ignore,
        }
    }

    fn intercept(&self, event: &PointerEvent<'_>) -> bool {
        match event.motion.action {
            MotionAction::Down => {
                if !self.drags_with(event) {
                    if self.state.borrow().kind.is_some() {
                        self.stop_animation();
                        self.maybe_end_moving();
                    }
                    self.state.borrow_mut().drag = None;
                    return false;
                }
                self.press(event)
            }
            MotionAction::Move | MotionAction::PointerDown | MotionAction::PointerUp => {
                if self.state.borrow().drag.is_none() {
                    return false;
                }
                self.movement(event).0
            }
            MotionAction::Up => {
                // The press went to a child and was never a drag.
                let drag = self.state.borrow_mut().drag.take();
                if drag.is_some_and(|d| d.dragging) {
                    self.dragging_prop.set(false);
                    self.maybe_end_moving();
                }
                false
            }
            _ => false,
        }
    }

    fn cancel(&self) {
        let drag = {
            let mut state = self.state.borrow_mut();
            state.tracker.clear();
            state.drag.take()
        };
        if drag.is_some_and(|d| d.dragging) {
            self.dragging_prop.set(false);
            if self.out_of_bounds() {
                self.start(Pending::SpringBack);
            } else {
                self.maybe_end_moving();
            }
        }
    }
}

impl Default for Flickable {
    fn default() -> Self {
        Flickable::new()
    }
}
