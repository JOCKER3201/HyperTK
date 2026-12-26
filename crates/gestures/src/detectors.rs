// Partly translated from AOSP android17-qpr2-release (Apache-2.0):
//   frameworks/base/core/java/android/view/GestureDetector.java
//   frameworks/base/core/java/android/view/ScaleGestureDetector.java
// See LICENSE (Apache-2.0) and NOTICE.
//
// PORT: the detectors are pure state machines over `MotionEvent`s with
//   explicit time: Android's `Handler` messages (TAP, LONG_PRESS) become
//   deadlines (`next_deadline`) that the owner turns into a timer and
//   reports through `on_time`; listener callbacks become `Gesture`s.
// PORT: `TapDetector` follows `GestureDetector.onTouchEvent` (tap region,
//   bigger tap region, `isConsideredDoubleTap`, long press from the down
//   time, deferred single-tap confirmation) with Qt's `TapHandler` button
//   and device filtering. A second down that is not a double tap confirms
//   the pending single tap at once (Android drops it with the TAP message).
// PORT: SHOW_PRESS, context clicks, deep press, ambiguous gestures and
//   generated gestures are left out.
// PORT: `DragDetector` is `GestureDetector`'s scroll and fling part with a
//   threshold per device, an axis and active-pointer switching as
//   ScrollView does; `PinchDetector` uses `ScaleGestureDetector`'s span slop
//   (2 × touch slop) on the span between the first two pointers, plus their
//   rotation. Hover and wheel detection are HyperTK's.
// PORT: moved here from hypertk-input in fleet 3 (hypertk-input re-exports
//   this module); the detectors read events through the `MotionInput`
//   trait, which `hypertk_input::MotionEvent` implements. Needs the
//   `toolkit` feature.

//! Gesture detectors as pure state machines: fed with motion events and the
//! current time, they emit [`Gesture`]s and say when they need to be woken
//! ([`Detector::next_deadline`]) for timeouts; the owner runs a
//! `hypertk_core::Timer` for that. Times are on the events' clock.

use std::time::Duration;

use hypertk_core::geom::Point;

use crate::config::ViewConfiguration;
use crate::motion::{Button, DeviceClass, DeviceSet, MotionAction, MotionInput};
use crate::velocity::{Strategy, VelocityTracker};

/// What detectors recognise.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Gesture {
    /// A pointer went down on the detector's node (always first).
    Pressed {
        /// Position.
        position: Point,
        /// Device.
        device: DeviceClass,
        /// Button (Primary for touch and stylus).
        button: Button,
    },
    /// A tap (released within the slop, before the long-press timeout).
    Tap {
        /// Position.
        position: Point,
        /// Device.
        device: DeviceClass,
        /// Button.
        button: Button,
        /// 1 for a single tap, 2 for the second tap of a double tap.
        count: u32,
    },
    /// The press was held past the long-press timeout without moving.
    LongPress {
        /// Position.
        position: Point,
        /// Device.
        device: DeviceClass,
    },
    /// The press ended without a tap (moved away, cancelled, long-pressed).
    Released {
        /// Position.
        position: Point,
        /// Whether it was cancelled.
        cancelled: bool,
    },
    /// A drag passed its threshold.
    DragStarted {
        /// Where the press began.
        start: Point,
        /// Position now.
        position: Point,
    },
    /// The drag moved.
    DragMoved {
        /// Position now.
        position: Point,
        /// Movement since the last event (constrained to the axis).
        delta: Point,
        /// Movement since the start (constrained to the axis).
        total: Point,
    },
    /// The drag ended.
    DragEnded {
        /// Position.
        position: Point,
        /// Release velocity in logical pixels per second (zero when below
        /// the minimum fling velocity).
        velocity: Point,
        /// Whether it was cancelled.
        cancelled: bool,
    },
    /// A two-pointer pinch started.
    PinchStarted {
        /// Focus point.
        center: Point,
    },
    /// The pinch changed.
    PinchMoved {
        /// Focus point.
        center: Point,
        /// Scale since the start.
        scale: f32,
        /// Rotation since the start, degrees.
        rotation: f32,
    },
    /// The pinch ended.
    PinchEnded {
        /// Whether it was cancelled.
        cancelled: bool,
    },
    /// A hovering pointer entered (`hovered` true) or left.
    Hover {
        /// Position.
        position: Point,
        /// Whether hovered.
        hovered: bool,
        /// Device.
        device: DeviceClass,
    },
    /// Wheel or touchpad scrolling, kept apart: notches for wheels, pixels
    /// for touchpads.
    Wheel {
        /// Pixel delta (touchpads, continuous).
        pixels: Point,
        /// Wheel notches × 120 (wheels).
        value120: (i32, i32),
        /// Device.
        device: DeviceClass,
    },
}

/// A gesture detector.
pub trait Detector {
    /// Feeds an event; recognised gestures are pushed to `out`. Returns
    /// `true` when the detector wants the gesture (dispatch: handle or
    /// intercept).
    fn on_motion(&mut self, event: &dyn MotionInput, out: &mut Vec<Gesture>) -> bool;

    /// Time passed: emits gestures whose deadline is reached (long press,
    /// single tap confirmation).
    fn on_time(&mut self, now: Duration, out: &mut Vec<Gesture>);

    /// When [`Detector::on_time`] must be called next.
    fn next_deadline(&self) -> Option<Duration>;

    /// Forgets the current gesture.
    fn reset(&mut self);
}

/// The button a press of `event` is made with: the action button for mice
/// and touchpads, `Primary` for touch and styluses.
fn press_button(event: &dyn MotionInput) -> Button {
    if DeviceSet::POINTER.contains(event.device()) {
        event.action_button().unwrap_or(Button::Primary)
    } else {
        Button::Primary
    }
}

fn distance_squared(a: Point, b: Point) -> f32 {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    dx * dx + dy * dy
}

/// The press a [`TapDetector`] follows.
#[derive(Clone, Copy, Debug)]
struct Press {
    position: Point,
    last: Point,
    device: DeviceClass,
    button: Button,
}

/// The first tap of a possible double tap.
#[derive(Clone, Copy, Debug)]
struct PreviousTap {
    down: Point,
    up_time: Duration,
    /// `mAlwaysInBiggerTapRegion` of that tap.
    in_bigger_tap_region: bool,
}

/// The state of a [`TapDetector`] (`GestureDetector`'s fields).
#[derive(Clone, Debug, Default)]
struct TapState {
    press: Option<Press>,
    /// `mStillDown`.
    still_down: bool,
    /// `mInLongPress`.
    in_long_press: bool,
    /// `mAlwaysInTapRegion`.
    always_in_tap_region: bool,
    /// `mAlwaysInBiggerTapRegion`.
    always_in_bigger_tap_region: bool,
    /// `mIsDoubleTapping`.
    is_double_tapping: bool,
    /// `mDeferConfirmSingleTap`.
    defer_confirm_single_tap: bool,
    /// `Released` was already emitted for this press.
    released: bool,
    /// The LONG_PRESS message.
    long_press_deadline: Option<Duration>,
    /// The TAP message.
    tap_deadline: Option<Duration>,
    /// A single tap waiting for the TAP message (double taps on).
    pending_single_tap: Option<Press>,
    previous_tap: Option<PreviousTap>,
}

/// Tap, double tap and long press (Android's `GestureDetector`, plus Qt's
/// `TapHandler` button and device filtering).
#[derive(Clone, Debug)]
pub struct TapDetector {
    /// Distances and timeouts.
    pub config: ViewConfiguration,
    /// Devices it reacts to.
    pub devices: DeviceSet,
    /// Mouse buttons it reacts to (Primary by default).
    pub buttons: Vec<Button>,
    /// Report double taps (a single tap is then reported only after the
    /// double-tap timeout).
    pub double_tap: bool,
    /// Report long presses.
    pub long_press: bool,
    state: TapState,
}

impl TapDetector {
    /// Primary button, every device, no double tap, long press on.
    pub fn new(config: ViewConfiguration) -> TapDetector {
        TapDetector {
            config,
            devices: DeviceSet::ALL,
            buttons: vec![Button::Primary],
            double_tap: false,
            long_press: true,
            state: TapState::default(),
        }
    }

    /// `isConsideredDoubleTap`.
    fn is_considered_double_tap(
        &self,
        previous: &PreviousTap,
        second_down: &dyn MotionInput,
    ) -> bool {
        if !previous.in_bigger_tap_region {
            return false;
        }
        let delta_time = second_down.time().saturating_sub(previous.up_time);
        if delta_time > self.config.double_tap_timeout
            || delta_time < self.config.double_tap_min_time
        {
            return false;
        }
        let slop = self.config.double_tap_slop;
        distance_squared(previous.down, second_down.position()) < slop * slop
    }

    /// `cancelTaps`, reporting the press as released.
    fn cancel_taps(&mut self, position: Point, out: &mut Vec<Gesture>) {
        let s = &mut self.state;
        if s.press.is_some() && !s.released && !s.in_long_press {
            out.push(Gesture::Released {
                position,
                cancelled: false,
            });
            s.released = true;
        }
        s.tap_deadline = None;
        s.long_press_deadline = None;
        s.always_in_tap_region = false;
        s.is_double_tapping = false;
        s.defer_confirm_single_tap = false;
        s.pending_single_tap = None;
    }

    fn emit_tap(press: &Press, count: u32, out: &mut Vec<Gesture>) {
        out.push(Gesture::Tap {
            position: press.last,
            device: press.device,
            button: press.button,
            count,
        });
    }
}

impl Detector for TapDetector {
    fn on_motion(&mut self, event: &dyn MotionInput, out: &mut Vec<Gesture>) -> bool {
        // Deadlines that passed before this event fire first.
        self.on_time(event.time(), out);
        if !self.devices.contains(event.device()) {
            return false;
        }
        match event.action() {
            MotionAction::Down => {
                let button = press_button(event);
                if !self.buttons.contains(&button) {
                    return false;
                }
                let position = event.position();
                if self.double_tap {
                    let had_tap_message = self.state.tap_deadline.take().is_some();
                    let previous = self.state.previous_tap;
                    if had_tap_message
                        && previous.is_some_and(|p| self.is_considered_double_tap(&p, event))
                    {
                        self.state.is_double_tapping = true;
                        self.state.pending_single_tap = None;
                    } else {
                        if let Some(pending) = self.state.pending_single_tap.take() {
                            Self::emit_tap(&pending, 1, out);
                        }
                        self.state.is_double_tapping = false;
                        self.state.tap_deadline =
                            Some(event.time() + self.config.double_tap_timeout);
                    }
                }
                let s = &mut self.state;
                s.press = Some(Press {
                    position,
                    last: position,
                    device: event.device(),
                    button,
                });
                s.always_in_tap_region = true;
                s.always_in_bigger_tap_region = true;
                s.still_down = true;
                s.in_long_press = false;
                s.defer_confirm_single_tap = false;
                s.released = false;
                s.long_press_deadline = self
                    .long_press
                    .then(|| event.down_time().max(event.time()) + self.config.long_press_timeout);
                out.push(Gesture::Pressed {
                    position,
                    device: event.device(),
                    button,
                });
                true
            }
            MotionAction::Move => {
                let Some(press) = self.state.press.as_mut() else {
                    return false;
                };
                let position = event.position();
                press.last = position;
                let down = press.position;
                if self.state.in_long_press {
                    return true;
                }
                if self.state.always_in_tap_region {
                    let distance = distance_squared(position, down);
                    let slop = self.config.slop_for(press.device);
                    if distance > slop * slop {
                        let s = &mut self.state;
                        s.always_in_tap_region = false;
                        s.tap_deadline = None;
                        s.long_press_deadline = None;
                        if !s.released {
                            out.push(Gesture::Released {
                                position,
                                cancelled: false,
                            });
                            s.released = true;
                        }
                    }
                    let double_tap_slop = self.config.double_tap_touch_slop;
                    if distance > double_tap_slop * double_tap_slop {
                        self.state.always_in_bigger_tap_region = false;
                    }
                }
                self.state.always_in_tap_region
            }
            MotionAction::PointerDown => {
                if self.state.press.is_none() {
                    return false;
                }
                self.cancel_taps(event.position(), out);
                false
            }
            MotionAction::Up => {
                let Some(mut press) = self.state.press.take() else {
                    return false;
                };
                press.last = event.position();
                let s = &mut self.state;
                s.still_down = false;
                if s.is_double_tapping {
                    if s.always_in_tap_region {
                        Self::emit_tap(&press, 2, out);
                    }
                } else if s.in_long_press {
                    s.tap_deadline = None;
                    s.in_long_press = false;
                    out.push(Gesture::Released {
                        position: press.last,
                        cancelled: false,
                    });
                } else if s.always_in_tap_region {
                    if !self.double_tap || s.defer_confirm_single_tap {
                        Self::emit_tap(&press, 1, out);
                    } else {
                        s.pending_single_tap = Some(press);
                    }
                }
                let s = &mut self.state;
                s.previous_tap = Some(PreviousTap {
                    down: press.position,
                    up_time: event.time(),
                    in_bigger_tap_region: s.always_in_bigger_tap_region,
                });
                s.is_double_tapping = false;
                s.defer_confirm_single_tap = false;
                s.long_press_deadline = None;
                s.released = false;
                true
            }
            MotionAction::Cancel => {
                if let Some(press) = self.state.press
                    && !self.state.released
                {
                    out.push(Gesture::Released {
                        position: press.last,
                        cancelled: true,
                    });
                }
                self.reset();
                false
            }
            _ => false,
        }
    }

    fn on_time(&mut self, now: Duration, out: &mut Vec<Gesture>) {
        loop {
            let s = &mut self.state;
            let long_press = s.long_press_deadline.filter(|&d| d <= now);
            let tap = s.tap_deadline.filter(|&d| d <= now);
            match (long_press, tap) {
                (Some(l), Some(t)) if t < l => self.fire_tap_message(out),
                (Some(_), _) => {
                    // dispatchLongPress.
                    s.long_press_deadline = None;
                    s.tap_deadline = None;
                    s.defer_confirm_single_tap = false;
                    s.in_long_press = true;
                    if let Some(press) = s.press {
                        out.push(Gesture::LongPress {
                            position: press.last,
                            device: press.device,
                        });
                    }
                }
                (None, Some(_)) => self.fire_tap_message(out),
                (None, None) => break,
            }
        }
    }

    fn next_deadline(&self) -> Option<Duration> {
        match (self.state.long_press_deadline, self.state.tap_deadline) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn reset(&mut self) {
        self.state = TapState::default();
    }
}

impl TapDetector {
    /// The TAP message: confirms a single tap, or defers the confirmation
    /// while the pointer is still down.
    fn fire_tap_message(&mut self, out: &mut Vec<Gesture>) {
        let s = &mut self.state;
        s.tap_deadline = None;
        if !s.still_down {
            if let Some(pending) = s.pending_single_tap.take() {
                Self::emit_tap(&pending, 1, out);
            }
        } else {
            s.defer_confirm_single_tap = true;
        }
    }
}

/// The axis a drag may move along.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum DragAxis {
    /// Both.
    #[default]
    Both,
    /// Horizontal only.
    X,
    /// Vertical only.
    Y,
}

impl DragAxis {
    fn constrain(self, p: Point) -> Point {
        match self {
            DragAxis::Both => p,
            DragAxis::X => Point::new(p.x, 0.0),
            DragAxis::Y => Point::new(0.0, p.y),
        }
    }
}

/// The drag a [`DragDetector`] follows.
#[derive(Clone, Copy, Debug)]
struct Drag {
    /// The active pointer.
    id: i32,
    start: Point,
    last: Point,
    device: DeviceClass,
    dragging: bool,
}

/// Drags with a threshold, an axis and velocity at release (fling).
#[derive(Clone, Debug)]
pub struct DragDetector {
    /// Slops and fling velocities.
    pub config: ViewConfiguration,
    /// Devices it reacts to.
    pub devices: DeviceSet,
    /// Axis.
    pub axis: DragAxis,
    /// Threshold override in logical pixels (`None`: touch slop for touch
    /// and stylus, pointer slop for mouse and touchpad).
    pub threshold: Option<f32>,
    drag: Option<Drag>,
    tracker: VelocityTracker,
}

impl DragDetector {
    /// Both axes, every device, default thresholds.
    pub fn new(config: ViewConfiguration) -> DragDetector {
        DragDetector {
            config,
            devices: DeviceSet::ALL,
            axis: DragAxis::Both,
            threshold: None,
            drag: None,
            tracker: VelocityTracker::new(Strategy::Lsq2),
        }
    }

    /// Whether a drag passed its threshold and has not ended. An ancestor
    /// that uses the detector to intercept intercepts once this is true.
    pub fn is_dragging(&self) -> bool {
        self.drag.is_some_and(|d| d.dragging)
    }
}

impl Detector for DragDetector {
    /// `Down` returns true (the detector takes the gesture when its node is
    /// the target); later events return true once the drag started.
    fn on_motion(&mut self, event: &dyn MotionInput, out: &mut Vec<Gesture>) -> bool {
        match event.action() {
            MotionAction::Down => {
                self.drag = None;
                if !self.devices.contains(event.device()) || press_button(event) != Button::Primary
                {
                    return false;
                }
                let Some(pointer) = event.pointers().first() else {
                    return false;
                };
                self.tracker.clear();
                self.tracker.add_movement(event);
                self.drag = Some(Drag {
                    id: pointer.id,
                    start: pointer.position,
                    last: pointer.position,
                    device: event.device(),
                    dragging: false,
                });
                true
            }
            MotionAction::Move => {
                let Some(mut drag) = self.drag else {
                    return false;
                };
                self.tracker.add_movement(event);
                let Some(index) = event.find_pointer(drag.id) else {
                    return drag.dragging;
                };
                let position = event.pointers()[index].position;
                let raw = position - drag.start;
                if !drag.dragging {
                    let distance = match self.axis {
                        DragAxis::Both => raw.length(),
                        DragAxis::X => raw.x.abs(),
                        DragAxis::Y => raw.y.abs(),
                    };
                    let threshold = self
                        .threshold
                        .unwrap_or_else(|| self.config.slop_for(drag.device));
                    if distance > threshold {
                        drag.dragging = true;
                        let total = self.axis.constrain(raw);
                        out.push(Gesture::DragStarted {
                            start: drag.start,
                            position,
                        });
                        out.push(Gesture::DragMoved {
                            position,
                            delta: total,
                            total,
                        });
                        drag.last = position;
                    }
                } else {
                    let delta = self.axis.constrain(position - drag.last);
                    if delta != Point::ZERO {
                        out.push(Gesture::DragMoved {
                            position,
                            delta,
                            total: self.axis.constrain(raw),
                        });
                    }
                    drag.last = position;
                }
                self.drag = Some(drag);
                drag.dragging
            }
            MotionAction::PointerDown => {
                self.tracker.add_movement(event);
                self.is_dragging()
            }
            MotionAction::PointerUp => {
                self.tracker.add_movement(event);
                let Some(mut drag) = self.drag else {
                    return false;
                };
                let lifted = event.pointers().get(event.action_index()).map(|p| p.id);
                if lifted == Some(drag.id)
                    && let Some(next) = event.pointers().iter().find(|p| p.id != drag.id)
                {
                    // Continue with another pointer without a jump.
                    drag.start = drag.start + (next.position - drag.last);
                    drag.last = next.position;
                    drag.id = next.id;
                }
                self.drag = Some(drag);
                drag.dragging
            }
            MotionAction::Up => {
                self.tracker.add_movement(event);
                let Some(drag) = self.drag.take() else {
                    return false;
                };
                if drag.dragging {
                    let (vx, vy) = self
                        .tracker
                        .velocity(drag.id, self.config.maximum_fling_velocity);
                    let mut velocity = self.axis.constrain(Point::new(vx, vy));
                    let min = self.config.minimum_fling_velocity;
                    if velocity.x.abs() <= min && velocity.y.abs() <= min {
                        velocity = Point::ZERO;
                    }
                    let position = event
                        .find_pointer(drag.id)
                        .map_or(drag.last, |i| event.pointers()[i].position);
                    out.push(Gesture::DragEnded {
                        position,
                        velocity,
                        cancelled: false,
                    });
                }
                self.tracker.clear();
                drag.dragging
            }
            MotionAction::Cancel => {
                if let Some(drag) = self.drag.take()
                    && drag.dragging
                {
                    out.push(Gesture::DragEnded {
                        position: drag.last,
                        velocity: Point::ZERO,
                        cancelled: true,
                    });
                }
                self.tracker.clear();
                false
            }
            _ => false,
        }
    }

    fn on_time(&mut self, _now: Duration, _out: &mut Vec<Gesture>) {}

    fn next_deadline(&self) -> Option<Duration> {
        None
    }

    fn reset(&mut self) {
        self.drag = None;
        self.tracker.clear();
    }
}

/// The pinch a [`PinchDetector`] follows.
#[derive(Clone, Copy, Debug)]
struct Pinch {
    ids: (i32, i32),
    /// The span when the second pointer went down (for the slop).
    initial_span: f32,
    /// The span and angle when the pinch started.
    start_span: f32,
    previous_angle: f32,
    rotation: f32,
    in_progress: bool,
}

/// Two-pointer pinch with rotation (Android's `ScaleGestureDetector` for
/// the scale).
#[derive(Clone, Debug)]
pub struct PinchDetector {
    /// Slops.
    pub config: ViewConfiguration,
    /// Devices (touch by default).
    pub devices: DeviceSet,
    pinch: Option<Pinch>,
}

impl PinchDetector {
    /// Touch devices.
    pub fn new(config: ViewConfiguration) -> PinchDetector {
        PinchDetector {
            config,
            devices: DeviceSet::TOUCH,
            pinch: None,
        }
    }

    /// Span, angle (degrees) and centre of the two pointers.
    fn geometry(event: &dyn MotionInput, ids: (i32, i32)) -> Option<(f32, f32, Point)> {
        let a = event.pointers()[event.find_pointer(ids.0)?].position;
        let b = event.pointers()[event.find_pointer(ids.1)?].position;
        let d = b - a;
        let center = Point::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0);
        Some((d.length(), d.y.atan2(d.x).to_degrees(), center))
    }

    /// Starts following the first two pointers of `event` that are not
    /// `except`.
    fn begin(&mut self, event: &dyn MotionInput, except: Option<i32>) {
        let mut ids = event
            .pointers()
            .iter()
            .map(|p| p.id)
            .filter(|&id| Some(id) != except);
        self.pinch = match (ids.next(), ids.next()) {
            (Some(a), Some(b)) => Self::geometry(event, (a, b)).map(|(span, angle, _)| Pinch {
                ids: (a, b),
                initial_span: span,
                start_span: span,
                previous_angle: angle,
                rotation: 0.0,
                in_progress: false,
            }),
            _ => None,
        };
    }

    fn end(&mut self, cancelled: bool, out: &mut Vec<Gesture>) {
        if let Some(pinch) = self.pinch.take()
            && pinch.in_progress
        {
            out.push(Gesture::PinchEnded { cancelled });
        }
    }
}

/// An angle difference folded into (-180, 180].
fn fold_degrees(mut d: f32) -> f32 {
    while d > 180.0 {
        d -= 360.0;
    }
    while d <= -180.0 {
        d += 360.0;
    }
    d
}

impl Detector for PinchDetector {
    fn on_motion(&mut self, event: &dyn MotionInput, out: &mut Vec<Gesture>) -> bool {
        if !self.devices.contains(event.device()) {
            return false;
        }
        match event.action() {
            MotionAction::Down => {
                self.pinch = None;
                false
            }
            MotionAction::PointerDown => {
                if self.pinch.is_none() {
                    self.begin(event, None);
                }
                self.pinch.is_some_and(|p| p.in_progress)
            }
            MotionAction::Move => {
                let Some(mut pinch) = self.pinch else {
                    return false;
                };
                let Some((span, angle, center)) = Self::geometry(event, pinch.ids) else {
                    return pinch.in_progress;
                };
                if !pinch.in_progress {
                    let span_slop = self.config.touch_slop * 2.0;
                    if (span - pinch.initial_span).abs() > span_slop {
                        pinch.in_progress = true;
                        pinch.start_span = span;
                        pinch.previous_angle = angle;
                        pinch.rotation = 0.0;
                        out.push(Gesture::PinchStarted { center });
                    }
                } else {
                    pinch.rotation += fold_degrees(angle - pinch.previous_angle);
                    pinch.previous_angle = angle;
                    let scale = if pinch.start_span > 0.0 {
                        span / pinch.start_span
                    } else {
                        1.0
                    };
                    out.push(Gesture::PinchMoved {
                        center,
                        scale,
                        rotation: pinch.rotation,
                    });
                }
                self.pinch = Some(pinch);
                pinch.in_progress
            }
            MotionAction::PointerUp => {
                let Some(pinch) = self.pinch else {
                    return false;
                };
                let lifted = event.pointers().get(event.action_index()).map(|p| p.id);
                if lifted == Some(pinch.ids.0) || lifted == Some(pinch.ids.1) {
                    let was = pinch.in_progress;
                    self.end(false, out);
                    if event.pointers().len() > 2 {
                        self.begin(event, lifted);
                    }
                    return was;
                }
                pinch.in_progress
            }
            MotionAction::Up => {
                let was = self.pinch.is_some_and(|p| p.in_progress);
                self.end(false, out);
                was
            }
            MotionAction::Cancel => {
                self.end(true, out);
                false
            }
            _ => false,
        }
    }

    fn on_time(&mut self, _now: Duration, _out: &mut Vec<Gesture>) {}

    fn next_deadline(&self) -> Option<Duration> {
        None
    }

    fn reset(&mut self) {
        self.pinch = None;
    }
}

/// Hover enter and exit (with the cursor shape chosen by the owner).
#[derive(Clone, Debug)]
pub struct HoverDetector {
    /// Devices (mouse, touchpad and stylus hover by default).
    pub devices: DeviceSet,
}

impl Default for HoverDetector {
    fn default() -> Self {
        HoverDetector {
            devices: DeviceSet::POINTER
                | DeviceSet::of(DeviceClass::Stylus)
                | DeviceSet::of(DeviceClass::Eraser),
        }
    }
}

impl Detector for HoverDetector {
    /// Returns true for hover events of its devices (it takes the hover).
    fn on_motion(&mut self, event: &dyn MotionInput, out: &mut Vec<Gesture>) -> bool {
        if !self.devices.contains(event.device()) {
            return false;
        }
        let hovered = match event.action() {
            MotionAction::HoverEnter => true,
            MotionAction::HoverExit => false,
            MotionAction::HoverMove => return true,
            _ => return false,
        };
        out.push(Gesture::Hover {
            position: event.position(),
            hovered,
            device: event.device(),
        });
        true
    }

    fn on_time(&mut self, _now: Duration, _out: &mut Vec<Gesture>) {}

    fn next_deadline(&self) -> Option<Duration> {
        None
    }

    fn reset(&mut self) {}
}

/// Wheel and touchpad scrolling.
#[derive(Clone, Debug)]
pub struct WheelDetector {
    /// Devices (mouse and touchpad by default).
    pub devices: DeviceSet,
}

impl Default for WheelDetector {
    fn default() -> Self {
        WheelDetector {
            devices: DeviceSet::POINTER,
        }
    }
}

impl Detector for WheelDetector {
    /// Returns true for scroll events of its devices.
    fn on_motion(&mut self, event: &dyn MotionInput, out: &mut Vec<Gesture>) -> bool {
        if event.action() != MotionAction::Scroll || !self.devices.contains(event.device()) {
            return false;
        }
        let Some(scroll) = event.scroll() else {
            return false;
        };
        if scroll.delta != Point::ZERO || scroll.value120 != (0, 0) {
            out.push(Gesture::Wheel {
                pixels: scroll.delta,
                value120: scroll.value120,
                device: event.device(),
            });
        }
        true
    }

    fn on_time(&mut self, _now: Duration, _out: &mut Vec<Gesture>) {}

    fn next_deadline(&self) -> Option<Duration> {
        None
    }

    fn reset(&mut self) {}
}
