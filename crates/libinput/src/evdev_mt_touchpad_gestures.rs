// Ported from libinput 1.31.3 (MIT):
//   src/evdev-mt-touchpad-gestures.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `struct tp_touch *` members and locals (`tp->gesture.touches[]`, `first`, `second`,
// PORT: `thumb`) are touch indices into `tp.touches`; a null touch is `None` and dereferencing it
// PORT: panics where upstream would crash. The device services (gesture, button and scroll
// PORT: notifications, `device->scroll.buildup`) go through the small glue section below, which,
// PORT: like the glue in evdev_mt_touchpad.rs, lets a bare `Tp` without a device (unit tests)
// PORT: swallow the call. The gesture and 3fg-drag config tables are `TpGestureConfig` and
// PORT: `Tp3fgDragConfig`, registered on the device by `tp_init_gesture`.

// Early returns, late initializations and duplicated branches mirror upstream's statements.
#![allow(
    clippy::needless_late_init,
    clippy::needless_return,
    clippy::if_same_then_else,
    clippy::match_same_arms
)]

use std::rc::Rc;

use hyperwm_utils::memory::Wp;

use crate::evdev::EvdevDevice;
use crate::evdev_frame::{EVDEV_BTN_LEFT, evdev_usage_from};
use crate::evdev_mt_touchpad::*;
use crate::evdev_mt_touchpad_tap::{tp_tap_dragging, tp_tap_dragging_or_double_tapping};
use crate::evdev_mt_touchpad_thumb::{tp_thumb_get_touch, tp_thumb_reset, tp_thumb_suppress};
use crate::libinput::{
    LibinputButtonState, LibinputConfig3fgDragState, LibinputConfigScrollMethod,
    LibinputConfigStatus, LibinputEventType, LibinputPointerAxisSource,
};
use crate::libinput_private::{
    Config3fgDrag, ConfigGesture, DeviceCoords, DeviceFloatCoords, LibinputConfigHoldState,
    NormalizedCoords, PhysCoords, device_average, device_delta, device_float_average,
    device_float_delta, device_float_is_zero, normalized_is_zero, normalized_length,
    phys_get_direction,
};
use crate::timer::{TIMER_FLAG_ALLOW_NEGATIVE, libinput_timer_set_flags};
use crate::util_matrix::rad2deg;
use crate::util_time::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GestureCancelled {
    EndGesture = 0,
    CancelGesture = 1,
}

const QUICK_GESTURE_HOLD_TIMEOUT: Usec = Usec(40 * 1000);
const DEFAULT_GESTURE_HOLD_TIMEOUT: Usec = Usec(180 * 1000);
const DEFAULT_GESTURE_SWITCH_TIMEOUT: Usec = Usec(100 * 1000);
const DEFAULT_GESTURE_SWIPE_TIMEOUT: Usec = Usec(150 * 1000);
const DEFAULT_GESTURE_PINCH_TIMEOUT: Usec = Usec(300 * 1000);
const DRAG_3FG_OR_SWIPE_TIMEOUT: Usec = Usec(80 * 1000);

const HOLD_AND_MOTION_THRESHOLD: f64 = 0.5; /* mm */
const PINCH_DISAMBIGUATION_MOVE_THRESHOLD: f64 = 1.5; /* mm */
const DRAG_3FG_OR_SWIPE_MOVE_THRESHOLD: f64 = 5.0; /* mm */

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GestureEvent {
    Reset,
    End,
    Cancel,
    FingerDetected,
    FingerSwitchTimeout,
    TapTimeout,
    HoldTimeout,
    HoldAndMotionStart,
    PointerMotionStart,
    ScrollStart,
    SwipeStart,
    PinchStart,
    ThreeFgDragOrSwipeStart,
    ThreeFgDragOrSwipeTimeout,
    ThreeFgDragReleaseTimeout,
}

// ---------------------------------------------------------------------------------------------
// evdev glue: the device services this file calls, forwarded to libinput.rs and evdev.rs.
// A null device (unit tests on a bare `Tp`) swallows the call.
// ---------------------------------------------------------------------------------------------

/// `gesture_notify_hold_begin(&tp->device->base, ...)`.
fn tp_notify_hold_begin(tp: &Tp, time: Usec, finger_count: u32) {
    let Some(device) = tp.device.try_pin() else {
        return;
    };
    crate::libinput::gesture_notify_hold_begin(&device, time, finger_count as i32);
}

/// `gesture_notify_hold_end(&tp->device->base, ...)`.
fn tp_notify_hold_end(tp: &Tp, time: Usec, finger_count: u32, cancelled: bool) {
    let Some(device) = tp.device.try_pin() else {
        return;
    };
    crate::libinput::gesture_notify_hold_end(&device, time, finger_count as i32, cancelled);
}

/// `gesture_notify_swipe(&tp->device->base, ...)`.
fn tp_notify_swipe(
    tp: &Tp,
    time: Usec,
    type_: LibinputEventType,
    finger_count: u32,
    delta: &NormalizedCoords,
    unaccel: &NormalizedCoords,
) {
    let Some(device) = tp.device.try_pin() else {
        return;
    };
    crate::libinput::gesture_notify_swipe(
        &device,
        time,
        type_,
        finger_count as i32,
        delta,
        unaccel,
    );
}

/// `gesture_notify_swipe_end(&tp->device->base, ...)`.
fn tp_notify_swipe_end(tp: &Tp, time: Usec, finger_count: u32, cancelled: bool) {
    let Some(device) = tp.device.try_pin() else {
        return;
    };
    crate::libinput::gesture_notify_swipe_end(&device, time, finger_count as i32, cancelled);
}

/// `gesture_notify_pinch(&tp->device->base, ...)`.
#[allow(clippy::too_many_arguments)]
fn tp_notify_pinch(
    tp: &Tp,
    time: Usec,
    type_: LibinputEventType,
    finger_count: u32,
    delta: &NormalizedCoords,
    unaccel: &NormalizedCoords,
    scale: f64,
    angle: f64,
) {
    let Some(device) = tp.device.try_pin() else {
        return;
    };
    crate::libinput::gesture_notify_pinch(
        &device,
        time,
        type_,
        finger_count as i32,
        delta,
        unaccel,
        scale,
        angle,
    );
}

/// `gesture_notify_pinch_end(&tp->device->base, ...)`.
fn tp_notify_pinch_end(tp: &Tp, time: Usec, finger_count: u32, scale: f64, cancelled: bool) {
    let Some(device) = tp.device.try_pin() else {
        return;
    };
    crate::libinput::gesture_notify_pinch_end(&device, time, finger_count as i32, scale, cancelled);
}

/// `evdev_post_scroll(tp->device, ...)`.
fn tp_evdev_post_scroll(
    tp: &Tp,
    time: Usec,
    source: LibinputPointerAxisSource,
    delta: &NormalizedCoords,
) {
    let Some(device) = tp.device.try_pin() else {
        return;
    };
    crate::evdev::evdev_post_scroll(&device, time, source, delta);
}

/// `evdev_stop_scroll(tp->device, ...)`.
fn tp_evdev_stop_scroll(tp: &Tp, time: Usec, source: LibinputPointerAxisSource) {
    let Some(device) = tp.device.try_pin() else {
        return;
    };
    crate::evdev::evdev_stop_scroll(&device, time, source);
}

/// `tp->device->scroll.buildup = buildup`.
fn tp_set_scroll_buildup(tp: &Tp, buildup: NormalizedCoords) {
    let Some(device) = tp.device.try_pin() else {
        return;
    };
    device.scroll.borrow_mut().buildup = buildup;
}

/// `libinput_timer_set_flags` on a touchpad timer (null timers skipped, see `tp_timer_set`).
fn tp_timer_set_flags(
    timer: &hyperwm_utils::memory::Sp<crate::timer::LibinputTimer>,
    expire: Usec,
    flags: u32,
) {
    if timer.valid() {
        libinput_timer_set_flags(timer, expire, flags);
    }
}

// ---------------------------------------------------------------------------------------------
// evdev-mt-touchpad-gestures.c
// ---------------------------------------------------------------------------------------------

// DO NOT EDIT THIS FILE!
//
// Look at the state diagram in doc/touchpad-gestures-state-machine.svg
// (generated with https://www.diagrams.net)
//
// Any changes in this file must be represented in the diagram.

fn gesture_state_to_str(state: TpGestureState) -> &'static str {
    use TpGestureState as S;
    match state {
        S::None => "GESTURE_STATE_NONE",
        S::Unknown => "GESTURE_STATE_UNKNOWN",
        S::Hold => "GESTURE_STATE_HOLD",
        S::HoldAndMotion => "GESTURE_STATE_HOLD_AND_MOTION",
        S::PointerMotion => "GESTURE_STATE_POINTER_MOTION",
        S::ScrollStart => "GESTURE_STATE_SCROLL_START",
        S::Scroll => "GESTURE_STATE_SCROLL",
        S::PinchStart => "GESTURE_STATE_PINCH_START",
        S::Pinch => "GESTURE_STATE_PINCH",
        S::SwipeStart => "GESTURE_STATE_SWIPE_START",
        S::Swipe => "GESTURE_STATE_SWIPE",
        S::ThreeFgDragOrSwipeStart => "GESTURE_STATE_3FG_DRAG_OR_SWIPE_START",
        S::ThreeFgDragOrSwipe => "GESTURE_STATE_3FG_DRAG_OR_SWIPE",
        S::ThreeFgDragStart => "GESTURE_STATE_3FG_DRAG_START",
        S::ThreeFgDrag => "GESTURE_STATE_3FG_DRAG",
        S::ThreeFgDragReleased => "GESTURE_STATE_3FG_DRAG_RELEASED",
    }
}

fn gesture_event_to_str(event: GestureEvent) -> &'static str {
    use GestureEvent as E;
    match event {
        E::Reset => "GESTURE_EVENT_RESET",
        E::End => "GESTURE_EVENT_END",
        E::Cancel => "GESTURE_EVENT_CANCEL",
        E::FingerDetected => "GESTURE_EVENT_FINGER_DETECTED",
        E::FingerSwitchTimeout => "GESTURE_EVENT_FINGER_SWITCH_TIMEOUT",
        E::TapTimeout => "GESTURE_EVENT_TAP_TIMEOUT",
        E::HoldTimeout => "GESTURE_EVENT_HOLD_TIMEOUT",
        E::HoldAndMotionStart => "GESTURE_EVENT_HOLD_AND_MOTION_START",
        E::PointerMotionStart => "GESTURE_EVENT_POINTER_MOTION_START",
        E::ScrollStart => "GESTURE_EVENT_SCROLL_START",
        E::SwipeStart => "GESTURE_EVENT_SWIPE_START",
        E::PinchStart => "GESTURE_EVENT_PINCH_START",
        E::ThreeFgDragOrSwipeStart => "GESTURE_EVENT_3FG_DRAG_OR_SWIPE_START",
        E::ThreeFgDragOrSwipeTimeout => "GESTURE_EVENT_3FG_DRAG_OR_SWIPE_TIMEOUT",
        E::ThreeFgDragReleaseTimeout => "GESTURE_EVENT_3FG_DRAG_RELEASE_TIMEOUT",
    }
}

fn tp_get_touches_delta(tp: &Tp, average: bool) -> DeviceFloatCoords {
    let mut nactive = 0;
    let mut delta = DeviceFloatCoords { x: 0.0, y: 0.0 };

    for i in 0..tp.num_slots as usize {
        let t = &tp.touches[i];

        if !tp_touch_active_for_gesture(tp, t) {
            continue;
        }

        nactive += 1;

        if t.dirty {
            let d = tp_get_delta(t);

            delta.x += d.x as f64;
            delta.y += d.y as f64;
        }
    }

    if !average || nactive == 0 {
        return delta;
    }

    delta.x /= nactive as f64;
    delta.y /= nactive as f64;

    delta
}

fn tp_gesture_init_scroll(tp: &mut Tp) {
    let zero = PhysCoords { x: 0.0, y: 0.0 };
    tp.scroll.active.h = false;
    tp.scroll.active.v = false;
    tp.scroll.duration.h = usec_from_uint64_t(0);
    tp.scroll.duration.v = usec_from_uint64_t(0);
    tp.scroll.vector = zero;
    tp.scroll.time_prev = usec_from_uint64_t(0);
}

fn tp_get_combined_touches_delta(tp: &Tp) -> DeviceFloatCoords {
    tp_get_touches_delta(tp, false)
}

fn tp_get_average_touches_delta(tp: &Tp) -> DeviceFloatCoords {
    tp_get_touches_delta(tp, true)
}

fn tp_get_raw_pointer_motion(tp: &Tp) -> DeviceFloatCoords {
    let raw;

    // When a clickpad is clicked, combine motion of all active touches
    if tp.buttons.is_clickpad && tp.buttons.state != 0 {
        raw = tp_get_combined_touches_delta(tp);
    } else {
        raw = tp_get_average_touches_delta(tp);
    }

    raw
}

fn tp_has_pending_pointer_motion(tp: &Tp, _time: Usec) -> bool {
    if tp.queued & TOUCHPAD_EVENT_MOTION == 0 {
        return false;
    }

    // Checking for raw pointer motion is enough in this case.
    // Calling tp_filter_motion is intentionally omitted to avoid calling
    // it twice (here and in tp_gesture_post_pointer_motion) with the same
    // event.
    let raw = tp_get_raw_pointer_motion(tp);
    !device_float_is_zero(raw)
}

fn tp_gesture_post_pointer_motion(tp: &mut Tp, time: Usec) {
    let raw = tp_get_raw_pointer_motion(tp);
    let delta = tp_filter_motion(tp, &raw, time);

    if !normalized_is_zero(delta) || !device_float_is_zero(raw) {
        let unaccel = tp_scale_to_xaxis(tp, raw);
        tp_pointer_notify_motion(tp, time, &delta, &unaccel);
    }
}

/// Returns the first `COUNT` active touches (the rest `None`) and how many were found.
fn tp_gesture_get_active_touches<const COUNT: usize>(tp: &Tp) -> ([Option<usize>; COUNT], usize) {
    let mut n = 0;
    let mut touches = [None; COUNT];

    for (i, t) in tp.touches.iter().enumerate().take(tp.ntouches as usize) {
        if tp_touch_active_for_gesture(tp, t) {
            touches[n] = Some(i);
            n += 1;
            if n == COUNT {
                return (touches, COUNT);
            }
        }
    }

    // This can happen when the user does .e.g:
    // 1) Put down 1st finger in center (so active)
    // 2) Put down 2nd finger in a button area (so inactive)
    // 3) Put down 3th finger somewhere, gets reported as a fake finger,
    //    so gets same coordinates as 1st -> active
    //
    // We could avoid this by looking at all touches, be we really only
    // want to look at real touches.
    (touches, n)
}

fn tp_gesture_same_directions(dir1: u32, dir2: u32) -> bool {
    // In some cases (semi-mt touchpads) we may seen one finger move
    // e.g. N/NE and the other W/NW so we not only check for overlapping
    // directions, but also for neighboring bits being set.
    // The ((dira & 0x80) && (dirb & 0x01)) checks are to check for bit 0
    // and 7 being set as they also represent neighboring directions.
    ((dir1 | (dir1 >> 1)) & dir2) != 0
        || ((dir2 | (dir2 >> 1)) & dir1) != 0
        || ((dir1 & 0x80) != 0 && (dir2 & 0x01) != 0)
        || ((dir2 & 0x80) != 0 && (dir1 & 0x01) != 0)
}

fn tp_gesture_mm_moved(tp: &Tp, t: usize) -> PhysCoords {
    let t = &tp.touches[t];
    let delta = DeviceCoords {
        x: (t.point.x - t.gesture.initial.x).abs(),
        y: (t.point.y - t.gesture.initial.y).abs(),
    };

    tp_unit_delta_to_mm(tp, &delta)
}

fn tp_gesture_get_direction(tp: &Tp, touch: usize) -> u32 {
    let touch = &tp.touches[touch];
    let delta = device_delta(touch.point, touch.gesture.initial);
    let mm = tp_phys_delta(tp, delta);

    phys_get_direction(mm)
}

/// `tp_gesture_get_pinch_info`: returns `(distance, angle, center)`.
fn tp_gesture_get_pinch_info(tp: &Tp) -> (f64, f64, DeviceFloatCoords) {
    let first = &tp.touches[tp.gesture.touches[0].expect("gesture touch 0")];
    let second = &tp.touches[tp.gesture.touches[1].expect("gesture touch 1")];

    let delta = device_delta(first.point, second.point);
    let normalized = tp_normalize_delta(tp, delta);
    let distance = normalized_length(normalized);
    let angle = rad2deg(normalized.y.atan2(normalized.x));

    let center = device_average(first.point, second.point);

    (distance, angle, center)
}

fn tp_gesture_init_pinch(tp: &mut Tp) {
    let (distance, angle, center) = tp_gesture_get_pinch_info(tp);
    tp.gesture.initial_distance = distance;
    tp.gesture.angle = angle;
    tp.gesture.center = center;
    tp.gesture.prev_scale = 1.0;
}

fn tp_gesture_set_scroll_buildup(tp: &mut Tp) {
    let first = &tp.touches[tp.gesture.touches[0].expect("gesture touch 0")];
    let second = &tp.touches[tp.gesture.touches[1].expect("gesture touch 1")];

    let d0 = device_delta(first.point, first.gesture.initial);
    let d1 = device_delta(second.point, second.gesture.initial);

    let average = device_float_average(d0, d1);
    tp_set_scroll_buildup(tp, tp_normalize_delta(tp, average));
}

fn tp_gesture_apply_scroll_constraints(
    tp: &mut Tp,
    raw: &DeviceFloatCoords,
    delta: &mut NormalizedCoords,
    time: Usec,
) {
    let mut tdelta = usec_from_millis(0);
    let vector_decay;

    const ACTIVE_THRESHOLD: Usec = Usec(100 * 1000);
    const INACTIVE_THRESHOLD: Usec = Usec(50 * 1000);
    const EVENT_TIMEOUT: Usec = Usec(100 * 1000);

    // Both axes active == true means free scrolling is enabled
    if tp.scroll.active.h && tp.scroll.active.v {
        return;
    }

    // Determine time delta since last movement event
    if !usec_is_zero(tp.scroll.time_prev) {
        let diff = usec_delta(time, tp.scroll.time_prev);
        if usec_cmp(diff, EVENT_TIMEOUT) <= 0 {
            tdelta = diff;
        }
    }

    tp.scroll.time_prev = time;

    // Delta since last movement event in mm
    let delta_mm = tp_phys_delta(tp, *raw);

    // Old vector data "fades" over time. This is a two-part linear
    // approximation of an exponential function - for example, for
    // EVENT_TIMEOUT of 100, vector_decay = (0.97)^tdelta. This linear
    // approximation allows easier tweaking of EVENT_TIMEOUT and is faster.
    if tdelta.gt_u64(0) {
        let delta = usec_as_uint64_t(tdelta);
        let timeout_us = usec_as_uint64_t(EVENT_TIMEOUT);
        let recent = ((timeout_us as f64 / 2.0) - delta as f64) / (timeout_us as f64 / 2.0);
        let later = (timeout_us as f64 - delta as f64) / (timeout_us as f64 * 2.0);
        vector_decay = if delta as f64 <= (0.33 * timeout_us as f64) {
            recent
        } else {
            later
        };
    } else {
        vector_decay = 0.0;
    }

    // Calculate windowed vector from delta + weighted historic data
    let vector = PhysCoords {
        x: (tp.scroll.vector.x * vector_decay) + delta_mm.x,
        y: (tp.scroll.vector.y * vector_decay) + delta_mm.y,
    };
    let vector_length = vector.x.hypot(vector.y);
    tp.scroll.vector = vector;

    // We care somewhat about distance and speed, but more about
    // consistency of direction over time. Keep track of the time spent
    // primarily along each axis. If one axis is active, time spent NOT
    // moving much in the other axis is subtracted, allowing a switch of
    // axes in a single scroll + ability to "break out" and go diagonal.
    //
    // Slope to degree conversions (infinity = 90°, 0 = 0°):
    const DEGREE_75: f64 = 3.73;
    const DEGREE_60: f64 = 1.73;
    const DEGREE_30: f64 = 0.57;
    const DEGREE_15: f64 = 0.27;
    let slope = if vector.x != 0.0 {
        (vector.y / vector.x).abs()
    } else {
        f64::INFINITY
    };

    // Ensure vector is big enough (in mm per EVENT_TIMEOUT) to be confident
    // of direction. Larger = harder to enable diagonal/free scrolling.
    const MIN_VECTOR: f64 = 0.15;

    if slope >= DEGREE_30 && vector_length > MIN_VECTOR {
        tp.scroll.duration.v = usec_add(tp.scroll.duration.v, tdelta);
        if usec_cmp(tp.scroll.duration.v, ACTIVE_THRESHOLD) > 0 {
            tp.scroll.duration.v = ACTIVE_THRESHOLD;
        }
        if slope >= DEGREE_75 {
            if usec_cmp(tp.scroll.duration.h, tdelta) > 0 {
                tp.scroll.duration.h = usec_sub(tp.scroll.duration.h, tdelta);
            } else {
                tp.scroll.duration.h = usec_from_uint64_t(0);
            }
        }
    }
    if slope < DEGREE_60 && vector_length > MIN_VECTOR {
        tp.scroll.duration.h = usec_add(tp.scroll.duration.h, tdelta);
        if usec_cmp(tp.scroll.duration.h, ACTIVE_THRESHOLD) > 0 {
            tp.scroll.duration.h = ACTIVE_THRESHOLD;
        }
        if slope < DEGREE_15 {
            if usec_cmp(tp.scroll.duration.v, tdelta) > 0 {
                tp.scroll.duration.v = usec_sub(tp.scroll.duration.v, tdelta);
            } else {
                tp.scroll.duration.v = usec_from_uint64_t(0);
            }
        }
    }

    if usec_cmp(tp.scroll.duration.h, ACTIVE_THRESHOLD) == 0 {
        tp.scroll.active.h = true;
        if usec_cmp(tp.scroll.duration.v, INACTIVE_THRESHOLD) < 0 {
            tp.scroll.active.v = false;
        }
    }
    if usec_cmp(tp.scroll.duration.v, ACTIVE_THRESHOLD) == 0 {
        tp.scroll.active.v = true;
        if usec_cmp(tp.scroll.duration.h, INACTIVE_THRESHOLD) < 0 {
            tp.scroll.active.h = false;
        }
    }

    // If vector is big enough in a diagonal direction, always unlock
    // both axes regardless of thresholds
    if vector_length > 5.0 && (0.57..1.73).contains(&slope) {
        tp.scroll.active.v = true;
        tp.scroll.active.h = true;
    }

    // If only one axis is active, constrain motion accordingly. If both
    // are set, we've detected deliberate diagonal movement; enable free
    // scrolling for the life of the gesture.
    if !tp.scroll.active.h && tp.scroll.active.v {
        delta.x = 0.0;
    }
    if tp.scroll.active.h && !tp.scroll.active.v {
        delta.y = 0.0;
    }

    // If we haven't determined an axis, use the slope in the meantime
    if !tp.scroll.active.h && !tp.scroll.active.v {
        delta.x = if slope >= DEGREE_60 { 0.0 } else { delta.x };
        delta.y = if slope < DEGREE_30 { 0.0 } else { delta.y };
    }
}

fn log_gesture_bug(tp: &Tp, event: GestureEvent) {
    tp_log_bug_libinput!(
        tp,
        "invalid gesture event {} in state {}\n",
        gesture_event_to_str(event),
        gesture_state_to_str(tp.gesture.state)
    );
}

fn tp_gesture_is_quick_hold(tp: &Tp) -> bool {
    // When 1 or 2 fingers are used to hold, always use a "quick" hold to
    // make the hold to stop kinetic scrolling user interaction feel more
    // natural.
    (tp.gesture.finger_count == 1) || (tp.gesture.finger_count == 2)
}

fn tp_gesture_use_hold_timer(tp: &Tp) -> bool {
    // When tap is not enabled, always use the timer
    if !tp.tap.enabled {
        return true;
    }

    // Always use the timer if it is a quick hold
    if tp_gesture_is_quick_hold(tp) {
        return true;
    }

    // If the number of fingers on the touchpad exceeds the number of
    // allowed fingers to tap, use the timer.
    if tp.gesture.finger_count > 3 {
        return true;
    }

    // If the tap state machine is already in a hold status, for example
    // when holding with 3 fingers and then holding with 2, use the timer.
    if tp.tap.state == TpTapState::Hold
        || tp.tap.state == TpTapState::Touch2Hold
        || tp.tap.state == TpTapState::Touch3Hold
    {
        return true;
    }

    // If the tap state machine is in dead status, use the timer. This
    // happens when the user holds after cancelling a gesture/scroll.
    if tp.tap.state == TpTapState::Dead {
        return true;
    }

    // Otherwise, sync the hold notification with the tap state machine
    false
}

fn tp_gesture_set_hold_timer(tp: &mut Tp, time: Usec) {
    if !tp.gesture.hold_enabled {
        return;
    }

    if tp_gesture_use_hold_timer(tp) {
        let timeout = if tp_gesture_is_quick_hold(tp) {
            QUICK_GESTURE_HOLD_TIMEOUT
        } else {
            DEFAULT_GESTURE_HOLD_TIMEOUT
        };

        tp_timer_set(&tp.gesture.hold_timer, usec_add(time, timeout));
    }
}

fn tp_gesture_handle_event_on_state_none(tp: &mut Tp, event: GestureEvent, time: Usec) {
    use GestureEvent as E;
    match event {
        E::Reset | E::End | E::Cancel => {
            tp_timer_cancel(&tp.gesture.hold_timer);
        }
        E::FingerDetected => {
            // Note: this makes 3fg drag more responsive but disables
            // 3fg pinch/hold. Those are niche enough to not worry about
            // for now.
            if !tp.tap.enabled && tp.drag_3fg.nfingers == tp.gesture.finger_count as usize {
                tp.gesture.state = TpGestureState::ThreeFgDragOrSwipeStart;
            } else {
                tp_gesture_set_hold_timer(tp, time);
                tp.gesture.state = TpGestureState::Unknown;
            }
        }
        E::HoldTimeout | E::TapTimeout => {}
        E::PointerMotionStart => {
            tp.gesture.state = TpGestureState::PointerMotion;
        }
        E::ScrollStart => {
            tp.gesture.state = TpGestureState::ScrollStart;
        }
        E::FingerSwitchTimeout
        | E::HoldAndMotionStart
        | E::SwipeStart
        | E::PinchStart
        | E::ThreeFgDragOrSwipeStart
        | E::ThreeFgDragOrSwipeTimeout
        | E::ThreeFgDragReleaseTimeout => {
            log_gesture_bug(tp, event);
        }
    }
}

fn tp_gesture_set_3fg_drag_3fg_or_swipe_timer(tp: &mut Tp, time: Usec) {
    let expire = usec_add(tp.gesture.initial_time, DRAG_3FG_OR_SWIPE_TIMEOUT);

    // This is a hack to avoid the state machine getting even more complicated.
    // For a slow drag/fast swipe we want the time from the *initial* touch point,
    // not the time from when we realised the fingers are moving. IOW
    // putting 3fg down, resting for 80ms and then moving fast must trigger
    // a drag, not a swipe.
    //
    // In theory we should set the timer in the NONE/UNKNOWN states but that would
    // require a whole parallel set of states like
    // NONE_BUT_TIMEOUT_FOR_FAST_STATE_EXPIRED. Let's not do that, instead we set a
    // negative timer and let the normal state proceed. Either we moved by the
    // threshold already (in which case we shouldn't ever get here anyway) or
    // we didn't in which case the neg timer will do the right thing too when it
    // fires.
    if usec_cmp(expire, time) < 0 {
        tp_timer_set_flags(
            &tp.gesture.drag_3fg_or_swipe_timer,
            expire,
            TIMER_FLAG_ALLOW_NEGATIVE,
        );
    } else {
        tp_timer_set(&tp.gesture.drag_3fg_or_swipe_timer, expire);
    }
}

fn tp_gesture_handle_event_on_state_unknown(tp: &mut Tp, event: GestureEvent, time: Usec) {
    use GestureEvent as E;
    match event {
        E::Reset | E::End | E::Cancel => {
            tp_timer_cancel(&tp.gesture.hold_timer);
            tp.gesture.state = TpGestureState::None;
        }
        E::FingerSwitchTimeout => {}
        E::HoldTimeout | E::TapTimeout => {
            tp.gesture.state = TpGestureState::Hold;
            tp_notify_hold_begin(tp, time, tp.gesture.finger_count);
        }
        E::PointerMotionStart => {
            // Don't cancel the hold timer. This pointer motion can end up
            // being recognised as hold and motion.
            tp.gesture.state = TpGestureState::PointerMotion;
        }
        E::ScrollStart => {
            tp_timer_cancel(&tp.gesture.hold_timer);
            tp_gesture_set_scroll_buildup(tp);
            tp.gesture.state = TpGestureState::ScrollStart;
        }
        E::SwipeStart => {
            tp_timer_cancel(&tp.gesture.hold_timer);
            tp.gesture.state = TpGestureState::SwipeStart;
        }
        E::PinchStart => {
            tp_timer_cancel(&tp.gesture.hold_timer);
            tp_gesture_init_pinch(tp);
            tp.gesture.state = TpGestureState::PinchStart;
        }
        E::ThreeFgDragOrSwipeStart => {
            tp_timer_cancel(&tp.gesture.hold_timer);
            tp.gesture.state = TpGestureState::ThreeFgDragOrSwipeStart;
        }
        E::HoldAndMotionStart
        | E::FingerDetected
        | E::ThreeFgDragOrSwipeTimeout
        | E::ThreeFgDragReleaseTimeout => {
            log_gesture_bug(tp, event);
        }
    }
}

fn tp_gesture_handle_event_on_state_hold(tp: &mut Tp, event: GestureEvent, time: Usec) {
    use GestureEvent as E;
    match event {
        E::Reset => {
            log_gesture_bug(tp, event);
        }
        E::End | E::Cancel => {
            let cancelled = event == E::Cancel;
            tp_notify_hold_end(tp, time, tp.gesture.finger_count, cancelled);
            tp_timer_cancel(&tp.gesture.hold_timer);
            tp.gesture.state = TpGestureState::None;
        }
        E::FingerSwitchTimeout => {
            tp_gesture_cancel(tp, time);
        }
        E::HoldAndMotionStart => {
            tp.gesture.state = TpGestureState::HoldAndMotion;
        }
        E::PointerMotionStart => {
            tp_gesture_cancel(tp, time);
            tp.gesture.state = TpGestureState::PointerMotion;
        }
        E::ScrollStart => {
            tp_gesture_set_scroll_buildup(tp);
            tp_gesture_cancel(tp, time);
            tp.gesture.state = TpGestureState::ScrollStart;
        }
        E::SwipeStart => {
            tp_gesture_cancel(tp, time);
            tp.gesture.state = TpGestureState::SwipeStart;
        }
        E::PinchStart => {
            tp_gesture_cancel(tp, time);
            tp_gesture_init_pinch(tp);
            tp.gesture.state = TpGestureState::PinchStart;
        }
        E::ThreeFgDragOrSwipeStart => {
            tp_timer_cancel(&tp.gesture.hold_timer);
            tp_gesture_cancel(tp, time);
            tp.gesture.state = TpGestureState::ThreeFgDragOrSwipeStart;
        }
        E::HoldTimeout
        | E::TapTimeout
        | E::FingerDetected
        | E::ThreeFgDragOrSwipeTimeout
        | E::ThreeFgDragReleaseTimeout => {
            log_gesture_bug(tp, event);
        }
    }
}

fn tp_gesture_handle_event_on_state_hold_and_motion(tp: &mut Tp, event: GestureEvent, time: Usec) {
    use GestureEvent as E;
    match event {
        E::Reset => {
            log_gesture_bug(tp, event);
        }
        E::End | E::Cancel => {
            let cancelled = event == E::Cancel;
            tp_notify_hold_end(tp, time, tp.gesture.finger_count, cancelled);
            tp_timer_cancel(&tp.gesture.hold_timer);
            tp.gesture.state = TpGestureState::None;
        }
        E::FingerSwitchTimeout => {
            tp_gesture_cancel(tp, time);
        }
        E::PointerMotionStart => {
            tp_gesture_cancel(tp, time);
            tp.gesture.state = TpGestureState::PointerMotion;
        }
        E::HoldAndMotionStart
        | E::FingerDetected
        | E::HoldTimeout
        | E::TapTimeout
        | E::ScrollStart
        | E::SwipeStart
        | E::PinchStart
        | E::ThreeFgDragOrSwipeStart
        | E::ThreeFgDragOrSwipeTimeout
        | E::ThreeFgDragReleaseTimeout => {
            log_gesture_bug(tp, event);
        }
    }
}

fn tp_gesture_handle_event_on_state_pointer_motion(tp: &mut Tp, event: GestureEvent, time: Usec) {
    use GestureEvent as E;
    let first;
    let first_moved;
    let first_mm;

    match event {
        E::Reset | E::End | E::Cancel => {
            tp_timer_cancel(&tp.gesture.hold_timer);
            tp.gesture.state = TpGestureState::None;
        }
        E::HoldTimeout | E::TapTimeout => {
            if tp.gesture.finger_count != 1 {
                return;
            }

            first = tp.gesture.touches[0].expect("gesture touch 0");
            first_moved = tp_gesture_mm_moved(tp, first);
            first_mm = first_moved.x.hypot(first_moved.y);

            if first_mm < HOLD_AND_MOTION_THRESHOLD {
                tp.gesture.state = TpGestureState::HoldAndMotion;
                tp_notify_hold_begin(tp, time, tp.gesture.finger_count);
            }
        }
        E::FingerSwitchTimeout
        | E::HoldAndMotionStart
        | E::FingerDetected
        | E::PointerMotionStart
        | E::ScrollStart
        | E::SwipeStart
        | E::PinchStart
        | E::ThreeFgDragOrSwipeStart
        | E::ThreeFgDragOrSwipeTimeout
        | E::ThreeFgDragReleaseTimeout => {
            log_gesture_bug(tp, event);
        }
    }
}

fn tp_gesture_handle_event_on_state_scroll_start(tp: &mut Tp, event: GestureEvent, time: Usec) {
    use GestureEvent as E;
    match event {
        E::Reset | E::End | E::Cancel => {
            tp_timer_cancel(&tp.gesture.hold_timer);
            tp.gesture.state = TpGestureState::None;
        }
        E::FingerSwitchTimeout => {}
        E::PinchStart => {
            tp_gesture_init_pinch(tp);
            tp_gesture_cancel(tp, time);
            tp.gesture.state = TpGestureState::PinchStart;
        }
        E::HoldAndMotionStart
        | E::FingerDetected
        | E::HoldTimeout
        | E::TapTimeout
        | E::PointerMotionStart
        | E::ScrollStart
        | E::SwipeStart
        | E::ThreeFgDragOrSwipeStart
        | E::ThreeFgDragOrSwipeTimeout
        | E::ThreeFgDragReleaseTimeout => {
            log_gesture_bug(tp, event);
        }
    }
}

fn tp_gesture_handle_event_on_state_scroll(tp: &mut Tp, event: GestureEvent, time: Usec) {
    use GestureEvent as E;
    match event {
        E::Reset | E::End | E::Cancel => {
            tp_gesture_stop_twofinger_scroll(tp, time);
            tp_timer_cancel(&tp.gesture.hold_timer);
            tp.gesture.state = TpGestureState::None;
        }
        E::FingerSwitchTimeout => {
            tp_gesture_cancel(tp, time);
        }
        E::PinchStart => {
            tp_gesture_init_pinch(tp);
            tp_gesture_cancel(tp, time);
            tp.gesture.state = TpGestureState::PinchStart;
        }
        E::HoldAndMotionStart
        | E::FingerDetected
        | E::HoldTimeout
        | E::TapTimeout
        | E::PointerMotionStart
        | E::ScrollStart
        | E::SwipeStart
        | E::ThreeFgDragOrSwipeStart
        | E::ThreeFgDragOrSwipeTimeout
        | E::ThreeFgDragReleaseTimeout => {
            log_gesture_bug(tp, event);
        }
    }
}

fn tp_gesture_handle_event_on_state_pinch_start(tp: &mut Tp, event: GestureEvent, _time: Usec) {
    use GestureEvent as E;
    match event {
        E::Reset | E::End | E::Cancel => {
            tp_timer_cancel(&tp.gesture.hold_timer);
        }
        E::FingerSwitchTimeout => {}
        E::HoldAndMotionStart
        | E::FingerDetected
        | E::HoldTimeout
        | E::TapTimeout
        | E::PointerMotionStart
        | E::ScrollStart
        | E::SwipeStart
        | E::PinchStart
        | E::ThreeFgDragOrSwipeStart
        | E::ThreeFgDragOrSwipeTimeout
        | E::ThreeFgDragReleaseTimeout => {
            log_gesture_bug(tp, event);
        }
    }
}

fn tp_gesture_handle_event_on_state_pinch(tp: &mut Tp, event: GestureEvent, time: Usec) {
    use GestureEvent as E;
    match event {
        E::Reset => {
            log_gesture_bug(tp, event);
        }
        E::End | E::Cancel => {
            let cancelled = event == E::Cancel;
            tp_notify_pinch_end(
                tp,
                time,
                tp.gesture.finger_count,
                tp.gesture.prev_scale,
                cancelled,
            );
            tp_timer_cancel(&tp.gesture.hold_timer);
            tp.gesture.state = TpGestureState::None;
        }
        E::FingerSwitchTimeout => {
            tp_gesture_cancel(tp, time);
        }
        E::HoldAndMotionStart
        | E::FingerDetected
        | E::HoldTimeout
        | E::TapTimeout
        | E::PointerMotionStart
        | E::ScrollStart
        | E::SwipeStart
        | E::PinchStart
        | E::ThreeFgDragOrSwipeStart
        | E::ThreeFgDragOrSwipeTimeout
        | E::ThreeFgDragReleaseTimeout => {
            log_gesture_bug(tp, event);
        }
    }
}

fn tp_gesture_handle_event_on_state_swipe_start(tp: &mut Tp, event: GestureEvent, _time: Usec) {
    use GestureEvent as E;
    match event {
        E::Reset | E::End | E::Cancel => {
            tp_timer_cancel(&tp.gesture.hold_timer);
            tp.gesture.state = TpGestureState::None;
        }
        E::FingerSwitchTimeout => {}
        E::HoldAndMotionStart
        | E::FingerDetected
        | E::HoldTimeout
        | E::TapTimeout
        | E::PointerMotionStart
        | E::ScrollStart
        | E::SwipeStart
        | E::PinchStart
        | E::ThreeFgDragOrSwipeStart
        | E::ThreeFgDragOrSwipeTimeout
        | E::ThreeFgDragReleaseTimeout => {
            log_gesture_bug(tp, event);
        }
    }
}

fn tp_gesture_handle_event_on_state_swipe(tp: &mut Tp, event: GestureEvent, time: Usec) {
    use GestureEvent as E;
    match event {
        E::Reset => {
            log_gesture_bug(tp, event);
        }
        E::End | E::Cancel => {
            let cancelled = event == E::Cancel;
            tp_notify_swipe_end(tp, time, tp.gesture.finger_count, cancelled);
            tp_timer_cancel(&tp.gesture.hold_timer);
            tp.gesture.state = TpGestureState::None;
        }
        E::FingerSwitchTimeout => {
            tp_gesture_cancel(tp, time);
        }
        E::HoldAndMotionStart
        | E::FingerDetected
        | E::HoldTimeout
        | E::TapTimeout
        | E::PointerMotionStart
        | E::ScrollStart
        | E::SwipeStart
        | E::PinchStart
        | E::ThreeFgDragOrSwipeStart
        | E::ThreeFgDragOrSwipeTimeout
        | E::ThreeFgDragReleaseTimeout => {
            log_gesture_bug(tp, event);
        }
    }
}

fn tp_gesture_handle_event_on_state_3fg_drag_or_swipe_start(
    tp: &mut Tp,
    event: GestureEvent,
    _time: Usec,
) {
    use GestureEvent as E;
    match event {
        E::Reset | E::End | E::Cancel => {
            tp_timer_cancel(&tp.gesture.hold_timer);
            tp.gesture.state = TpGestureState::None;
        }
        E::FingerSwitchTimeout => {}
        E::HoldAndMotionStart
        | E::FingerDetected
        | E::TapTimeout
        | E::HoldTimeout
        | E::PointerMotionStart
        | E::ScrollStart
        | E::SwipeStart
        | E::PinchStart
        | E::ThreeFgDragOrSwipeStart
        | E::ThreeFgDragOrSwipeTimeout
        | E::ThreeFgDragReleaseTimeout => {
            log_gesture_bug(tp, event);
        }
    }
}

fn tp_gesture_handle_event_on_state_3fg_drag_or_swipe(
    tp: &mut Tp,
    event: GestureEvent,
    time: Usec,
) {
    use GestureEvent as E;
    let first = tp.gesture.touches[0];
    let second = tp.gesture.touches[1];
    let first_moved;
    let second_moved;
    let first_mm;
    let second_mm;

    match event {
        E::Reset => {
            tp_timer_cancel(&tp.gesture.hold_timer);
            tp.gesture.state = TpGestureState::None;
        }
        E::End | E::Cancel => {
            let cancelled = event == E::Cancel;
            tp_notify_swipe_end(tp, time, tp.gesture.finger_count, cancelled);
            tp.gesture.state = TpGestureState::None;
        }
        E::FingerSwitchTimeout => {}
        E::HoldAndMotionStart
        | E::FingerDetected
        | E::TapTimeout
        | E::HoldTimeout
        | E::PointerMotionStart
        | E::ScrollStart
        | E::SwipeStart
        | E::PinchStart
        | E::ThreeFgDragOrSwipeStart
        | E::ThreeFgDragReleaseTimeout => {
            log_gesture_bug(tp, event);
        }
        E::ThreeFgDragOrSwipeTimeout => {
            tp_timer_cancel(&tp.gesture.drag_3fg_or_swipe_timer);

            first_moved = tp_gesture_mm_moved(tp, first.expect("gesture touch 0"));
            second_moved = tp_gesture_mm_moved(tp, second.expect("gesture touch 1"));
            first_mm = first_moved.x.hypot(first_moved.y);
            second_mm = second_moved.x.hypot(second_moved.y);
            if (first_mm + second_mm) / 2.0 >= DRAG_3FG_OR_SWIPE_MOVE_THRESHOLD {
                tp.gesture.state = TpGestureState::Swipe;
            } else {
                // Cancel the swipe
                tp_gesture_cancel(tp, time);
                tp.gesture.state = TpGestureState::ThreeFgDragStart;
            }
        }
    }
}

fn tp_gesture_handle_event_on_state_3fg_drag_start(tp: &mut Tp, event: GestureEvent, _time: Usec) {
    use GestureEvent as E;
    match event {
        E::Reset | E::End | E::Cancel => {
            tp_timer_cancel(&tp.gesture.hold_timer);
            tp.gesture.state = TpGestureState::None;
        }
        E::FingerSwitchTimeout => {}
        E::HoldAndMotionStart
        | E::FingerDetected
        | E::TapTimeout
        | E::HoldTimeout
        | E::PointerMotionStart
        | E::ScrollStart
        | E::SwipeStart
        | E::PinchStart
        | E::ThreeFgDragOrSwipeStart
        | E::ThreeFgDragOrSwipeTimeout
        | E::ThreeFgDragReleaseTimeout => {
            log_gesture_bug(tp, event);
        }
    }
}

fn tp_gesture_set_3fg_drag_timer(tp: &mut Tp, time: Usec) {
    tp.gesture.drag_3fg_release_time = time;
    tp_timer_set(&tp.gesture.drag_3fg_timer, usec_add_millis(time, 700));
}

fn tp_gesture_handle_event_on_state_3fg_drag(tp: &mut Tp, event: GestureEvent, time: Usec) {
    use GestureEvent as E;
    match event {
        E::Reset => {
            log_gesture_bug(tp, event);
        }
        E::Cancel => {
            // If the gesture is cancelled we release the button immediately
            tp_evdev_pointer_notify_button(
                tp,
                tp.gesture.drag_3fg_release_time,
                evdev_usage_from(EVDEV_BTN_LEFT),
                LibinputButtonState::Released,
            );
            tp.gesture.state = TpGestureState::None;
        }
        E::End => {
            // If the gesture ends we start the timer so we
            // can keep dragging
            tp_gesture_set_3fg_drag_timer(tp, time);
            tp.gesture.state = TpGestureState::ThreeFgDragReleased;
        }
        E::FingerSwitchTimeout => {
            if tp.gesture.finger_count_pending < 2 {
                tp_evdev_pointer_notify_button(
                    tp,
                    tp.gesture.drag_3fg_release_time,
                    evdev_usage_from(EVDEV_BTN_LEFT),
                    LibinputButtonState::Released,
                );
                tp.gesture.state = TpGestureState::None;
            }
        }
        E::TapTimeout => {}
        E::HoldAndMotionStart
        | E::FingerDetected
        | E::HoldTimeout
        | E::PointerMotionStart
        | E::ScrollStart
        | E::SwipeStart
        | E::PinchStart
        | E::ThreeFgDragOrSwipeStart
        | E::ThreeFgDragOrSwipeTimeout
        | E::ThreeFgDragReleaseTimeout => {
            log_gesture_bug(tp, event);
        }
    }
}

fn tp_gesture_handle_event_on_state_3fg_drag_released(
    tp: &mut Tp,
    event: GestureEvent,
    _time: Usec,
) {
    use GestureEvent as E;
    match event {
        E::Reset => {
            log_gesture_bug(tp, event);
        }
        E::End | E::Cancel | E::ThreeFgDragReleaseTimeout => {
            tp_timer_cancel(&tp.gesture.drag_3fg_timer);
            tp_timer_cancel(&tp.gesture.finger_count_switch_timer);
            tp_evdev_pointer_notify_button(
                tp,
                tp.gesture.drag_3fg_release_time,
                evdev_usage_from(EVDEV_BTN_LEFT),
                LibinputButtonState::Released,
            );
            tp.gesture.state = TpGestureState::None;
        }
        E::FingerSwitchTimeout | E::TapTimeout => {
            if tp.gesture.finger_count_pending as usize == tp.drag_3fg.nfingers {
                tp_timer_cancel(&tp.gesture.drag_3fg_timer);
                tp.gesture.state = TpGestureState::ThreeFgDrag;
            }
        }
        E::FingerDetected => {}
        E::PointerMotionStart => {
            tp_timer_cancel(&tp.gesture.drag_3fg_timer);
            tp_evdev_pointer_notify_button(
                tp,
                tp.gesture.drag_3fg_release_time,
                evdev_usage_from(EVDEV_BTN_LEFT),
                LibinputButtonState::Released,
            );
            tp.gesture.state = TpGestureState::PointerMotion;
        }
        E::HoldAndMotionStart | E::HoldTimeout => {
            log_gesture_bug(tp, event);
        }
        // Anything that's detected as gesture in this state
        // will be continue the current 3fg drag gesture
        E::ScrollStart => {
            tp_timer_cancel(&tp.gesture.drag_3fg_timer);
            tp_evdev_pointer_notify_button(
                tp,
                tp.gesture.drag_3fg_release_time,
                evdev_usage_from(EVDEV_BTN_LEFT),
                LibinputButtonState::Released,
            );
            tp.gesture.state = TpGestureState::ScrollStart;
        }
        E::SwipeStart | E::PinchStart => {
            tp_timer_cancel(&tp.gesture.drag_3fg_timer);
            tp.gesture.state = TpGestureState::ThreeFgDrag;
        }
        E::ThreeFgDragOrSwipeStart | E::ThreeFgDragOrSwipeTimeout => {
            log_gesture_bug(tp, event);
        }
    }
}

fn tp_gesture_handle_event(tp: &mut Tp, event: GestureEvent, time: Usec) {
    use TpGestureState as S;

    let oldstate = tp.gesture.state;

    match tp.gesture.state {
        S::None => tp_gesture_handle_event_on_state_none(tp, event, time),
        S::Unknown => tp_gesture_handle_event_on_state_unknown(tp, event, time),
        S::Hold => tp_gesture_handle_event_on_state_hold(tp, event, time),
        S::HoldAndMotion => tp_gesture_handle_event_on_state_hold_and_motion(tp, event, time),
        S::PointerMotion => tp_gesture_handle_event_on_state_pointer_motion(tp, event, time),
        S::ScrollStart => tp_gesture_handle_event_on_state_scroll_start(tp, event, time),
        S::Scroll => tp_gesture_handle_event_on_state_scroll(tp, event, time),
        S::PinchStart => tp_gesture_handle_event_on_state_pinch_start(tp, event, time),
        S::Pinch => tp_gesture_handle_event_on_state_pinch(tp, event, time),
        S::SwipeStart => tp_gesture_handle_event_on_state_swipe_start(tp, event, time),
        S::Swipe => tp_gesture_handle_event_on_state_swipe(tp, event, time),
        S::ThreeFgDragOrSwipeStart => {
            tp_gesture_handle_event_on_state_3fg_drag_or_swipe_start(tp, event, time)
        }
        S::ThreeFgDragOrSwipe => {
            tp_gesture_handle_event_on_state_3fg_drag_or_swipe(tp, event, time)
        }
        S::ThreeFgDragStart => tp_gesture_handle_event_on_state_3fg_drag_start(tp, event, time),
        S::ThreeFgDrag => tp_gesture_handle_event_on_state_3fg_drag(tp, event, time),
        S::ThreeFgDragReleased => {
            tp_gesture_handle_event_on_state_3fg_drag_released(tp, event, time)
        }
    }

    if oldstate != tp.gesture.state {
        tp_log_debug!(
            tp,
            "gesture: [{}fg] event {} → {} → {}\n",
            tp.gesture.finger_count as i32,
            gesture_state_to_str(oldstate),
            gesture_event_to_str(event),
            gesture_state_to_str(tp.gesture.state)
        );
    }
}

fn tp_gesture_hold_timeout(tp: &mut Tp, now: Usec) {
    if tp_tap_dragging_or_double_tapping(tp) || tp_tap_dragging(tp) {
        return;
    }

    tp_gesture_handle_event(tp, GestureEvent::HoldTimeout, now);
}

pub fn tp_gesture_tap_timeout(tp: &mut Tp, time: Usec) {
    if !tp.gesture.hold_enabled {
        return;
    }

    if !tp_gesture_is_quick_hold(tp) {
        tp_gesture_handle_event(tp, GestureEvent::TapTimeout, time);
    }
}

fn tp_gesture_3fg_drag_timeout(tp: &mut Tp, now: Usec) {
    tp_gesture_handle_event(tp, GestureEvent::ThreeFgDragReleaseTimeout, now);
}

fn tp_gesture_3fg_drag_or_swipe_timeout(tp: &mut Tp, now: Usec) {
    tp_gesture_handle_event(tp, GestureEvent::ThreeFgDragOrSwipeTimeout, now);
}

fn tp_gesture_detect_motion_gestures(tp: &mut Tp, time: Usec) {
    let first = tp.gesture.touches[0];
    let second = tp.gesture.touches[1];
    let thumb;
    let dir1;
    let dir2;
    let first_moved;
    let second_moved;
    let distance_mm;
    let first_mm; // movement since gesture start in mm
    let second_mm;
    let mut min_move = 1.5; // min movement threshold in mm - count this touch
    let mut max_move = 4.0; // max movement threshold in mm - ignore other touch
    let is_hold_and_motion;

    let first = first.expect("gesture touch 0");
    first_moved = tp_gesture_mm_moved(tp, first);
    first_mm = first_moved.x.hypot(first_moved.y);

    if tp.gesture.finger_count == 1 {
        if !tp_has_pending_pointer_motion(tp, time) {
            return;
        }

        is_hold_and_motion = first_mm < HOLD_AND_MOTION_THRESHOLD;

        if tp.gesture.state == TpGestureState::Hold && is_hold_and_motion {
            tp_gesture_handle_event(tp, GestureEvent::HoldAndMotionStart, time);
            return;
        }

        if tp.gesture.state == TpGestureState::HoldAndMotion && is_hold_and_motion {
            return;
        }

        tp_gesture_handle_event(tp, GestureEvent::PointerMotionStart, time);
        return;
    }

    // If we have more fingers than slots, we don't know where the
    // fingers are. Default to swipe/3fg drag
    if tp.gesture.enabled && tp.gesture.finger_count > 2 && tp.gesture.finger_count > tp.num_slots {
        if tp.drag_3fg.nfingers == tp.gesture.finger_count as usize {
            tp_gesture_handle_event(tp, GestureEvent::ThreeFgDragOrSwipeStart, time);
        } else {
            tp_gesture_handle_event(tp, GestureEvent::SwipeStart, time);
        }
        return;
    }

    // Need more margin for error when there are more fingers
    // PORT: `finger_count - 2` is unsigned arithmetic upstream; wrapping_sub keeps that.
    max_move += 2.0 * tp.gesture.finger_count.wrapping_sub(2) as f64;
    min_move += 0.5 * tp.gesture.finger_count.wrapping_sub(2) as f64;

    let second = second.expect("gesture touch 1");
    second_moved = tp_gesture_mm_moved(tp, second);
    second_mm = second_moved.x.hypot(second_moved.y);

    let delta = DeviceCoords {
        x: (tp.touches[first].point.x - tp.touches[second].point.x).abs(),
        y: (tp.touches[first].point.y - tp.touches[second].point.y).abs(),
    };
    distance_mm = tp_unit_delta_to_mm(tp, &delta);

    // If both touches moved less than a mm, we cannot decide yet
    if first_mm < 1.0 && second_mm < 1.0 {
        return;
    }

    // If both touches are within 7mm vertically and 40mm horizontally
    // past the timeout, assume scroll/swipe
    if (!tp.gesture.enabled || (distance_mm.x < 40.0 && distance_mm.y < 7.0))
        && usec_cmp(
            time,
            usec_add(tp.gesture.initial_time, DEFAULT_GESTURE_SWIPE_TIMEOUT),
        ) > 0
    {
        if tp.gesture.finger_count == 2 {
            tp_gesture_handle_event(tp, GestureEvent::ScrollStart, time);
        } else if tp.drag_3fg.nfingers == tp.gesture.finger_count as usize {
            tp_gesture_handle_event(tp, GestureEvent::ThreeFgDragOrSwipeStart, time);
        } else {
            tp_gesture_handle_event(tp, GestureEvent::SwipeStart, time);
        }

        return;
    }

    // If 3fg dragging touches are within a 60x10mm box, start
    // dragging (or swiping) immediately
    if tp.gesture.finger_count as usize == tp.drag_3fg.nfingers
        && distance_mm.x < 60.0
        && distance_mm.y < 10.0
    {
        tp_gesture_handle_event(tp, GestureEvent::ThreeFgDragOrSwipeStart, time);
        return;
    }

    // If one touch exceeds the max_move threshold while the other has not
    // yet passed the min_move threshold, there is either a resting thumb,
    // or the user is doing "one-finger-scroll," where one touch stays in
    // place while the other moves.
    if first_mm >= max_move || second_mm >= max_move {
        let thumb_mm;
        let finger_mm;

        // Pick the thumb as the lowest point on the touchpad
        if tp.touches[first].point.y > tp.touches[second].point.y {
            thumb = first;
            thumb_mm = first_mm;
            finger_mm = second_mm;
        } else {
            thumb = second;
            thumb_mm = second_mm;
            finger_mm = first_mm;
        }

        // If thumb detection is enabled, and thumb is still while
        // finger moves, cancel gestures and mark lower as thumb.
        // This applies to all gestures (2, 3, 4+ fingers), but allows
        // more thumb motion on >2 finger gestures during detection.
        if tp.thumb.detect_thumbs && thumb_mm < min_move {
            tp_thumb_suppress(tp, thumb);
            tp_gesture_cancel(tp, time);
            return;
        }

        // If gestures detection is disabled, or if finger is still
        // while thumb moves, assume this is "one-finger scrolling."
        // This applies only to 2-finger gestures.
        if (!tp.gesture.enabled || finger_mm < min_move) && tp.gesture.finger_count == 2 {
            tp_gesture_handle_event(tp, GestureEvent::ScrollStart, time);
            return;
        }

        // If more than 2 fingers are involved, and the thumb moves
        // while the fingers stay still, assume a pinch if eligible.
        if finger_mm < min_move
            && tp.gesture.finger_count > 2
            && tp.gesture.enabled
            && tp.thumb.pinch_eligible
        {
            tp_gesture_handle_event(tp, GestureEvent::PinchStart, time);
            return;
        }
    }

    // If either touch is still below the min_move threshold, we can't
    // tell what kind of gesture this is.
    if (first_mm < min_move) || (second_mm < min_move) {
        return;
    }

    // Both touches have exceeded the min_move threshold, so we have a
    // valid gesture. Update gesture initial time and get directions so
    // we know if it's a pinch or swipe/scroll.
    dir1 = tp_gesture_get_direction(tp, first);
    dir2 = tp_gesture_get_direction(tp, second);

    // If we can't accurately detect pinches, or if the touches are moving
    // the same way, this is a scroll or swipe.
    if tp.gesture.finger_count > tp.num_slots || tp_gesture_same_directions(dir1, dir2) {
        if tp.gesture.finger_count == 2 {
            tp_gesture_handle_event(tp, GestureEvent::ScrollStart, time);
            return;
        }

        if tp.drag_3fg.nfingers == tp.gesture.finger_count as usize {
            tp_gesture_handle_event(tp, GestureEvent::ThreeFgDragOrSwipeStart, time);
            return;
        }

        if tp.gesture.enabled {
            tp_gesture_handle_event(tp, GestureEvent::SwipeStart, time);
            return;
        }
    }

    // If the touches are moving away from each other, this is a pinch
    tp_gesture_handle_event(tp, GestureEvent::PinchStart, time);
}

fn tp_gesture_is_pinch(tp: &Tp) -> bool {
    let first = tp.gesture.touches[0].expect("gesture touch 0");
    let second = tp.gesture.touches[1].expect("gesture touch 1");

    let dir1 = tp_gesture_get_direction(tp, first);
    let dir2 = tp_gesture_get_direction(tp, second);
    if tp_gesture_same_directions(dir1, dir2) {
        return false;
    }

    let first_moved = tp_gesture_mm_moved(tp, first);
    let first_mm = first_moved.x.hypot(first_moved.y);
    if first_mm < PINCH_DISAMBIGUATION_MOVE_THRESHOLD {
        return false;
    }

    let second_moved = tp_gesture_mm_moved(tp, second);
    let second_mm = second_moved.x.hypot(second_moved.y);
    if second_mm < PINCH_DISAMBIGUATION_MOVE_THRESHOLD {
        return false;
    }

    true
}

fn tp_gesture_handle_state_none(tp: &mut Tp, time: Usec) {
    let (touches, ntouches) = tp_gesture_get_active_touches::<4>(tp);

    let mut first = touches[0];
    let mut second = touches[1];

    if ntouches == 0 {
        return;
    }

    if ntouches == 1 {
        let f = first.expect("active touch");
        tp.touches[f].gesture.initial = tp.touches[f].point;
        tp.gesture.touches[0] = first;

        tp_gesture_handle_event(tp, GestureEvent::FingerDetected, time);
        return;
    }

    if !tp.gesture.enabled && !tp.tap.enabled && ntouches == 2 {
        tp_gesture_handle_event(tp, GestureEvent::ScrollStart, time);
        return;
    }

    // For 3+ finger gestures, we only really need to track two touches.
    // The human hand's finger arrangement means that for a pinch, the
    // bottom-most touch will always be the thumb, and the top-most touch
    // will always be one of the fingers.
    //
    // For 3+ finger swipes, the fingers will likely (but not necessarily)
    // be in a horizontal line. They all move together, regardless, so it
    // doesn't really matter which two of those touches we track.
    //
    // Tracking top and bottom is a change from previous versions, where
    // we tracked leftmost and rightmost. This change enables:
    //
    // - More accurate pinch detection if thumb is near the center
    // - Better resting-thumb detection while two-finger scrolling
    // - On capable hardware, allow 3- or 4-finger swipes with resting
    //   thumb or held-down clickpad
    if ntouches > 2 {
        second = touches[0];

        let mut i = 1;
        while i < ntouches && i < tp.num_slots as usize {
            let ti = touches[i].expect("active touch");
            if tp.touches[ti].point.y < tp.touches[first.expect("active touch")].point.y {
                first = touches[i];
            } else if tp.touches[ti].point.y >= tp.touches[second.expect("active touch")].point.y {
                second = touches[i];
            }
            i += 1;
        }

        if first == second {
            return;
        }
    }

    let (f, s) = (first.expect("active touch"), second.expect("active touch"));
    tp.gesture.initial_time = time;
    tp.touches[f].gesture.initial = tp.touches[f].point;
    tp.touches[s].gesture.initial = tp.touches[s].point;
    tp.gesture.touches[0] = first;
    tp.gesture.touches[1] = second;

    tp_gesture_handle_event(tp, GestureEvent::FingerDetected, time);
}

fn tp_gesture_handle_state_unknown(tp: &mut Tp, time: Usec, ignore_motion: bool) {
    if !ignore_motion {
        tp_gesture_detect_motion_gestures(tp, time);
    }
}

fn tp_gesture_handle_state_hold(tp: &mut Tp, time: Usec, ignore_motion: bool) {
    if !ignore_motion {
        tp_gesture_detect_motion_gestures(tp, time);
    }
}

fn tp_gesture_handle_state_hold_and_pointer_motion(tp: &mut Tp, time: Usec) {
    if tp.queued & TOUCHPAD_EVENT_MOTION != 0 {
        tp_gesture_post_pointer_motion(tp, time);
    }

    tp_gesture_detect_motion_gestures(tp, time);
}

fn tp_gesture_handle_state_pointer_motion(tp: &mut Tp, time: Usec) {
    if tp.queued & TOUCHPAD_EVENT_MOTION != 0 {
        tp_gesture_post_pointer_motion(tp, time);
    }
}

fn tp_gesture_handle_state_scroll_start(tp: &mut Tp, time: Usec) {
    if tp.scroll.method != LibinputConfigScrollMethod::TwoFg {
        return;
    }

    // We may confuse a pinch for a scroll initially,
    // allow ourselves to correct our guess.
    if usec_cmp(
        time,
        usec_add(tp.gesture.initial_time, DEFAULT_GESTURE_PINCH_TIMEOUT),
    ) < 0
        && tp_gesture_is_pinch(tp)
    {
        tp_gesture_handle_event(tp, GestureEvent::PinchStart, time);
        return;
    }

    let raw = tp_get_average_touches_delta(tp);

    // scroll is not accelerated by default
    let delta = tp_filter_scroll(tp, &raw, time);

    if normalized_is_zero(delta) {
        return;
    }

    tp_gesture_init_scroll(tp);
    tp.gesture.state = TpGestureState::Scroll;
}

fn tp_gesture_handle_state_scroll(tp: &mut Tp, time: Usec) {
    if tp.scroll.method != LibinputConfigScrollMethod::TwoFg {
        return;
    }

    // We may confuse a pinch for a scroll initially,
    // allow ourselves to correct our guess.
    if usec_cmp(
        time,
        usec_add(tp.gesture.initial_time, DEFAULT_GESTURE_PINCH_TIMEOUT),
    ) < 0
        && tp_gesture_is_pinch(tp)
    {
        tp_gesture_handle_event(tp, GestureEvent::PinchStart, time);
        return;
    }

    let raw = tp_get_average_touches_delta(tp);

    // scroll is not accelerated by default
    let mut delta = tp_filter_scroll(tp, &raw, time);

    if normalized_is_zero(delta) {
        return;
    }

    tp_gesture_apply_scroll_constraints(tp, &raw, &mut delta, time);
    tp_evdev_post_scroll(tp, time, LibinputPointerAxisSource::Finger, &delta);
}

fn tp_gesture_handle_state_swipe_start(tp: &mut Tp, time: Usec) {
    let raw = tp_get_average_touches_delta(tp);
    let delta = tp_filter_motion(tp, &raw, time);

    if !normalized_is_zero(delta) || !device_float_is_zero(raw) {
        let zero = NormalizedCoords { x: 0.0, y: 0.0 };
        tp_notify_swipe(
            tp,
            time,
            LibinputEventType::GestureSwipeBegin,
            tp.gesture.finger_count,
            &zero,
            &zero,
        );
        tp.gesture.state = TpGestureState::Swipe;
    }
}

fn tp_gesture_handle_state_swipe(tp: &mut Tp, time: Usec) {
    let raw = tp_get_average_touches_delta(tp);
    let delta = tp_filter_motion(tp, &raw, time);

    if !normalized_is_zero(delta) || !device_float_is_zero(raw) {
        let unaccel = tp_filter_motion_unaccelerated(tp, &raw, time);
        tp_notify_swipe(
            tp,
            time,
            LibinputEventType::GestureSwipeUpdate,
            tp.gesture.finger_count,
            &delta,
            &unaccel,
        );
    }
}

fn tp_gesture_handle_state_pinch_start(tp: &mut Tp, time: Usec) {
    let zero = NormalizedCoords { x: 0.0, y: 0.0 };

    let (distance, angle, center) = tp_gesture_get_pinch_info(tp);

    let scale = distance / tp.gesture.initial_distance;

    let mut angle_delta = angle - tp.gesture.angle;
    tp.gesture.angle = angle;
    if angle_delta > 180.0 {
        angle_delta -= 360.0;
    } else if angle_delta < -180.0 {
        angle_delta += 360.0;
    }

    let fdelta = device_float_delta(center, tp.gesture.center);
    tp.gesture.center = center;

    let delta = tp_filter_motion(tp, &fdelta, time);

    if normalized_is_zero(delta)
        && device_float_is_zero(fdelta)
        && scale == tp.gesture.prev_scale
        && angle_delta == 0.0
    {
        return;
    }

    tp_notify_pinch(
        tp,
        time,
        LibinputEventType::GesturePinchBegin,
        tp.gesture.finger_count,
        &zero,
        &zero,
        1.0,
        0.0,
    );

    tp.gesture.prev_scale = scale;
    tp.gesture.state = TpGestureState::Pinch;
}

fn tp_gesture_handle_state_pinch(tp: &mut Tp, time: Usec) {
    let (distance, angle, center) = tp_gesture_get_pinch_info(tp);

    let scale = distance / tp.gesture.initial_distance;

    let mut angle_delta = angle - tp.gesture.angle;
    tp.gesture.angle = angle;
    if angle_delta > 180.0 {
        angle_delta -= 360.0;
    } else if angle_delta < -180.0 {
        angle_delta += 360.0;
    }

    let fdelta = device_float_delta(center, tp.gesture.center);
    tp.gesture.center = center;

    let delta = tp_filter_motion(tp, &fdelta, time);

    if normalized_is_zero(delta)
        && device_float_is_zero(fdelta)
        && scale == tp.gesture.prev_scale
        && angle_delta == 0.0
    {
        return;
    }

    let unaccel = tp_filter_motion_unaccelerated(tp, &fdelta, time);
    tp_notify_pinch(
        tp,
        time,
        LibinputEventType::GesturePinchUpdate,
        tp.gesture.finger_count,
        &delta,
        &unaccel,
        scale,
        angle_delta,
    );

    tp.gesture.prev_scale = scale;
}

fn tp_gesture_handle_state_3fg_drag_start(tp: &mut Tp, time: Usec) {
    tp_evdev_pointer_notify_button(
        tp,
        time,
        evdev_usage_from(EVDEV_BTN_LEFT),
        LibinputButtonState::Pressed,
    );
    // FIXME: immediately send a motion event?
    tp.gesture.state = TpGestureState::ThreeFgDrag;
}

fn tp_gesture_handle_state_3fg_drag(tp: &mut Tp, time: Usec) {
    if tp.queued & TOUCHPAD_EVENT_MOTION != 0 {
        tp_gesture_post_pointer_motion(tp, time);
    }
}

fn tp_gesture_handle_state_3fg_drag_released(tp: &mut Tp, time: Usec, _ignore_motion: bool) {
    tp_gesture_detect_motion_gestures(tp, time);
}

fn tp_gesture_handle_state_3fg_drag_or_swipe(tp: &mut Tp, time: Usec) {
    let raw = tp_get_average_touches_delta(tp);
    let delta = tp_filter_motion(tp, &raw, time);

    if !normalized_is_zero(delta) || !device_float_is_zero(raw) {
        let unaccel = tp_filter_motion_unaccelerated(tp, &raw, time);
        tp_notify_swipe(
            tp,
            time,
            LibinputEventType::GestureSwipeUpdate,
            tp.gesture.finger_count,
            &delta,
            &unaccel,
        );
    }
}

fn tp_gesture_handle_state_3fg_drag_or_swipe_start(tp: &mut Tp, time: Usec) {
    let zero = NormalizedCoords { x: 0.0, y: 0.0 };
    tp_notify_swipe(
        tp,
        time,
        LibinputEventType::GestureSwipeBegin,
        tp.gesture.finger_count,
        &zero,
        &zero,
    );
    tp.gesture.state = TpGestureState::ThreeFgDragOrSwipe;
    tp_gesture_set_3fg_drag_3fg_or_swipe_timer(tp, time);
}

fn tp_gesture_handle_state(tp: &mut Tp, time: Usec, ignore_motion: bool) {
    use TpGestureState as S;

    let oldstate = tp.gesture.state;
    let mut transitions = [S::None; 18];
    let mut transition_state = 0usize;

    // REMEMBER_TRANSITION
    let remember = |transitions: &mut [S; 18], ts: &mut usize, state: S| {
        if transitions[*ts] != state {
            *ts += 1;
            assert!(*ts < transitions.len());
            transitions[*ts] = state;
        }
    };

    transitions[transition_state] = tp.gesture.state;
    if tp.gesture.state == S::None {
        tp_gesture_handle_state_none(tp, time);
        remember(&mut transitions, &mut transition_state, tp.gesture.state);
    }
    if tp.gesture.state == S::Unknown {
        tp_gesture_handle_state_unknown(tp, time, ignore_motion);
        remember(&mut transitions, &mut transition_state, tp.gesture.state);
    }
    if tp.gesture.state == S::Hold {
        tp_gesture_handle_state_hold(tp, time, ignore_motion);
        remember(&mut transitions, &mut transition_state, tp.gesture.state);
    }
    if tp.gesture.state == S::PointerMotion {
        tp_gesture_handle_state_pointer_motion(tp, time);
        remember(&mut transitions, &mut transition_state, tp.gesture.state);
    }
    if tp.gesture.state == S::HoldAndMotion {
        tp_gesture_handle_state_hold_and_pointer_motion(tp, time);
        remember(&mut transitions, &mut transition_state, tp.gesture.state);
    }
    if tp.gesture.state == S::Scroll {
        tp_gesture_handle_state_scroll(tp, time);
        remember(&mut transitions, &mut transition_state, tp.gesture.state);
    }
    if tp.gesture.state == S::ScrollStart {
        tp_gesture_handle_state_scroll_start(tp, time);
        remember(&mut transitions, &mut transition_state, tp.gesture.state);
    }
    if tp.gesture.state == S::Swipe {
        tp_gesture_handle_state_swipe(tp, time);
        remember(&mut transitions, &mut transition_state, tp.gesture.state);
    }
    if tp.gesture.state == S::SwipeStart {
        tp_gesture_handle_state_swipe_start(tp, time);
        remember(&mut transitions, &mut transition_state, tp.gesture.state);
    }
    if tp.gesture.state == S::Pinch {
        tp_gesture_handle_state_pinch(tp, time);
        remember(&mut transitions, &mut transition_state, tp.gesture.state);
    }
    if tp.gesture.state == S::PinchStart {
        tp_gesture_handle_state_pinch_start(tp, time);
        remember(&mut transitions, &mut transition_state, tp.gesture.state);
    }
    if tp.gesture.state == S::ThreeFgDrag {
        tp_gesture_handle_state_3fg_drag(tp, time);
        remember(&mut transitions, &mut transition_state, tp.gesture.state);
    }
    if tp.gesture.state == S::ThreeFgDragStart {
        tp_gesture_handle_state_3fg_drag_start(tp, time);
        remember(&mut transitions, &mut transition_state, tp.gesture.state);
    }
    if tp.gesture.state == S::ThreeFgDragReleased {
        tp_gesture_handle_state_3fg_drag_released(tp, time, ignore_motion);
        remember(&mut transitions, &mut transition_state, tp.gesture.state);
    }
    if tp.gesture.state == S::ThreeFgDragOrSwipe {
        tp_gesture_handle_state_3fg_drag_or_swipe(tp, time);
        remember(&mut transitions, &mut transition_state, tp.gesture.state);
    }
    if tp.gesture.state == S::ThreeFgDragOrSwipeStart {
        tp_gesture_handle_state_3fg_drag_or_swipe_start(tp, time);
        remember(&mut transitions, &mut transition_state, tp.gesture.state);
    }

    if oldstate != tp.gesture.state {
        let mut states: Vec<&str> = vec![gesture_state_to_str(oldstate)];
        for s in &transitions[1..transition_state] {
            states.push(gesture_state_to_str(*s));
        }
        states.push(gesture_state_to_str(tp.gesture.state));
        let str = states.join(" → ");
        tp_log_debug!(
            tp,
            "gesture: [{}fg] state {}\n",
            tp.gesture.finger_count as i32,
            str
        );
    }
}

fn tp_gesture_thumb_moved(tp: &Tp) -> bool {
    let Some(thumb) = tp_thumb_get_touch(tp) else {
        return false;
    };

    if !tp_touch_active_for_gesture(tp, &tp.touches[thumb]) {
        return false;
    }

    let thumb_moved = tp_gesture_mm_moved(tp, thumb);
    let thumb_mm = thumb_moved.x.hypot(thumb_moved.y);
    thumb_mm >= PINCH_DISAMBIGUATION_MOVE_THRESHOLD
}

pub fn tp_gesture_post_events(tp: &mut Tp, time: Usec, ignore_motion: bool) {
    if tp.gesture.finger_count == 0 {
        return;
    }

    // When tap-and-dragging, force 1fg mode. On clickpads, if the
    // physical button is down, don't allow gestures unless the button
    // is held down by a *thumb*, specifically.
    if tp_tap_dragging(tp)
        || (tp.buttons.is_clickpad
            && tp.buttons.state != 0
            && tp.thumb.state == TpThumbState::Finger)
    {
        if tp.gesture.state != TpGestureState::PointerMotion {
            tp_gesture_cancel(tp, time);
            tp_gesture_handle_event(tp, GestureEvent::PointerMotionStart, time);
        }
        tp.gesture.finger_count = 1;
        tp.gesture.finger_count_pending = 0;
    }

    // Don't send events when we're unsure in which mode we are
    if tp.gesture.finger_count_pending != 0 {
        return;
    }

    // When pinching, the thumb tends to move slower than the finger,
    // so we may suppress it too early. Give it some time to move.
    if usec_cmp(
        time,
        usec_add(tp.gesture.initial_time, DEFAULT_GESTURE_PINCH_TIMEOUT),
    ) < 0
        && tp_gesture_thumb_moved(tp)
    {
        tp_thumb_reset(tp);
    }

    if tp.gesture.finger_count <= 4 {
        tp_gesture_handle_state(tp, time, ignore_motion);
    }
}

pub fn tp_gesture_stop_twofinger_scroll(tp: &mut Tp, time: Usec) {
    if tp.scroll.method != LibinputConfigScrollMethod::TwoFg {
        return;
    }

    tp_evdev_stop_scroll(tp, time, LibinputPointerAxisSource::Finger);
}

fn tp_gesture_end(tp: &mut Tp, time: Usec, cancelled: GestureCancelled) {
    use TpGestureState as S;
    match tp.gesture.state {
        S::None
        | S::Unknown
        | S::ScrollStart
        | S::PinchStart
        | S::SwipeStart
        | S::ThreeFgDragStart
        | S::ThreeFgDragOrSwipeStart => {
            tp_gesture_handle_event(tp, GestureEvent::Reset, time);
        }
        S::Hold
        | S::HoldAndMotion
        | S::PointerMotion
        | S::Scroll
        | S::Pinch
        | S::Swipe
        | S::ThreeFgDrag
        | S::ThreeFgDragReleased
        | S::ThreeFgDragOrSwipe => match cancelled {
            GestureCancelled::CancelGesture => {
                tp_gesture_handle_event(tp, GestureEvent::Cancel, time);
            }
            GestureCancelled::EndGesture => {
                tp_gesture_handle_event(tp, GestureEvent::End, time);
            }
        },
    }
}

pub fn tp_gesture_cancel(tp: &mut Tp, time: Usec) {
    tp_gesture_end(tp, time, GestureCancelled::CancelGesture);
}

pub fn tp_gesture_cancel_motion_gestures(tp: &mut Tp, time: Usec) {
    use TpGestureState as S;
    match tp.gesture.state {
        S::None
        | S::Unknown
        | S::ScrollStart
        | S::PinchStart
        | S::SwipeStart
        | S::ThreeFgDragStart => {}
        S::Hold => {}
        S::HoldAndMotion | S::PointerMotion | S::Scroll | S::Pinch | S::Swipe => {
            tp_log_debug!(tp, "Cancelling motion gestures\n");
            tp_gesture_cancel(tp, time);
        }
        S::ThreeFgDrag => {}
        S::ThreeFgDragReleased => {}
        S::ThreeFgDragOrSwipe | S::ThreeFgDragOrSwipeStart => {
            tp_log_debug!(tp, "Cancelling motion gestures\n");
            tp_gesture_cancel(tp, time);
        }
    }
}

pub fn tp_gesture_stop(tp: &mut Tp, time: Usec) {
    tp_gesture_end(tp, time, GestureCancelled::EndGesture);
}

fn tp_gesture_finger_count_switch_timeout(tp: &mut Tp, now: Usec) {
    if tp.gesture.finger_count_pending == 0 {
        return;
    }

    tp_gesture_handle_event(tp, GestureEvent::FingerSwitchTimeout, now);
    tp.gesture.finger_count = tp.gesture.finger_count_pending;
    tp.gesture.finger_count_pending = 0;
}

fn tp_gesture_debounce_finger_changes(tp: &Tp) -> bool {
    use TpGestureState as S;
    match tp.gesture.state {
        S::None
        | S::Unknown
        | S::ScrollStart
        | S::PinchStart
        | S::SwipeStart
        | S::PointerMotion => false,
        S::Hold
        | S::HoldAndMotion
        | S::Scroll
        | S::Pinch
        | S::Swipe
        | S::ThreeFgDragStart
        | S::ThreeFgDragReleased
        | S::ThreeFgDrag
        | S::ThreeFgDragOrSwipe
        | S::ThreeFgDragOrSwipeStart => true,
    }
}

pub fn tp_gesture_update_finger_state(tp: &mut Tp, time: Usec) {
    let active_touches = tp
        .touches
        .iter()
        .filter(|t| tp_touch_active_for_gesture(tp, t))
        .count() as u32;

    if active_touches != tp.gesture.finger_count {
        // If all fingers are lifted immediately end the gesture
        if active_touches == 0 {
            tp_gesture_stop(tp, time);
            tp.gesture.finger_count = 0;
            tp.gesture.finger_count_pending = 0;
            // Immediately switch to new mode to avoid initial latency
        } else if !tp_gesture_debounce_finger_changes(tp) {
            tp.gesture.finger_count = active_touches;
            tp.gesture.finger_count_pending = 0;
            // If in UNKNOWN or POINTER_MOTION state, go back to
            // NONE to re-evaluate leftmost and rightmost touches
            if tp.gesture.state == TpGestureState::Unknown
                || tp.gesture.state == TpGestureState::PointerMotion
            {
                tp_gesture_handle_event(tp, GestureEvent::Reset, time);
            }
            // Else debounce finger changes
        } else if active_touches != tp.gesture.finger_count_pending {
            tp.gesture.finger_count_pending = active_touches;
            tp_timer_set(
                &tp.gesture.finger_count_switch_timer,
                usec_add(time, DEFAULT_GESTURE_SWITCH_TIMEOUT),
            );
        }
    } else {
        tp.gesture.finger_count_pending = 0;
    }
}

fn tp_gesture_are_gestures_enabled(tp: &Tp) -> bool {
    !tp.semi_mt && tp.num_slots > 1
}

/// The touchpad's `struct libinput_device_config_gesture` (`tp->gesture.config`).
pub struct TpGestureConfig {
    pub tp: Wp<TpDispatch>,
}

impl ConfigGesture for TpGestureConfig {
    /// `tp_gesture_set_hold_enabled`
    fn set_hold_enabled(
        &self,
        _device: &EvdevDevice,
        enabled: LibinputConfigHoldState,
    ) -> LibinputConfigStatus {
        let d = self.tp.pin();
        let mut tp = d.tp.borrow_mut();

        if !tp_gesture_are_gestures_enabled(&tp) {
            return LibinputConfigStatus::Unsupported;
        }

        tp.gesture.hold_enabled = enabled == LibinputConfigHoldState::Enabled;

        LibinputConfigStatus::Success
    }

    /// `tp_gesture_is_hold_enabled`
    fn get_hold_enabled(&self, _device: &EvdevDevice) -> LibinputConfigHoldState {
        let d = self.tp.pin();
        let tp = d.tp.borrow();

        if tp.gesture.hold_enabled {
            LibinputConfigHoldState::Enabled
        } else {
            LibinputConfigHoldState::Disabled
        }
    }

    /// `tp_gesture_get_hold_default`
    fn get_hold_default(&self, _device: &EvdevDevice) -> LibinputConfigHoldState {
        let d = self.tp.pin();
        let tp = d.tp.borrow();

        if tp_gesture_are_gestures_enabled(&tp) {
            LibinputConfigHoldState::Enabled
        } else {
            LibinputConfigHoldState::Disabled
        }
    }
}

/// `tp_3fg_drag_count` on the touchpad state.
fn tp_3fg_drag_count(tp: &Tp) -> i32 {
    // If we can't to gestures we can't do 3fg drag
    if !tp_gesture_are_gestures_enabled(tp) {
        return 0;
    }

    // For now return the number of MT slots until we need to figure out
    // if we can implement this on a 2-finger BTN_TOOL_TRIPLETAP device
    tp.num_slots as i32
}

fn tp_3fg_drag_default(_tp: &Tp) -> LibinputConfig3fgDragState {
    LibinputConfig3fgDragState::Disabled
}

/// The touchpad's `struct libinput_device_config_3fg_drag` (`tp->drag_3fg.config`).
pub struct Tp3fgDragConfig {
    pub tp: Wp<TpDispatch>,
}

impl Config3fgDrag for Tp3fgDragConfig {
    /// `tp_3fg_drag_count`
    fn count(&self, _device: &EvdevDevice) -> i32 {
        let d = self.tp.pin();
        let tp = d.tp.borrow();
        tp_3fg_drag_count(&tp)
    }

    /// `tp_3fg_drag_set_enabled`
    fn set_enabled(
        &self,
        _device: &EvdevDevice,
        enabled: LibinputConfig3fgDragState,
    ) -> LibinputConfigStatus {
        let d = self.tp.pin();
        let mut tp = d.tp.borrow_mut();

        if tp_3fg_drag_count(&tp) < 3 {
            return LibinputConfigStatus::Unsupported;
        }

        match enabled {
            LibinputConfig3fgDragState::Disabled => tp.drag_3fg.want_nfingers = 0,
            LibinputConfig3fgDragState::Enabled3fg => tp.drag_3fg.want_nfingers = 3,
            LibinputConfig3fgDragState::Enabled4fg => tp.drag_3fg.want_nfingers = 4,
        }

        tp_3fg_drag_apply_config(&mut tp);

        LibinputConfigStatus::Success
    }

    /// `tp_3fg_drag_get_enabled`
    fn get_enabled(&self, _device: &EvdevDevice) -> LibinputConfig3fgDragState {
        let d = self.tp.pin();
        let tp = d.tp.borrow();

        match tp.drag_3fg.want_nfingers {
            3 => LibinputConfig3fgDragState::Enabled3fg,
            4 => LibinputConfig3fgDragState::Enabled4fg,
            _ => LibinputConfig3fgDragState::Disabled,
        }
    }

    /// `tp_3fg_drag_get_default_enabled`
    fn get_default(&self, _device: &EvdevDevice) -> LibinputConfig3fgDragState {
        let d = self.tp.pin();
        let tp = d.tp.borrow();

        tp_3fg_drag_default(&tp)
    }
}

/// `tp_3fg_drag_apply_config`.
/// PORT: takes the touchpad state instead of the `struct evdev_device` whose dispatch it is.
pub fn tp_3fg_drag_apply_config(tp: &mut Tp) {
    if tp.drag_3fg.want_nfingers == tp.drag_3fg.nfingers {
        return;
    }

    if tp.nfingers_down != 0 {
        return;
    }

    tp.drag_3fg.nfingers = tp.drag_3fg.want_nfingers;

    tp_log_debug!(
        tp,
        "touchpad-3fg-drag: drag is now for {} fingers\n",
        tp.drag_3fg.nfingers
    );
}

pub fn tp_init_gesture(tp: &mut Tp) {
    // PORT: the config tables are objects holding a weak handle to the dispatch; a bare `Tp`
    // PORT: without a device (unit tests) has nowhere to register them.
    if let Some(device) = tp.device.try_pin() {
        device
            .base
            .config
            .gesture
            .set(Some(Rc::new(TpGestureConfig {
                tp: tp.self_.clone(),
            })));
        device
            .base
            .config
            .drag_3fg
            .set(Some(Rc::new(Tp3fgDragConfig {
                tp: tp.self_.clone(),
            })));
    }

    match tp_3fg_drag_default(tp) {
        LibinputConfig3fgDragState::Disabled => tp.drag_3fg.nfingers = 0,
        LibinputConfig3fgDragState::Enabled3fg => tp.drag_3fg.nfingers = 3,
        LibinputConfig3fgDragState::Enabled4fg => tp.drag_3fg.nfingers = 4,
    }
    tp.drag_3fg.want_nfingers = tp.drag_3fg.nfingers;

    // two-finger scrolling is always enabled, this flag just
    // decides whether we detect pinch. semi-mt devices are too
    // unreliable to do pinch gestures.
    tp.gesture.enabled = tp_gesture_are_gestures_enabled(tp);

    tp.gesture.state = TpGestureState::None;
    tp.gesture.hold_enabled = tp_gesture_are_gestures_enabled(tp);

    tp.gesture.finger_count_switch_timer =
        tp_timer_new(tp, "gestures", tp_gesture_finger_count_switch_timeout);

    tp.gesture.hold_timer = tp_timer_new(tp, "hold", tp_gesture_hold_timeout);
    tp.gesture.drag_3fg_timer = tp_timer_new(tp, "drag_3fg", tp_gesture_3fg_drag_timeout);
    tp.gesture.drag_3fg_or_swipe_timer =
        tp_timer_new(tp, "drag_or_swipe", tp_gesture_3fg_drag_or_swipe_timeout);
}

pub fn tp_remove_gesture(tp: &mut Tp) {
    tp_timer_cancel(&tp.gesture.finger_count_switch_timer);
    tp_timer_cancel(&tp.gesture.hold_timer);
    tp_timer_cancel(&tp.gesture.drag_3fg_timer);
    tp_timer_cancel(&tp.gesture.drag_3fg_or_swipe_timer);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evdev_frame::*;
    use crate::evdev_mt_touchpad::test_support::*;

    use TpGestureState as S;

    /// A bare touchpad with `num_slots` slots (`tp_new_for_test` runs `tp_init_gesture`).
    fn gesture_tp(num_slots: u32) -> Tp {
        tp_new_for_test(num_slots, 5)
    }

    /// The BTN_TOOL_* state for `nfingers` fingers on the touchpad.
    fn tool_events(nfingers: usize) -> Vec<(u32, i32)> {
        vec![
            (EVDEV_BTN_TOUCH, (nfingers > 0) as i32),
            (EVDEV_BTN_TOOL_FINGER, (nfingers == 1) as i32),
            (EVDEV_BTN_TOOL_DOUBLETAP, (nfingers == 2) as i32),
            (EVDEV_BTN_TOOL_TRIPLETAP, (nfingers == 3) as i32),
            (EVDEV_BTN_TOOL_QUADTAP, (nfingers == 4) as i32),
        ]
    }

    /// Puts down one finger per `(slot, x, y)`, one frame each.
    fn fingers_down(tp: &mut Tp, fingers: &[(i32, i32, i32)], time: &mut u64) {
        for (n, &(slot, x, y)) in fingers.iter().enumerate() {
            let mut ev = vec![
                (EVDEV_ABS_MT_SLOT, slot),
                (EVDEV_ABS_MT_TRACKING_ID, slot + 1),
                (EVDEV_ABS_MT_POSITION_X, x),
                (EVDEV_ABS_MT_POSITION_Y, y),
            ];
            ev.extend(tool_events(n + 1));
            frame(tp, &ev, ms(*time));
            *time += 5;
        }
    }

    /// Moves every finger in `fingers` by `(dx, dy)` per frame for `steps` frames, 10ms apart.
    fn fingers_move(
        tp: &mut Tp,
        fingers: &mut [(i32, i32, i32)],
        dx: &[(i32, i32)],
        steps: usize,
        time: &mut u64,
    ) {
        for _ in 0..steps {
            let mut ev = Vec::new();
            for (f, d) in fingers.iter_mut().zip(dx) {
                f.1 += d.0;
                f.2 += d.1;
                ev.push((EVDEV_ABS_MT_SLOT, f.0));
                ev.push((EVDEV_ABS_MT_POSITION_X, f.1));
                ev.push((EVDEV_ABS_MT_POSITION_Y, f.2));
            }
            frame(tp, &ev, ms(*time));
            *time += 10;
        }
    }

    /// Lifts every finger in `fingers`, last one first, one frame each.
    fn fingers_up(tp: &mut Tp, fingers: &[(i32, i32, i32)], time: &mut u64) {
        for n in (0..fingers.len()).rev() {
            let mut ev = vec![
                (EVDEV_ABS_MT_SLOT, fingers[n].0),
                (EVDEV_ABS_MT_TRACKING_ID, -1),
            ];
            ev.extend(tool_events(n));
            frame(tp, &ev, ms(*time));
            *time += 5;
        }
    }

    #[test]
    fn gesture_state_names_cover_every_state() {
        let states = [
            S::None,
            S::Unknown,
            S::Hold,
            S::HoldAndMotion,
            S::PointerMotion,
            S::ScrollStart,
            S::Scroll,
            S::PinchStart,
            S::Pinch,
            S::SwipeStart,
            S::Swipe,
            S::ThreeFgDragOrSwipeStart,
            S::ThreeFgDragOrSwipe,
            S::ThreeFgDragStart,
            S::ThreeFgDrag,
            S::ThreeFgDragReleased,
        ];
        let names: std::collections::HashSet<_> =
            states.iter().map(|s| gesture_state_to_str(*s)).collect();
        assert_eq!(names.len(), states.len());
        assert!(names.iter().all(|n| n.starts_with("GESTURE_STATE_")));
        assert_eq!(
            gesture_event_to_str(GestureEvent::ThreeFgDragReleaseTimeout),
            "GESTURE_EVENT_3FG_DRAG_RELEASE_TIMEOUT"
        );
    }

    #[test]
    fn gesture_same_directions_matches_neighbors() {
        // N (bit 0) and NE (bit 1) are neighbors, as are N (bit 0) and NW (bit 7)
        assert!(tp_gesture_same_directions(0x01, 0x02));
        assert!(tp_gesture_same_directions(0x80, 0x01));
        assert!(tp_gesture_same_directions(0x01, 0x80));
        // N and S are opposite
        assert!(!tp_gesture_same_directions(0x01, 0x10));
    }

    #[test]
    fn gesture_init_defaults() {
        let tp = gesture_tp(2);
        assert!(tp.gesture.enabled);
        assert!(tp.gesture.hold_enabled);
        assert_eq!(tp.drag_3fg.nfingers, 0);
        assert_eq!(tp.drag_3fg.want_nfingers, 0);
        assert_eq!(tp.gesture.state, S::None);
        assert_eq!(tp_3fg_drag_count(&tp), 2);

        let mut tp = gesture_tp(2);
        tp.semi_mt = true;
        assert_eq!(tp_3fg_drag_count(&tp), 0);
        tp_init_gesture(&mut tp);
        assert!(!tp.gesture.enabled);
        assert!(!tp.gesture.hold_enabled);
    }

    #[test]
    fn gesture_one_finger_unknown_then_pointer_motion() {
        let mut tp = gesture_tp(2);
        let mut time = 10;
        let mut fingers = [(0, 1000, 1000)];
        fingers_down(&mut tp, &fingers, &mut time);
        assert_eq!(tp.gesture.finger_count, 1);
        assert_eq!(tp.gesture.state, S::Unknown);
        assert_eq!(tp.gesture.touches[0], Some(0));

        fingers_move(&mut tp, &mut fingers, &[(40, 0)], 3, &mut time);
        assert_eq!(tp.gesture.state, S::PointerMotion);

        fingers_up(&mut tp, &fingers, &mut time);
        assert_eq!(tp.gesture.finger_count, 0);
        assert_eq!(tp.gesture.state, S::None);
    }

    #[test]
    fn gesture_hold_timeout_begins_and_lift_ends_hold() {
        let mut tp = gesture_tp(2);
        tp.tap.enabled = false;
        let mut time = 10;
        let fingers = [(0, 1000, 1000)];
        fingers_down(&mut tp, &fingers, &mut time);
        assert_eq!(tp.gesture.state, S::Unknown);

        tp_gesture_hold_timeout(&mut tp, ms(time));
        assert_eq!(tp.gesture.state, S::Hold);

        fingers_up(&mut tp, &fingers, &mut time);
        assert_eq!(tp.gesture.state, S::None);
    }

    #[test]
    fn gesture_hold_then_small_motion_is_hold_and_motion() {
        let mut tp = gesture_tp(2);
        tp.tap.enabled = false;
        let mut time = 10;
        let mut fingers = [(0, 1000, 1000)];
        fingers_down(&mut tp, &fingers, &mut time);
        tp_gesture_hold_timeout(&mut tp, ms(time));
        assert_eq!(tp.gesture.state, S::Hold);

        // 3 units at 40 units/mm stays below HOLD_AND_MOTION_THRESHOLD (the first motion frame
        // after the touch begins only fills the motion history)
        fingers_move(&mut tp, &mut fingers, &[(1, 0)], 3, &mut time);
        assert_eq!(tp.gesture.state, S::HoldAndMotion);

        // Moving past the threshold cancels the hold and continues as pointer motion
        fingers_move(&mut tp, &mut fingers, &[(80, 0)], 2, &mut time);
        assert_eq!(tp.gesture.state, S::PointerMotion);
    }

    #[test]
    fn gesture_pointer_motion_hold_timeout_without_motion_is_hold_and_motion() {
        let mut tp = gesture_tp(2);
        let mut time = 10;
        let fingers = [(0, 1000, 1000)];
        fingers_down(&mut tp, &fingers, &mut time);
        tp_gesture_handle_event(&mut tp, GestureEvent::PointerMotionStart, ms(time));
        assert_eq!(tp.gesture.state, S::PointerMotion);
        tp_gesture_handle_event(&mut tp, GestureEvent::HoldTimeout, ms(time));
        assert_eq!(tp.gesture.state, S::HoldAndMotion);
    }

    #[test]
    fn gesture_tap_timeout_respects_quick_hold_and_hold_enabled() {
        let mut tp = gesture_tp(3);
        let mut time = 10;
        let fingers = [(0, 1000, 1000), (1, 2000, 1000), (2, 3000, 1000)];
        fingers_down(&mut tp, &fingers, &mut time);
        assert_eq!(tp.gesture.finger_count, 3);
        assert_eq!(tp.gesture.state, S::Unknown);

        tp.gesture.hold_enabled = false;
        tp_gesture_tap_timeout(&mut tp, ms(time));
        assert_eq!(tp.gesture.state, S::Unknown);

        tp.gesture.hold_enabled = true;
        tp_gesture_tap_timeout(&mut tp, ms(time));
        assert_eq!(tp.gesture.state, S::Hold);

        // 1 and 2 finger holds are quick holds driven only by the hold timer
        let mut tp = gesture_tp(2);
        let fingers = [(0, 1000, 1000)];
        fingers_down(&mut tp, &fingers, &mut time);
        tp_gesture_tap_timeout(&mut tp, ms(time));
        assert_eq!(tp.gesture.state, S::Unknown);
    }

    #[test]
    fn gesture_two_finger_scroll() {
        let mut tp = gesture_tp(2);
        tp.tap.enabled = false;
        let mut time = 10;
        let mut fingers = [(0, 1500, 1000), (1, 2500, 1000)];
        fingers_down(&mut tp, &fingers, &mut time);
        assert_eq!(tp.gesture.finger_count, 2);
        assert_eq!(tp.gesture.state, S::Unknown);
        assert_eq!(tp.gesture.touches, [Some(0), Some(1)]);

        fingers_move(&mut tp, &mut fingers, &[(0, 30), (0, 30)], 6, &mut time);
        assert_eq!(tp.gesture.state, S::Scroll);
        assert!(tp.scroll.active.v || tp.scroll.duration.v.gt_u64(0));

        fingers_up(&mut tp, &fingers, &mut time);
        assert_eq!(tp.gesture.state, S::None);
    }

    #[test]
    fn gesture_two_finger_scroll_without_2fg_method_stays_in_scroll_start() {
        let mut tp = gesture_tp(2);
        tp.tap.enabled = false;
        tp.scroll.method = LibinputConfigScrollMethod::Edge;
        let mut time = 10;
        let mut fingers = [(0, 1500, 1000), (1, 2500, 1000)];
        fingers_down(&mut tp, &fingers, &mut time);
        // edge scrolling owns the touches in the edge zone only; these are in the main area
        fingers_move(&mut tp, &mut fingers, &[(0, 30), (0, 30)], 6, &mut time);
        assert_eq!(tp.gesture.state, S::ScrollStart);
    }

    #[test]
    fn gesture_two_finger_pinch() {
        let mut tp = gesture_tp(2);
        tp.tap.enabled = false;
        let mut time = 10;
        let mut fingers = [(0, 1500, 1500), (1, 2500, 1500)];
        fingers_down(&mut tp, &fingers, &mut time);

        fingers_move(&mut tp, &mut fingers, &[(-30, 0), (30, 0)], 6, &mut time);
        assert_eq!(tp.gesture.state, S::Pinch);
        assert!(tp.gesture.prev_scale > 1.0);

        tp_gesture_cancel(&mut tp, ms(time));
        assert_eq!(tp.gesture.state, S::None);
    }

    #[test]
    fn gesture_three_finger_swipe() {
        let mut tp = gesture_tp(3);
        tp.tap.enabled = false;
        let mut time = 10;
        let mut fingers = [(0, 1000, 1000), (1, 2000, 1000), (2, 3000, 1000)];
        fingers_down(&mut tp, &fingers, &mut time);
        assert_eq!(tp.gesture.finger_count, 3);
        assert_eq!(tp.gesture.touches, [Some(0), Some(2)]);

        fingers_move(
            &mut tp,
            &mut fingers,
            &[(0, 40), (0, 40), (0, 40)],
            6,
            &mut time,
        );
        assert_eq!(tp.gesture.state, S::Swipe);

        fingers_up(&mut tp, &fingers, &mut time);
        assert_eq!(tp.gesture.state, S::None);
    }

    #[test]
    fn gesture_four_finger_swipe_on_three_slots() {
        let mut tp = gesture_tp(3);
        tp.tap.enabled = false;
        let mut time = 10;
        let mut fingers = [(0, 1000, 1000), (1, 2000, 1000), (2, 3000, 1000)];
        fingers_down(&mut tp, &fingers, &mut time);
        // a fourth finger only shows up as BTN_TOOL_QUADTAP
        frame(&mut tp, &tool_events(4), ms(time));
        time += 5;
        assert_eq!(tp.gesture.finger_count, 4);

        fingers_move(
            &mut tp,
            &mut fingers,
            &[(0, 40), (0, 40), (0, 40)],
            3,
            &mut time,
        );
        assert_eq!(tp.gesture.state, S::Swipe);
    }

    #[test]
    fn gesture_finger_switch_timeout_cancels_scroll() {
        let mut tp = gesture_tp(3);
        tp.tap.enabled = false;
        let mut time = 10;
        let mut fingers = [(0, 1500, 1000), (1, 2500, 1000)];
        fingers_down(&mut tp, &fingers, &mut time);
        fingers_move(&mut tp, &mut fingers, &[(0, 30), (0, 30)], 6, &mut time);
        assert_eq!(tp.gesture.state, S::Scroll);

        // A third finger in SCROLL is debounced
        let ev = [
            (EVDEV_ABS_MT_SLOT, 2),
            (EVDEV_ABS_MT_TRACKING_ID, 3),
            (EVDEV_ABS_MT_POSITION_X, 2000),
            (EVDEV_ABS_MT_POSITION_Y, 2000),
            (EVDEV_BTN_TOOL_DOUBLETAP, 0),
            (EVDEV_BTN_TOOL_TRIPLETAP, 1),
        ];
        frame(&mut tp, &ev, ms(time));
        assert_eq!(tp.gesture.finger_count, 2);
        assert_eq!(tp.gesture.finger_count_pending, 3);
        assert_eq!(tp.gesture.state, S::Scroll);

        tp_gesture_finger_count_switch_timeout(&mut tp, ms(time + 100));
        assert_eq!(tp.gesture.state, S::None);
        assert_eq!(tp.gesture.finger_count, 3);
        assert_eq!(tp.gesture.finger_count_pending, 0);
    }

    #[test]
    fn gesture_3fg_drag_without_motion_becomes_drag() {
        let mut tp = gesture_tp(3);
        tp.tap.enabled = false;
        tp.drag_3fg.nfingers = 3;
        let mut time = 10;
        let mut fingers = [(0, 1000, 1000), (1, 1400, 1000), (2, 1800, 1000)];
        fingers_down(&mut tp, &fingers, &mut time);
        assert_eq!(tp.gesture.finger_count, 3);
        // FINGER_DETECTED with 3fg drag and tapping disabled goes straight to drag-or-swipe
        assert_eq!(tp.gesture.state, S::ThreeFgDragOrSwipe);

        tp_gesture_3fg_drag_or_swipe_timeout(&mut tp, ms(time));
        assert_eq!(tp.gesture.state, S::ThreeFgDragStart);

        fingers_move(
            &mut tp,
            &mut fingers,
            &[(10, 0), (10, 0), (10, 0)],
            1,
            &mut time,
        );
        assert_eq!(tp.gesture.state, S::ThreeFgDrag);

        // Lifting all fingers keeps the drag alive until the release timeout
        fingers_up(&mut tp, &fingers, &mut time);
        assert_eq!(tp.gesture.state, S::ThreeFgDragReleased);
        assert_eq!(tp.gesture.drag_3fg_release_time, ms(time - 5));

        tp_gesture_3fg_drag_timeout(&mut tp, ms(time + 700));
        assert_eq!(tp.gesture.state, S::None);
    }

    #[test]
    fn gesture_3fg_drag_or_swipe_with_motion_becomes_swipe() {
        let mut tp = gesture_tp(3);
        tp.tap.enabled = false;
        tp.drag_3fg.nfingers = 3;
        let mut time = 10;
        let mut fingers = [(0, 1000, 1000), (1, 1400, 1000), (2, 1800, 1000)];
        fingers_down(&mut tp, &fingers, &mut time);
        assert_eq!(tp.gesture.state, S::ThreeFgDragOrSwipe);

        // 6mm average movement exceeds DRAG_3FG_OR_SWIPE_MOVE_THRESHOLD
        fingers_move(
            &mut tp,
            &mut fingers,
            &[(0, 60), (0, 60), (0, 60)],
            4,
            &mut time,
        );
        tp_gesture_3fg_drag_or_swipe_timeout(&mut tp, ms(time));
        assert_eq!(tp.gesture.state, S::Swipe);

        tp_gesture_stop(&mut tp, ms(time));
        assert_eq!(tp.gesture.state, S::None);
    }

    #[test]
    fn gesture_3fg_drag_released_resumes_on_finger_switch() {
        let mut tp = gesture_tp(3);
        tp.gesture.finger_count = 3;
        tp.drag_3fg.nfingers = 3;
        tp.gesture.state = S::ThreeFgDragReleased;
        tp.gesture.finger_count_pending = 2;
        tp_gesture_handle_event(&mut tp, GestureEvent::FingerSwitchTimeout, ms(10));
        assert_eq!(tp.gesture.state, S::ThreeFgDragReleased);
        tp.gesture.finger_count_pending = 3;
        tp_gesture_handle_event(&mut tp, GestureEvent::FingerSwitchTimeout, ms(20));
        assert_eq!(tp.gesture.state, S::ThreeFgDrag);

        // A cancelled drag releases the button and resets
        tp_gesture_cancel(&mut tp, ms(30));
        assert_eq!(tp.gesture.state, S::None);

        // Pointer motion and scrolling leave the released drag
        tp.gesture.state = S::ThreeFgDragReleased;
        tp_gesture_handle_event(&mut tp, GestureEvent::PointerMotionStart, ms(40));
        assert_eq!(tp.gesture.state, S::PointerMotion);
        tp.gesture.state = S::ThreeFgDragReleased;
        tp_gesture_handle_event(&mut tp, GestureEvent::ScrollStart, ms(50));
        assert_eq!(tp.gesture.state, S::ScrollStart);
        tp.gesture.state = S::ThreeFgDragReleased;
        tp_gesture_handle_event(&mut tp, GestureEvent::SwipeStart, ms(60));
        assert_eq!(tp.gesture.state, S::ThreeFgDrag);
    }

    #[test]
    fn gesture_3fg_drag_finger_switch_below_two_releases() {
        let mut tp = gesture_tp(3);
        tp.gesture.state = S::ThreeFgDrag;
        tp.gesture.finger_count_pending = 2;
        tp_gesture_handle_event(&mut tp, GestureEvent::FingerSwitchTimeout, ms(10));
        assert_eq!(tp.gesture.state, S::ThreeFgDrag);
        tp.gesture.finger_count_pending = 1;
        tp_gesture_handle_event(&mut tp, GestureEvent::FingerSwitchTimeout, ms(20));
        assert_eq!(tp.gesture.state, S::None);
    }

    #[test]
    fn gesture_invalid_events_keep_state() {
        let mut tp = gesture_tp(2);
        for state in [
            S::Hold,
            S::HoldAndMotion,
            S::Pinch,
            S::Swipe,
            S::ThreeFgDrag,
            S::ThreeFgDragReleased,
        ] {
            tp.gesture.state = state;
            tp_gesture_handle_event(&mut tp, GestureEvent::Reset, ms(10));
            assert_eq!(tp.gesture.state, state);
        }
        tp.gesture.state = S::None;
        tp_gesture_handle_event(&mut tp, GestureEvent::SwipeStart, ms(10));
        assert_eq!(tp.gesture.state, S::None);
        // RESET from the 3fg drag-or-swipe state goes back to NONE
        tp.gesture.state = S::ThreeFgDragOrSwipe;
        tp_gesture_handle_event(&mut tp, GestureEvent::Reset, ms(10));
        assert_eq!(tp.gesture.state, S::None);
    }

    #[test]
    fn gesture_end_maps_start_states_to_reset() {
        let mut tp = gesture_tp(2);
        for state in [
            S::Unknown,
            S::ScrollStart,
            S::SwipeStart,
            S::ThreeFgDragStart,
            S::ThreeFgDragOrSwipeStart,
        ] {
            tp.gesture.state = state;
            tp_gesture_stop(&mut tp, ms(10));
            assert_eq!(tp.gesture.state, S::None);
        }
        // PINCH_START ignores RESET (upstream leaves the state alone)
        tp.gesture.state = S::PinchStart;
        tp_gesture_stop(&mut tp, ms(10));
        assert_eq!(tp.gesture.state, S::PinchStart);
    }

    #[test]
    fn gesture_cancel_motion_gestures_only_cancels_motion() {
        let mut tp = gesture_tp(2);
        for (state, after) in [
            (S::Hold, S::Hold),
            (S::ThreeFgDrag, S::ThreeFgDrag),
            (S::ThreeFgDragReleased, S::ThreeFgDragReleased),
            (S::PointerMotion, S::None),
            (S::Swipe, S::None),
            (S::ThreeFgDragOrSwipe, S::None),
        ] {
            tp.gesture.state = state;
            tp_gesture_cancel_motion_gestures(&mut tp, ms(10));
            assert_eq!(tp.gesture.state, after);
        }
    }

    #[test]
    fn gesture_scroll_constraints_lock_vertical_axis() {
        let mut tp = gesture_tp(2);
        let mut time = Usec(1_000_000);
        let mut delta = NormalizedCoords { x: 0.1, y: 1.0 };
        for _ in 0..20 {
            delta = NormalizedCoords { x: 0.1, y: 1.0 };
            tp_gesture_apply_scroll_constraints(
                &mut tp,
                &DeviceFloatCoords { x: 1.0, y: 20.0 },
                &mut delta,
                time,
            );
            time = usec_add_millis(time, 10);
        }
        assert!(tp.scroll.active.v);
        assert!(!tp.scroll.active.h);
        assert_eq!(delta.x, 0.0);
        assert_eq!(delta.y, 1.0);
    }

    #[test]
    fn gesture_3fg_drag_apply_config_waits_for_lift() {
        let mut tp = gesture_tp(3);
        tp.drag_3fg.want_nfingers = 4;
        tp.nfingers_down = 1;
        tp_3fg_drag_apply_config(&mut tp);
        assert_eq!(tp.drag_3fg.nfingers, 0);
        tp.nfingers_down = 0;
        tp_3fg_drag_apply_config(&mut tp);
        assert_eq!(tp.drag_3fg.nfingers, 4);
    }
}
