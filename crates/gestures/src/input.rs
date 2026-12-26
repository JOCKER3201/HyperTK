//! HyperTK, no upstream counterpart: the recognisers' input types (the
//! architect's file). Each consumer adapts its own events to them: HyperWM's
//! libinput port delivers exactly these fields (`libinput_event_touch_*`
//! with the seat slot and the output-transformed position,
//! `libinput_event_gesture_*`), a Wayland client gets them from `wl_touch`
//! and `zwp_pointer_gestures_v1`.

use std::time::Duration;

use crate::types::Vec2;

/// A touchscreen event of one slot. Times are the events' monotonic clock
/// (libinput's microseconds as a [`Duration`]); positions are in the
/// output's logical pixels ([`OutputInfo`](crate::OutputInfo)).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TouchEvent {
    /// A finger went down.
    Down {
        /// Time.
        time: Duration,
        /// The seat slot (libinput's `seat_slot`, `wl_touch`'s id): stable
        /// while the finger is down.
        slot: i32,
        /// Position.
        position: Vec2,
    },
    /// A finger moved.
    Motion {
        /// Time.
        time: Duration,
        /// Slot.
        slot: i32,
        /// Position.
        position: Vec2,
    },
    /// A finger lifted (libinput's up has no position: the last motion's
    /// counts).
    Up {
        /// Time.
        time: Duration,
        /// Slot.
        slot: i32,
    },
    /// The touch of a slot was cancelled (the kernel, the compositor or the
    /// toolkit took it): it decides nothing.
    Cancel {
        /// Time.
        time: Duration,
        /// Slot.
        slot: i32,
    },
    /// The end of a set of simultaneous changes (libinput's touch frame,
    /// `wl_touch.frame`). Multi-finger state is evaluated here; a source
    /// without frames sends one after every event.
    Frame {
        /// Time.
        time: Duration,
    },
}

impl TouchEvent {
    /// The event's time.
    pub fn time(&self) -> Duration {
        match *self {
            TouchEvent::Down { time, .. }
            | TouchEvent::Motion { time, .. }
            | TouchEvent::Up { time, .. }
            | TouchEvent::Cancel { time, .. }
            | TouchEvent::Frame { time } => time,
        }
    }

    /// The slot (`None` for `Frame`).
    pub fn slot(&self) -> Option<i32> {
        match *self {
            TouchEvent::Down { slot, .. }
            | TouchEvent::Motion { slot, .. }
            | TouchEvent::Up { slot, .. }
            | TouchEvent::Cancel { slot, .. } => Some(slot),
            TouchEvent::Frame { .. } => None,
        }
    }
}

/// A touchpad gesture event as libinput delivers it
/// (`LIBINPUT_EVENT_GESTURE_*`). Deltas are libinput's normalized units
/// (accelerated, and unaccelerated beside them); `scale` is absolute since
/// the begin, `angle_delta` relative to the previous update, in degrees,
/// clockwise positive. libinput never changes a gesture's finger count: it
/// ends the gesture (cancelled) and may begin another.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TouchpadEvent {
    /// Swipe begin.
    SwipeBegin {
        /// Time.
        time: Duration,
        /// Fingers.
        fingers: u32,
    },
    /// Swipe update.
    SwipeUpdate {
        /// Time.
        time: Duration,
        /// Fingers.
        fingers: u32,
        /// Movement of the fingers' centre, accelerated.
        delta: Vec2,
        /// The same, unaccelerated.
        unaccelerated: Vec2,
    },
    /// Swipe end.
    SwipeEnd {
        /// Time.
        time: Duration,
        /// Fingers.
        fingers: u32,
        /// libinput's cancelled flag.
        cancelled: bool,
    },
    /// Pinch begin.
    PinchBegin {
        /// Time.
        time: Duration,
        /// Fingers.
        fingers: u32,
    },
    /// Pinch update.
    PinchUpdate {
        /// Time.
        time: Duration,
        /// Fingers.
        fingers: u32,
        /// Movement of the logical centre, accelerated.
        delta: Vec2,
        /// The same, unaccelerated.
        unaccelerated: Vec2,
        /// Scale since the begin (1 at the begin).
        scale: f64,
        /// Rotation since the previous update, degrees, clockwise positive.
        angle_delta: f64,
    },
    /// Pinch end.
    PinchEnd {
        /// Time.
        time: Duration,
        /// Fingers.
        fingers: u32,
        /// libinput's cancelled flag.
        cancelled: bool,
    },
    /// Hold begin.
    HoldBegin {
        /// Time.
        time: Duration,
        /// Fingers.
        fingers: u32,
    },
    /// Hold end: `cancelled` when the hold turned into another interaction
    /// (pointer motion, scrolling, a swipe or pinch, another finger count).
    HoldEnd {
        /// Time.
        time: Duration,
        /// Fingers.
        fingers: u32,
        /// libinput's cancelled flag.
        cancelled: bool,
    },
}

impl TouchpadEvent {
    /// The event's time.
    pub fn time(&self) -> Duration {
        match *self {
            TouchpadEvent::SwipeBegin { time, .. }
            | TouchpadEvent::SwipeUpdate { time, .. }
            | TouchpadEvent::SwipeEnd { time, .. }
            | TouchpadEvent::PinchBegin { time, .. }
            | TouchpadEvent::PinchUpdate { time, .. }
            | TouchpadEvent::PinchEnd { time, .. }
            | TouchpadEvent::HoldBegin { time, .. }
            | TouchpadEvent::HoldEnd { time, .. } => time,
        }
    }

    /// The finger count.
    pub fn fingers(&self) -> u32 {
        match *self {
            TouchpadEvent::SwipeBegin { fingers, .. }
            | TouchpadEvent::SwipeUpdate { fingers, .. }
            | TouchpadEvent::SwipeEnd { fingers, .. }
            | TouchpadEvent::PinchBegin { fingers, .. }
            | TouchpadEvent::PinchUpdate { fingers, .. }
            | TouchpadEvent::PinchEnd { fingers, .. }
            | TouchpadEvent::HoldBegin { fingers, .. }
            | TouchpadEvent::HoldEnd { fingers, .. } => fingers,
        }
    }
}
