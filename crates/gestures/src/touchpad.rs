// HyperTK, no upstream counterpart: touchpad gestures over libinput's
// gesture events.
//
// Behaviour from libinput 1.31.3's documentation (doc/user/gestures.rst,
// MIT: the gesture lifetime, swipes of three or more fingers, pinch scale
// absolute and angle relative, hold begin, end and cancel, a finger count
// change ending a gesture cancelled and beginning another) and from
// Hyprland 0.57.2 (BSD-3-Clause, read for behaviour:
// src/managers/input/trackpad/TrackpadGestures.cpp: a swipe is considered
// once its summed delta reaches 5 on an axis, its direction from the
// dominant axis; a pinch once its scale is 0.1 away from 1). See
// LICENSES/MIT-libinput.txt, LICENSES/BSD-3-Clause-Hyprland.txt and NOTICE.
//
// Owner in the build phase: gestures-touchpad (this file and touchpad/).
// The public items below are the contract (docs/api/hypertk-gestures.md
// section 5).

//! The touchpad recogniser: swipes, pinches and holds followed to their end.

use std::time::Duration;

use crate::input::TouchpadEvent;
use crate::types::{Direction, GestureEvent, GestureId, GestureKind, Phase, PinchDirection, Vec2};
use crate::velocity::{Strategy, VelocityTracker};

/// A finger that has not moved for this long before an event has no
/// velocity at that event (Android's `ASSUME_POINTER_STOPPED_TIME`,
/// restated: section 4 of the contract).
const ASSUME_POINTER_STOPPED_TIME: Duration = Duration::from_millis(40);

/// The pointer id the recogniser's velocity tracker files its samples
/// under (one gesture at a time, so one id).
const TRACKER_ID: i32 = 0;

/// The touchpad recogniser's thresholds.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TouchpadConfig {
    /// A swipe is recognised once the sum of its accelerated deltas reaches
    /// this on either axis (libinput units; Hyprland's 5).
    pub swipe_threshold: f64,
    /// A pinch is recognised once its scale is this far from 1 (Hyprland's
    /// 0.1).
    pub pinch_threshold: f64,
    /// Velocities are clamped to this (units/s; `MAXIMUM_FLING_VELOCITY`,
    /// 8000, taken in libinput units).
    pub max_velocity: f64,
}

impl Default for TouchpadConfig {
    /// 5, 0.1, 8000.
    fn default() -> Self {
        TouchpadConfig {
            swipe_threshold: 5.0,
            pinch_threshold: 0.1,
            max_velocity: 8000.0,
        }
    }
}

/// The type of a libinput gesture.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Type {
    Swipe,
    Pinch,
    Hold,
}

/// The libinput gesture under way.
#[derive(Debug)]
struct Current {
    /// Its type.
    ty: Type,
    /// The finger count of its begin.
    fingers: u32,
    /// The configuration in force at its begin.
    config: TouchpadConfig,
    /// Once recognised: the gesture and its kind.
    recognised: Option<(GestureId, GestureKind)>,
    /// The sum of the accelerated deltas since the begin.
    offset: Vec2,
    /// Pinches: libinput's scale (absolute since the begin).
    scale: f64,
    /// Pinches: the sum of the angle deltas since the begin.
    angle: f64,
    /// The time of the last update (the tracker's last sample).
    last_motion: Option<Duration>,
    /// The velocity of `offset`.
    tracker: VelocityTracker,
}

impl Current {
    fn new(ty: Type, fingers: u32, config: TouchpadConfig) -> Current {
        Current {
            ty,
            fingers,
            config,
            recognised: None,
            offset: Vec2::ZERO,
            scale: 1.0,
            angle: 0.0,
            last_motion: None,
            tracker: VelocityTracker::new(Strategy::Lsq2),
        }
    }

    /// Adds an update's delta and a tracker sample at its time.
    fn add_motion(&mut self, time: Duration, delta: Vec2) {
        self.offset += delta;
        self.tracker
            .add_point(TRACKER_ID, time, self.offset.x as f32, self.offset.y as f32);
        self.last_motion = Some(time);
    }

    /// The velocity at `time`: the tracker's, or zero when the last update
    /// is more than `ASSUME_POINTER_STOPPED_TIME` before `time`.
    fn velocity(&self, time: Duration) -> Vec2 {
        match self.last_motion {
            Some(last) if time.saturating_sub(last) <= ASSUME_POINTER_STOPPED_TIME => {
                let (x, y) = self
                    .tracker
                    .velocity(TRACKER_ID, self.config.max_velocity as f32);
                Vec2::new(f64::from(x), f64::from(y))
            }
            _ => Vec2::ZERO,
        }
    }

    /// An event of the recognised gesture at `time` with the gesture's
    /// current offset, velocity, scale and angle.
    fn event(
        &self,
        id: GestureId,
        kind: GestureKind,
        time: Duration,
        phase: Phase,
    ) -> GestureEvent {
        let mut event = GestureEvent::new(id, time, phase, kind);
        event.offset = self.offset;
        event.velocity = self.velocity(time);
        if self.ty == Type::Pinch {
            event.scale = self.scale;
            event.angle = self.angle;
        }
        event
    }

    /// Recognises a pending gesture whose offset or scale passed the
    /// threshold; emits its `Begin` (delta = offset).
    fn try_recognise(&mut self, time: Duration, out: &mut Vec<GestureEvent>) -> bool {
        let kind = match self.ty {
            Type::Swipe => {
                let threshold = self.config.swipe_threshold;
                if self.offset.x.abs() < threshold && self.offset.y.abs() < threshold {
                    return false;
                }
                GestureKind::TouchpadSwipe {
                    fingers: self.fingers,
                    direction: Direction::of(self.offset),
                }
            }
            Type::Pinch => {
                if (self.scale - 1.0).abs() < self.config.pinch_threshold {
                    return false;
                }
                GestureKind::TouchpadPinch {
                    fingers: self.fingers,
                    direction: PinchDirection::of(self.scale),
                }
            }
            Type::Hold => GestureKind::TouchpadHold {
                fingers: self.fingers,
            },
        };
        let id = GestureId::next();
        self.recognised = Some((id, kind));
        let mut event = self.event(id, kind, time, Phase::Begin);
        event.delta = self.offset;
        out.push(event);
        true
    }

    /// Ends the gesture: `End { cancelled }` if it was recognised.
    fn end(&self, time: Duration, cancelled: bool, out: &mut Vec<GestureEvent>) {
        if let Some((id, kind)) = self.recognised {
            out.push(self.event(id, kind, time, Phase::End { cancelled }));
        }
    }
}

/// The touchpad recogniser of one touchpad: a pure state machine over
/// [`TouchpadEvent`]s. At most one gesture is under way.
#[derive(Debug)]
pub struct TouchpadRecognizer {
    config: TouchpadConfig,
    current: Option<Current>,
}

impl TouchpadRecognizer {
    /// A recogniser.
    pub fn new(config: TouchpadConfig) -> TouchpadRecognizer {
        TouchpadRecognizer {
            config,
            current: None,
        }
    }

    /// The configuration.
    pub fn config(&self) -> &TouchpadConfig {
        &self.config
    }

    /// Replaces the configuration; it applies from the next libinput begin.
    pub fn set_config(&mut self, config: TouchpadConfig) {
        self.config = config;
    }

    /// Feeds an event.
    pub fn handle(&mut self, event: &TouchpadEvent, out: &mut Vec<GestureEvent>) {
        match *event {
            TouchpadEvent::SwipeBegin { time, fingers } => {
                self.begin(Type::Swipe, time, fingers, out)
            }
            TouchpadEvent::PinchBegin { time, fingers } => {
                self.begin(Type::Pinch, time, fingers, out)
            }
            TouchpadEvent::HoldBegin { time, fingers } => {
                self.begin(Type::Hold, time, fingers, out)
            }
            TouchpadEvent::SwipeUpdate { time, delta, .. } => {
                if let Some(current) = self.current_of(Type::Swipe) {
                    current.add_motion(time, delta);
                    current.update(time, delta, out);
                }
            }
            TouchpadEvent::PinchUpdate {
                time,
                delta,
                scale,
                angle_delta,
                ..
            } => {
                if let Some(current) = self.current_of(Type::Pinch) {
                    current.scale = scale;
                    current.angle += angle_delta;
                    current.add_motion(time, delta);
                    current.update(time, delta, out);
                }
            }
            TouchpadEvent::SwipeEnd {
                time, cancelled, ..
            } => self.finish(Type::Swipe, time, cancelled, out),
            TouchpadEvent::PinchEnd {
                time, cancelled, ..
            } => self.finish(Type::Pinch, time, cancelled, out),
            TouchpadEvent::HoldEnd {
                time, cancelled, ..
            } => self.finish(Type::Hold, time, cancelled, out),
        }
    }

    /// The libinput gesture under way has been recognised as this gesture
    /// (its `Begin` was emitted and its `End` not yet).
    pub fn active(&self) -> Option<GestureId> {
        self.current
            .as_ref()
            .and_then(|current| current.recognised)
            .map(|(id, _)| id)
    }

    /// A libinput gesture is under way that has not been recognised yet
    /// (below its threshold): its events so far belong to no gesture.
    pub fn pending(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|current| current.recognised.is_none())
    }

    /// Ends a gesture under way, cancelled, at `time`, and forgets the
    /// libinput gesture (device removed).
    pub fn reset(&mut self, time: Duration, out: &mut Vec<GestureEvent>) {
        if let Some(current) = self.current.take() {
            current.end(time, true, out);
        }
    }

    /// A libinput begin: ends the gesture under way cancelled, then starts
    /// a pending one (a hold is recognised at once).
    fn begin(&mut self, ty: Type, time: Duration, fingers: u32, out: &mut Vec<GestureEvent>) {
        self.reset(time, out);
        let mut current = Current::new(ty, fingers, self.config);
        if ty == Type::Hold {
            current.try_recognise(time, out);
        }
        self.current = Some(current);
    }

    /// A libinput end of `ty`: ends the gesture under way if it is of that
    /// type (an end of another type, or without a begin, is ignored).
    fn finish(&mut self, ty: Type, time: Duration, cancelled: bool, out: &mut Vec<GestureEvent>) {
        if self
            .current
            .as_ref()
            .is_some_and(|current| current.ty == ty)
            && let Some(current) = self.current.take()
        {
            current.end(time, cancelled, out);
        }
    }

    /// The gesture under way if it is of type `ty`.
    fn current_of(&mut self, ty: Type) -> Option<&mut Current> {
        self.current.as_mut().filter(|current| current.ty == ty)
    }
}

impl Current {
    /// After an update was added: recognise a pending gesture, or emit an
    /// `Update` of a recognised one.
    fn update(&mut self, time: Duration, delta: Vec2, out: &mut Vec<GestureEvent>) {
        match self.recognised {
            Some((id, kind)) => {
                let mut event = self.event(id, kind, time, Phase::Update);
                event.delta = delta;
                out.push(event);
            }
            None => {
                self.try_recognise(time, out);
            }
        }
    }
}
