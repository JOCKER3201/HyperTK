// Ported from libinput 1.31.3 (MIT):
//   src/evdev-mt-touchpad-thumb.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `struct tp_touch *` parameters are touch indices or `&TpTouch`; `UINT_MAX` is `u32::MAX`.

// Early returns, late initializations and duplicated branches mirror upstream's statements.
#![allow(
    clippy::needless_late_init,
    clippy::needless_return,
    clippy::if_same_then_else
)]

use crate::evdev_frame::*;
use crate::evdev_mt_touchpad::*;
use crate::libinput::LibinputConfigScrollMethod;
use crate::libinput_private::{DeviceCoords, PhysCoords};
use crate::quirks::{Quirk, Quirks, quirks_get_uint32};
use crate::util_time::*;

/// distance between fingers to assume it is not a scroll
const SCROLL_MM_X: f64 = 35.0;
const SCROLL_MM_Y: f64 = 25.0;
const THUMB_TIMEOUT: Usec = Usec(100 * 1000);

fn thumb_state_to_str(state: TpThumbState) -> &'static str {
    match state {
        TpThumbState::Finger => "THUMB_STATE_FINGER",
        TpThumbState::Jailed => "THUMB_STATE_JAILED",
        TpThumbState::Pinch => "THUMB_STATE_PINCH",
        TpThumbState::Suppressed => "THUMB_STATE_SUPPRESSED",
        TpThumbState::Revived => "THUMB_STATE_REVIVED",
        TpThumbState::RevivedJailed => "THUMB_STATE_REVIVED_JAILED",
        TpThumbState::Dead => "THUMB_STATE_DEAD",
    }
}

fn tp_thumb_set_state(tp: &mut Tp, t: Option<usize>, state: TpThumbState) {
    let index = t.map_or(u32::MAX, |t| tp.touches[t].index);

    if tp.thumb.state == state && tp.thumb.index == index {
        return;
    }

    tp_log_debug!(
        tp,
        "thumb: touch {}, {} → {}\n",
        index as i32,
        thumb_state_to_str(tp.thumb.state),
        thumb_state_to_str(state)
    );

    tp.thumb.state = state;
    tp.thumb.index = index;
}

pub fn tp_thumb_reset(tp: &mut Tp) {
    tp.thumb.state = TpThumbState::Finger;
    tp.thumb.index = u32::MAX;
    tp.thumb.pinch_eligible = true;
}

fn tp_thumb_lift(tp: &mut Tp) {
    tp.thumb.state = TpThumbState::Finger;
    tp.thumb.index = u32::MAX;
}

fn tp_thumb_in_exclusion_area(tp: &Tp, t: &TpTouch) -> bool {
    t.point.y > tp.thumb.lower_thumb_line && tp.scroll.method != LibinputConfigScrollMethod::Edge
}

fn tp_thumb_detect_pressure_size(tp: &Tp, t: &TpTouch) -> bool {
    let mut is_thumb = false;

    if tp.thumb.use_pressure
        && t.pressure > tp.thumb.pressure_threshold
        && tp_thumb_in_exclusion_area(tp, t)
    {
        is_thumb = true;
    }

    if tp.thumb.use_size
        && (t.major > tp.thumb.size_threshold)
        && ((t.minor as f64) < (tp.thumb.size_threshold as f64 * 0.6))
    {
        is_thumb = true;
    }

    is_thumb
}

fn tp_thumb_needs_jail(tp: &Tp, t: &TpTouch) -> bool {
    if t.point.y < tp.thumb.upper_thumb_line || tp.scroll.method == LibinputConfigScrollMethod::Edge
    {
        return false;
    }

    if !tp_thumb_in_exclusion_area(tp, t)
        && (tp.thumb.use_size || tp.thumb.use_pressure)
        && !tp_thumb_detect_pressure_size(tp, t)
    {
        return false;
    }

    if t.speed.exceeded_count >= 10 {
        return false;
    }

    true
}

pub fn tp_thumb_ignored(tp: &Tp, t: &TpTouch) -> bool {
    tp.thumb.detect_thumbs
        && tp.thumb.index == t.index
        && matches!(
            tp.thumb.state,
            TpThumbState::Jailed
                | TpThumbState::Pinch
                | TpThumbState::Suppressed
                | TpThumbState::RevivedJailed
                | TpThumbState::Dead
        )
}

pub fn tp_thumb_ignored_for_tap(tp: &Tp, t: &TpTouch) -> bool {
    tp.thumb.detect_thumbs
        && tp.thumb.index == t.index
        && matches!(
            tp.thumb.state,
            TpThumbState::Pinch | TpThumbState::Suppressed | TpThumbState::Dead
        )
}

pub fn tp_thumb_ignored_for_gesture(tp: &Tp, t: &TpTouch) -> bool {
    tp.thumb.detect_thumbs
        && tp.thumb.index == t.index
        && matches!(
            tp.thumb.state,
            TpThumbState::Jailed
                | TpThumbState::Suppressed
                | TpThumbState::RevivedJailed
                | TpThumbState::Dead
        )
}

pub fn tp_thumb_suppress(tp: &mut Tp, t: usize) {
    if tp.thumb.state == TpThumbState::Finger
        || tp.thumb.state == TpThumbState::Jailed
        || tp.thumb.state == TpThumbState::Pinch
        || tp.thumb.index != tp.touches[t].index
    {
        tp_thumb_set_state(tp, Some(t), TpThumbState::Suppressed);
        return;
    }

    tp_thumb_set_state(tp, Some(t), TpThumbState::Dead);
}

fn tp_thumb_pinch(tp: &mut Tp, t: usize) {
    if tp.thumb.state == TpThumbState::Finger
        || tp.thumb.state == TpThumbState::Jailed
        || tp.thumb.index != tp.touches[t].index
    {
        tp_thumb_set_state(tp, Some(t), TpThumbState::Pinch);
    } else if tp.thumb.state != TpThumbState::Pinch {
        tp_thumb_suppress(tp, t);
    }
}

fn tp_thumb_revive(tp: &mut Tp, t: usize) {
    if (tp.thumb.state != TpThumbState::Suppressed && tp.thumb.state != TpThumbState::Pinch)
        || (tp.thumb.index != tp.touches[t].index)
    {
        return;
    }

    if tp_thumb_needs_jail(tp, &tp.touches[t]) {
        tp_thumb_set_state(tp, Some(t), TpThumbState::RevivedJailed);
    } else {
        tp_thumb_set_state(tp, Some(t), TpThumbState::Revived);
    }
}

pub fn tp_thumb_update_touch(tp: &mut Tp, t: usize, _time: Usec) {
    if !tp.thumb.detect_thumbs {
        return;
    }

    // Once any active touch exceeds the speed threshold, don't
    // try to detect pinches until all touches lift.
    if tp.touches[t].speed.exceeded_count >= 10
        && tp.thumb.pinch_eligible
        && tp.gesture.state == TpGestureState::None
    {
        tp.thumb.pinch_eligible = false;
        if tp.thumb.state == TpThumbState::Pinch {
            if let Some(thumb) = tp.touches.iter().position(|th| th.index == tp.thumb.index) {
                tp_thumb_set_state(tp, Some(thumb), TpThumbState::Suppressed);
            }
        }
    }

    // Handle the thumb lifting off the touchpad
    if tp.touches[t].state == TouchState::End && tp.touches[t].index == tp.thumb.index {
        tp_thumb_lift(tp);
        return;
    }

    // If this touch is not the only one, thumb updates happen by context
    // instead of here
    if tp.nfingers_down > 1 {
        return;
    }

    // If we arrived here by other fingers lifting off, revive current touch
    // if appropriate
    tp_thumb_revive(tp, t);

    // First new touch below the lower_thumb_line, or below the upper_thumb_
    // line if hardware can't verify it's a finger, starts as JAILED.
    if tp.touches[t].state == TouchState::Begin && tp_thumb_needs_jail(tp, &tp.touches[t]) {
        tp_thumb_set_state(tp, Some(t), TpThumbState::Jailed);
        return;
    }

    // If a touch breaks the speed threshold, or leaves the thumb area
    // (upper or lower, depending on HW detection), it "escapes" jail.
    if tp.thumb.state == TpThumbState::Jailed && !(tp_thumb_needs_jail(tp, &tp.touches[t])) {
        tp_thumb_set_state(tp, Some(t), TpThumbState::Finger);
    }
    if tp.thumb.state == TpThumbState::RevivedJailed && !(tp_thumb_needs_jail(tp, &tp.touches[t])) {
        tp_thumb_set_state(tp, Some(t), TpThumbState::Revived);
    }
}

pub fn tp_thumb_update_multifinger(tp: &mut Tp) {
    let mut first: Option<usize> = None;
    let mut second: Option<usize> = None;
    let mut newest: Option<usize> = None;
    let mut oldest: Option<usize> = None;
    let mut speed_exceeded_count = 0;

    // Get the first and second bottom-most touches, the max speed exceeded
    // count overall, and the newest and oldest touches.
    for (i, t) in tp.touches.iter().enumerate() {
        if t.state == TouchState::None || t.state == TouchState::Hovering {
            continue;
        }

        if t.state == TouchState::Begin {
            newest = Some(i);
        }

        speed_exceeded_count = speed_exceeded_count.max(t.speed.exceeded_count);

        if oldest.is_none_or(|o| usec_cmp(t.initial_time, tp.touches[o].initial_time) < 0) {
            oldest = Some(i);
        }

        let Some(f) = first else {
            first = Some(i);
            continue;
        };

        if t.point.y > tp.touches[f].point.y {
            second = first;
            first = Some(i);
            continue;
        }

        if second.is_none_or(|s| t.point.y > tp.touches[s].point.y) {
            second = Some(i);
        }
    }

    let (Some(first), Some(second)) = (first, second) else {
        return;
    };

    let distance = DeviceCoords {
        x: (tp.touches[first].point.x - tp.touches[second].point.x).abs(),
        y: (tp.touches[first].point.y - tp.touches[second].point.y).abs(),
    };
    let mm: PhysCoords = tp_unit_delta_to_mm(tp, &distance);

    // Speed-based thumb detection: if an existing finger is moving, and
    // a new touch arrives, mark it as a thumb if it doesn't qualify as a
    // 2-finger scroll. Also account for a thumb dropping onto the touchpad
    // while scrolling or swiping.
    if let Some(newest) = newest {
        if tp.thumb.state == TpThumbState::Finger
            && tp.nfingers_down >= 2
            && speed_exceeded_count > 5
            && (tp.scroll.method != LibinputConfigScrollMethod::TwoFg
                || (mm.x > SCROLL_MM_X || mm.y > SCROLL_MM_Y))
        {
            tp_log_debug!(
                tp,
                "touch {} is speed-based thumb\n",
                tp.touches[newest].index
            );
            tp_thumb_suppress(tp, newest);
            return;
        }
    }

    // Contextual thumb detection: When a new touch arrives, check the
    // timing and position of the two lowest touches.
    //
    // If both touches are very close, regardless of timing, and no matter
    // their absolute position on the touchpad, count them both as live
    // to support responsive two-finger scrolling.
    if mm.x < SCROLL_MM_X && mm.y < SCROLL_MM_Y {
        tp_thumb_lift(tp);
        return;
    }

    // If all the touches arrived within a very short time, and all of them
    // are above the lower_thumb_line, assume the touches are all live to
    // enable double, triple, and quadruple taps, clicks, and gestures. (If
    // there is an actual resting thumb, it will be detected later based on
    // the behavior of the other touches.)
    if let (Some(newest), Some(oldest)) = (newest, oldest) {
        let delta = usec_delta(
            tp.touches[newest].initial_time,
            tp.touches[oldest].initial_time,
        );
        if usec_cmp(delta, THUMB_TIMEOUT) < 0
            && tp.touches[first].point.y < tp.thumb.lower_thumb_line
        {
            tp_thumb_lift(tp);
            return;
        }
    }

    // If we're past the THUMB_TIMEOUT, and the touches are relatively far
    // apart, then the new touch is unlikely to be a tap or clickfinger.
    // Proceed with pre-1.14.901 thumb detection.
    if mm.y > SCROLL_MM_Y {
        if tp.thumb.pinch_eligible {
            tp_thumb_pinch(tp, first);
        } else {
            tp_thumb_suppress(tp, first);
        }
    } else {
        tp_thumb_lift(tp);
    }
}

pub fn tp_init_thumb(tp: &mut Tp, evdev: &dyn TpEvdev, quirks: Option<&Quirks>) {
    tp.thumb.detect_thumbs = false;

    if !tp.buttons.is_clickpad {
        return;
    }

    // if the touchpad is less than 50mm high, skip thumb detection.
    // it's too small to meaningfully interact with a thumb on the
    // touchpad
    let (_w, h) = tp_get_size(tp).unwrap_or((0.0, 0.0));
    if h < 50.0 {
        return;
    }

    tp.thumb.detect_thumbs = true;
    tp.thumb.use_pressure = false;
    tp.thumb.pressure_threshold = i32::MAX;
    tp.thumb.size_threshold = i32::MAX;

    // detect thumbs by pressure in the bottom 15mm, detect thumbs by
    // lingering in the bottom 8mm
    let mut mm = PhysCoords {
        x: 0.0,
        y: h * 0.85,
    };
    let edges = tp_mm_to_units(tp, &mm);
    tp.thumb.upper_thumb_line = edges.y;

    mm.y = h * 0.92;
    let edges = tp_mm_to_units(tp, &mm);
    tp.thumb.lower_thumb_line = edges.y;

    if evdev.has_event_code(0x03, code_of(EVDEV_ABS_MT_PRESSURE)) {
        if let Some(threshold) =
            quirks.and_then(|q| quirks_get_uint32(q, Quirk::AttrThumbPressureThreshold))
        {
            tp.thumb.use_pressure = true;
            tp.thumb.pressure_threshold = threshold as i32;
        }
    }

    if evdev.has_event_code(0x03, code_of(EVDEV_ABS_MT_TOUCH_MAJOR)) {
        if let Some(threshold) =
            quirks.and_then(|q| quirks_get_uint32(q, Quirk::AttrThumbSizeThreshold))
        {
            tp.thumb.use_size = true;
            tp.thumb.size_threshold = threshold as i32;
        }
    }

    tp_thumb_reset(tp);

    tp_log_debug!(
        tp,
        "thumb: enabled thumb detection (area{}{})\n",
        if tp.thumb.use_pressure {
            ", pressure"
        } else {
            ""
        },
        if tp.thumb.use_size { ", size" } else { "" }
    );
}

pub fn tp_thumb_get_touch(tp: &Tp) -> Option<usize> {
    if tp.thumb.index == u32::MAX {
        return None;
    }

    tp.touches
        .iter()
        .position(|thumb| thumb.index == tp.thumb.index)
}

// Ported from libinput 1.31.3 test/test-touchpad.c (thumb tests runnable on a bare touchpad state).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::evdev_mt_touchpad::test_support::*;

    fn tp_with_thumbs() -> Tp {
        let mut tp = tp_new_for_test(2, 5);
        tp.tap.enabled = false;
        tp.buttons.is_clickpad = true;
        tp.thumb.detect_thumbs = true;
        tp.thumb.upper_thumb_line = 2550;
        tp.thumb.lower_thumb_line = 2760;
        tp.thumb.pressure_threshold = i32::MAX;
        tp.thumb.size_threshold = i32::MAX;
        tp_thumb_reset(&mut tp);
        tp
    }

    #[test]
    fn touchpad_thumb_lower_area_is_jailed() {
        let mut tp = tp_with_thumbs();
        touch_down(&mut tp, 0, 2000, 2900, ms(10));
        assert_eq!(tp.thumb.state, TpThumbState::Jailed);
        assert!(tp_thumb_ignored(&tp, &tp.touches[0]));
        assert!(!tp_thumb_ignored_for_tap(&tp, &tp.touches[0]));
        // moving up out of the thumb area frees the touch
        touch_move(&mut tp, 0, 2000, 1000, ms(22));
        assert_eq!(tp.thumb.state, TpThumbState::Finger);
    }

    #[test]
    fn touchpad_thumb_upper_area_is_finger() {
        let mut tp = tp_with_thumbs();
        touch_down(&mut tp, 0, 2000, 1000, ms(10));
        assert_eq!(tp.thumb.state, TpThumbState::Finger);
        assert!(!tp_thumb_ignored(&tp, &tp.touches[0]));
    }

    #[test]
    fn touchpad_thumb_edge_scroll_disables_jail() {
        let mut tp = tp_with_thumbs();
        tp.scroll.method = LibinputConfigScrollMethod::Edge;
        touch_down(&mut tp, 0, 2000, 2900, ms(10));
        assert_eq!(tp.thumb.state, TpThumbState::Finger);
    }

    #[test]
    fn touchpad_thumb_two_fingers_close_are_live() {
        let mut tp = tp_with_thumbs();
        touch_down(&mut tp, 0, 2000, 1000, ms(10));
        touch_down(&mut tp, 1, 2400, 1000, ms(20));
        assert_eq!(tp.thumb.state, TpThumbState::Finger);
        assert_eq!(tp_thumb_get_touch(&tp), None);
    }

    #[test]
    fn touchpad_thumb_late_far_touch_is_pinch() {
        let mut tp = tp_with_thumbs();
        touch_down(&mut tp, 0, 2000, 500, ms(10));
        touch_down(&mut tp, 1, 2000, 2900, ms(500));
        assert_eq!(tp.thumb.state, TpThumbState::Pinch);
        assert_eq!(tp_thumb_get_touch(&tp), Some(1));
        touch_up(&mut tp, 1, 1, ms(520));
        assert_eq!(tp.thumb.state, TpThumbState::Finger);
    }
}
