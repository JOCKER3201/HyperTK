//! HyperTK, no upstream counterpart: the types the recognisers share (the
//! architect's file; both build agents use it, neither edits it).

use std::ops::{Add, AddAssign, Mul, Neg, Sub, SubAssign};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::navigation::NavigationState;

/// A point or a vector: in an output's logical pixels, origin at the
/// output's top left, y down (touchscreens), or in libinput's normalized
/// touchpad units (touchpads).
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Vec2 {
    /// x.
    pub x: f64,
    /// y.
    pub y: f64,
}

impl Vec2 {
    /// The origin.
    pub const ZERO: Vec2 = Vec2 { x: 0.0, y: 0.0 };

    /// A vector.
    pub const fn new(x: f64, y: f64) -> Vec2 {
        Vec2 { x, y }
    }

    /// The Euclidean length.
    pub fn length(self) -> f64 {
        self.x.hypot(self.y)
    }

    /// The dot product.
    pub fn dot(self, other: Vec2) -> f64 {
        self.x * other.x + self.y * other.y
    }
}

impl Add for Vec2 {
    type Output = Vec2;
    fn add(self, rhs: Vec2) -> Vec2 {
        Vec2::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl AddAssign for Vec2 {
    fn add_assign(&mut self, rhs: Vec2) {
        *self = *self + rhs;
    }
}

impl Sub for Vec2 {
    type Output = Vec2;
    fn sub(self, rhs: Vec2) -> Vec2 {
        Vec2::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl SubAssign for Vec2 {
    fn sub_assign(&mut self, rhs: Vec2) {
        *self = *self - rhs;
    }
}

impl Mul<f64> for Vec2 {
    type Output = Vec2;
    fn mul(self, rhs: f64) -> Vec2 {
        Vec2::new(self.x * rhs, self.y * rhs)
    }
}

impl Neg for Vec2 {
    type Output = Vec2;
    fn neg(self) -> Vec2 {
        Vec2::new(-self.x, -self.y)
    }
}

/// The output a touchscreen is mapped to: its size and density.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct OutputInfo {
    /// Width and height in logical pixels (after the output's transform).
    pub size: Vec2,
    /// Logical pixels per dp (the toolkit's dp factor; 1.0 when unknown).
    pub px_per_dp: f64,
}

impl OutputInfo {
    /// An output of `size` logical pixels with `px_per_dp`.
    pub const fn new(size: Vec2, px_per_dp: f64) -> OutputInfo {
        OutputInfo { size, px_per_dp }
    }

    /// `dp` in logical pixels.
    pub fn px(&self, dp: f64) -> f64 {
        dp * self.px_per_dp
    }

    /// `px` logical pixels in dp (0 for a density of 0).
    pub fn dp(&self, px: f64) -> f64 {
        if self.px_per_dp > 0.0 {
            px / self.px_per_dp
        } else {
            0.0
        }
    }
}

impl Default for OutputInfo {
    /// A 0×0 output at 1 logical pixel per dp.
    fn default() -> Self {
        OutputInfo::new(Vec2::ZERO, 1.0)
    }
}

/// An edge of an output.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Edge {
    /// The top edge (y = 0).
    Top,
    /// The bottom edge (y = height): the navigation gesture's.
    Bottom,
    /// The left edge (x = 0).
    Left,
    /// The right edge (x = width).
    Right,
}

impl Edge {
    /// Every edge, in the order of precedence when a point lies in two
    /// zones at the same distance.
    pub const ALL: [Edge; 4] = [Edge::Bottom, Edge::Top, Edge::Left, Edge::Right];

    /// The unit vector pointing from the edge into the output.
    pub fn inward(self) -> Vec2 {
        match self {
            Edge::Top => Vec2::new(0.0, 1.0),
            Edge::Bottom => Vec2::new(0.0, -1.0),
            Edge::Left => Vec2::new(1.0, 0.0),
            Edge::Right => Vec2::new(-1.0, 0.0),
        }
    }

    /// The distance of `position` from this edge of an output of `size`
    /// (negative outside).
    pub fn distance(self, position: Vec2, size: Vec2) -> f64 {
        match self {
            Edge::Top => position.y,
            Edge::Bottom => size.y - position.y,
            Edge::Left => position.x,
            Edge::Right => size.x - position.x,
        }
    }
}

/// The direction of a swipe: its dominant axis and sign.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Direction {
    /// Towards negative x.
    Left,
    /// Towards positive x.
    Right,
    /// Towards negative y.
    Up,
    /// Towards positive y.
    Down,
}

impl Direction {
    /// The direction of `offset`: horizontal when |x| > |y| (ties are
    /// vertical), as Hyprland 0.57.2's trackpad gestures decide it.
    pub fn of(offset: Vec2) -> Direction {
        if offset.x.abs() > offset.y.abs() {
            if offset.x < 0.0 {
                Direction::Left
            } else {
                Direction::Right
            }
        } else if offset.y < 0.0 {
            Direction::Up
        } else {
            Direction::Down
        }
    }

    /// Left or right.
    pub fn is_horizontal(self) -> bool {
        matches!(self, Direction::Left | Direction::Right)
    }
}

/// Which way a pinch goes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PinchDirection {
    /// The fingers move together (scale below 1). Hyprland 0.57.2 calls
    /// this `pinchout`.
    In,
    /// The fingers move apart (scale above 1). Hyprland 0.57.2 calls this
    /// `pinchin`.
    Out,
}

impl PinchDirection {
    /// `In` below a scale of 1, else `Out`.
    pub fn of(scale: f64) -> PinchDirection {
        if scale < 1.0 {
            PinchDirection::In
        } else {
            PinchDirection::Out
        }
    }
}

/// The kind of device a gesture comes from.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Source {
    /// A touchpad (libinput's gesture events).
    Touchpad,
    /// A touchscreen (touch points per slot).
    Touchscreen,
}

/// A recognised gesture's identity, unique in the process (never 0).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct GestureId(u64);

impl GestureId {
    /// A fresh id (a process-wide counter, so recognisers of several devices
    /// never collide).
    pub fn next() -> GestureId {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        GestureId(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    /// The number.
    pub fn get(self) -> u64 {
        self.0
    }
}

/// Where in its life a gesture is.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Phase {
    /// Recognised: the first event of the gesture, the one a [`Router`](crate::Router)
    /// offers.
    Begin,
    /// It moved, scaled, rotated or (navigation) paused.
    Update,
    /// It ended: the last event. `cancelled` when the fingers were taken
    /// away (a touch cancel, libinput's cancelled end, a finger added to a
    /// multi-finger gesture): a cancelled gesture decides nothing.
    End {
        /// Cancelled instead of completed.
        cancelled: bool,
    },
}

impl Phase {
    /// `End`, cancelled or not.
    pub fn is_end(self) -> bool {
        matches!(self, Phase::End { .. })
    }

    /// `End { cancelled: true }`.
    pub fn is_cancelled(self) -> bool {
        matches!(self, Phase::End { cancelled: true })
    }
}

/// What was recognised; the same in every event of one gesture.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum GestureKind {
    /// A touchpad swipe of three or more fingers (libinput's swipe), its
    /// direction fixed when it passed the threshold.
    TouchpadSwipe {
        /// Fingers.
        fingers: u32,
        /// Direction at recognition.
        direction: Direction,
    },
    /// A touchpad pinch (libinput's pinch), its direction fixed when the
    /// scale passed the threshold.
    TouchpadPinch {
        /// Fingers.
        fingers: u32,
        /// Direction at recognition.
        direction: PinchDirection,
    },
    /// Fingers resting on a touchpad (libinput's hold).
    TouchpadHold {
        /// Fingers.
        fingers: u32,
    },
    /// One finger swiping in from an edge of a touchscreen. From the bottom
    /// edge it is the navigation gesture and its events carry a
    /// [`NavigationState`].
    EdgeSwipe {
        /// The edge.
        edge: Edge,
    },
    /// Several fingers on a touchscreen moving together.
    TouchSwipe {
        /// Fingers.
        fingers: u32,
        /// Direction at recognition.
        direction: Direction,
    },
    /// Several fingers on a touchscreen pinching.
    TouchPinch {
        /// Fingers.
        fingers: u32,
        /// Direction at recognition.
        direction: PinchDirection,
    },
    /// One finger resting on a touchscreen.
    LongPress,
}

impl GestureKind {
    /// The device kind.
    pub fn source(&self) -> Source {
        match self {
            GestureKind::TouchpadSwipe { .. }
            | GestureKind::TouchpadPinch { .. }
            | GestureKind::TouchpadHold { .. } => Source::Touchpad,
            GestureKind::EdgeSwipe { .. }
            | GestureKind::TouchSwipe { .. }
            | GestureKind::TouchPinch { .. }
            | GestureKind::LongPress => Source::Touchscreen,
        }
    }

    /// The number of fingers (1 for edge swipes and long presses).
    pub fn fingers(&self) -> u32 {
        match *self {
            GestureKind::TouchpadSwipe { fingers, .. }
            | GestureKind::TouchpadPinch { fingers, .. }
            | GestureKind::TouchpadHold { fingers }
            | GestureKind::TouchSwipe { fingers, .. }
            | GestureKind::TouchPinch { fingers, .. } => fingers,
            GestureKind::EdgeSwipe { .. } | GestureKind::LongPress => 1,
        }
    }
}

/// One event of a recognised gesture. Which fields carry what, per kind, is
/// in `docs/api/hypertk-gestures.md` section 4; fields a kind does not use
/// keep the values of [`GestureEvent::new`].
#[derive(Clone, PartialEq, Debug)]
pub struct GestureEvent {
    /// The gesture.
    pub id: GestureId,
    /// The time of the input event (or deadline) that produced it.
    pub time: Duration,
    /// Begin, update or end.
    pub phase: Phase,
    /// What it is.
    pub kind: GestureKind,
    /// At `Begin` of a touchscreen gesture: the slots it takes (the owner's
    /// compositor cancels them at the client). Empty otherwise.
    pub slots: Vec<i32>,
    /// Where it began (touchscreen: the finger's down point, or the
    /// fingers' centroid at recognition).
    pub origin: Vec2,
    /// Where it is (touchscreen: the finger, or the centroid).
    pub position: Vec2,
    /// Movement since the gesture's previous event.
    pub delta: Vec2,
    /// Movement since `origin` (touchpad: the sum of libinput's deltas
    /// since its begin).
    pub offset: Vec2,
    /// Velocity of `offset` per second from the velocity tracker (LSQ2, the
    /// last 100 ms; zero at `End` after a rest of more than 40 ms).
    pub velocity: Vec2,
    /// Pinches: the scale since the start (1 otherwise).
    pub scale: f64,
    /// Pinches: the rotation since the start in degrees, clockwise positive
    /// (0 otherwise).
    pub angle: f64,
    /// Bottom edge swipes: the navigation gesture's state after this event.
    pub navigation: Option<NavigationState>,
}

impl GestureEvent {
    /// An event with zero vectors, scale 1, angle 0, no slots and no
    /// navigation state.
    pub fn new(id: GestureId, time: Duration, phase: Phase, kind: GestureKind) -> GestureEvent {
        GestureEvent {
            id,
            time,
            phase,
            kind,
            slots: Vec::new(),
            origin: Vec2::ZERO,
            position: Vec2::ZERO,
            delta: Vec2::ZERO,
            offset: Vec2::ZERO,
            velocity: Vec2::ZERO,
            scale: 1.0,
            angle: 0.0,
            navigation: None,
        }
    }
}
