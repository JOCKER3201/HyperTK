// Ported from libinput 1.31.3 (MIT):
//   src/evdev-mt-touchpad-edge-scroll.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `struct tp_touch *` parameters are touch indices; the per-touch timer captures the index.
// PORT: `evdev_device_get_size` failing leaves upstream's width/height uninitialized; here they are 0.

// Early returns, late initializations and duplicated branches mirror upstream's statements.
#![allow(
    clippy::needless_late_init,
    clippy::needless_return,
    clippy::if_same_then_else
)]

use std::rc::Rc;

use hyperwm_utils::memory::Sp;

use crate::evdev_mt_touchpad::*;
use crate::evdev_mt_touchpad_thumb::tp_thumb_ignored;
use crate::libinput::{LibinputConfigClickMethod, LibinputConfigScrollMethod, LibinputPointerAxis};
use crate::libinput_private::{DeviceFloatCoords, NormalizedCoords, PhysCoords, device_delta};
use crate::timer::{LibinputTimer, libinput_timer_init};
use crate::util_bits::bit;
use crate::util_time::*;

/// Use a reasonably large threshold until locked into scrolling mode, to
/// avoid accidentally locking in scrolling mode when trying to use the entire
/// touchpad to move the pointer. The user can wait for the timeout to trigger
/// to do a small scroll.
fn default_scroll_threshold() -> f64 {
    TP_MM_TO_DPI_NORMALIZED(3.0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScrollEvent {
    Touch,
    Motion,
    Release,
    Timeout,
    Posted,
}

fn edge_state_to_str(state: TpEdgeScrollTouchState) -> &'static str {
    match state {
        TpEdgeScrollTouchState::None => "EDGE_SCROLL_TOUCH_STATE_NONE",
        TpEdgeScrollTouchState::EdgeNew => "EDGE_SCROLL_TOUCH_STATE_EDGE_NEW",
        TpEdgeScrollTouchState::Edge => "EDGE_SCROLL_TOUCH_STATE_EDGE",
        TpEdgeScrollTouchState::Area => "EDGE_SCROLL_TOUCH_STATE_AREA",
    }
}

fn edge_event_to_str(event: ScrollEvent) -> &'static str {
    match event {
        ScrollEvent::Touch => "SCROLL_EVENT_TOUCH",
        ScrollEvent::Motion => "SCROLL_EVENT_MOTION",
        ScrollEvent::Release => "SCROLL_EVENT_RELEASE",
        ScrollEvent::Timeout => "SCROLL_EVENT_TIMEOUT",
        ScrollEvent::Posted => "SCROLL_EVENT_POSTED",
    }
}

pub fn tp_touch_get_edge(tp: &Tp, t: &TpTouch) -> u32 {
    let mut edge = EDGE_NONE;

    if tp.scroll.method != LibinputConfigScrollMethod::Edge {
        return EDGE_NONE;
    }

    if t.point.x > tp.scroll.right_edge {
        edge |= EDGE_RIGHT;
    }

    if t.point.y > tp.scroll.bottom_edge {
        edge |= EDGE_BOTTOM;
    }

    edge
}

fn tp_edge_scroll_set_timer(tp: &Tp, t: usize, time: Usec) {
    let default_scroll_lock_timeout = usec_from_millis(300);
    // if we use software buttons, we disable timeout-based
    // edge scrolling. A finger resting on the button areas is
    // likely there to trigger a button event.
    if tp.buttons.click_method == LibinputConfigClickMethod::ButtonAreas {
        return;
    }

    tp_timer_set(
        &tp.touches[t].scroll.timer,
        usec_add(time, default_scroll_lock_timeout),
    );
}

fn tp_edge_scroll_set_state(tp: &mut Tp, t: usize, state: TpEdgeScrollTouchState, time: Usec) {
    tp_timer_cancel(&tp.touches[t].scroll.timer);

    tp.touches[t].scroll.edge_state = state;

    match state {
        TpEdgeScrollTouchState::None => tp.touches[t].scroll.edge = EDGE_NONE,
        TpEdgeScrollTouchState::EdgeNew => {
            tp.touches[t].scroll.edge = tp_touch_get_edge(tp, &tp.touches[t]);
            tp.touches[t].scroll.initial = tp.touches[t].point;
            tp_edge_scroll_set_timer(tp, t, time);
        }
        TpEdgeScrollTouchState::Edge => {}
        TpEdgeScrollTouchState::Area => tp.touches[t].scroll.edge = EDGE_NONE,
    }
}

fn tp_edge_scroll_handle_none(tp: &mut Tp, t: usize, event: ScrollEvent, time: Usec) {
    match event {
        ScrollEvent::Touch => {
            if tp_touch_get_edge(tp, &tp.touches[t]) != 0 {
                tp_edge_scroll_set_state(tp, t, TpEdgeScrollTouchState::EdgeNew, time);
            } else {
                tp_edge_scroll_set_state(tp, t, TpEdgeScrollTouchState::Area, time);
            }
        }
        ScrollEvent::Motion | ScrollEvent::Release | ScrollEvent::Timeout | ScrollEvent::Posted => {
            tp_log_bug_libinput!(
                tp,
                "edge-scroll: touch {}: unexpected scroll event {} in none state\n",
                tp.touches[t].index,
                event as u32
            );
        }
    }
}

fn tp_edge_scroll_handle_edge_new(tp: &mut Tp, t: usize, event: ScrollEvent, time: Usec) {
    match event {
        ScrollEvent::Touch => {
            tp_log_bug_libinput!(
                tp,
                "edge-scroll: touch {}: unexpected scroll event {} in edge new state\n",
                tp.touches[t].index,
                event as u32
            );
        }
        ScrollEvent::Motion => {
            tp.touches[t].scroll.edge &= tp_touch_get_edge(tp, &tp.touches[t]);
            if tp.touches[t].scroll.edge == 0 {
                tp_edge_scroll_set_state(tp, t, TpEdgeScrollTouchState::Area, time);
            }
        }
        ScrollEvent::Release => tp_edge_scroll_set_state(tp, t, TpEdgeScrollTouchState::None, time),
        ScrollEvent::Timeout | ScrollEvent::Posted => {
            tp_edge_scroll_set_state(tp, t, TpEdgeScrollTouchState::Edge, time)
        }
    }
}

fn tp_edge_scroll_handle_edge(tp: &mut Tp, t: usize, event: ScrollEvent, time: Usec) {
    match event {
        ScrollEvent::Touch | ScrollEvent::Timeout => {
            tp_log_bug_libinput!(
                tp,
                "edge-scroll: touch {}: unexpected scroll event {} in edge state\n",
                tp.touches[t].index,
                event as u32
            );
        }
        ScrollEvent::Motion => {
            // If started at the bottom right, decide in which dir to scroll
            if tp.touches[t].scroll.edge == (EDGE_RIGHT | EDGE_BOTTOM) {
                tp.touches[t].scroll.edge &= tp_touch_get_edge(tp, &tp.touches[t]);
                if tp.touches[t].scroll.edge == 0 {
                    tp_edge_scroll_set_state(tp, t, TpEdgeScrollTouchState::Area, time);
                }
            }
        }
        ScrollEvent::Release => tp_edge_scroll_set_state(tp, t, TpEdgeScrollTouchState::None, time),
        ScrollEvent::Posted => {}
    }
}

fn tp_edge_scroll_handle_area(tp: &mut Tp, t: usize, event: ScrollEvent, time: Usec) {
    match event {
        ScrollEvent::Touch | ScrollEvent::Timeout | ScrollEvent::Posted => {
            tp_log_bug_libinput!(
                tp,
                "unexpected scroll event {} in area state\n",
                event as u32
            );
        }
        ScrollEvent::Motion => {}
        ScrollEvent::Release => tp_edge_scroll_set_state(tp, t, TpEdgeScrollTouchState::None, time),
    }
}

fn tp_edge_scroll_handle_event(tp: &mut Tp, t: usize, event: ScrollEvent, time: Usec) {
    let current = tp.touches[t].scroll.edge_state;

    match current {
        TpEdgeScrollTouchState::None => tp_edge_scroll_handle_none(tp, t, event, time),
        TpEdgeScrollTouchState::EdgeNew => tp_edge_scroll_handle_edge_new(tp, t, event, time),
        TpEdgeScrollTouchState::Edge => tp_edge_scroll_handle_edge(tp, t, event, time),
        TpEdgeScrollTouchState::Area => tp_edge_scroll_handle_area(tp, t, event, time),
    }

    if current != tp.touches[t].scroll.edge_state {
        tp_log_debug!(
            tp,
            "edge-scroll: touch {} state {} → {} → {}\n",
            tp.touches[t].index,
            edge_state_to_str(current),
            edge_event_to_str(event),
            edge_state_to_str(tp.touches[t].scroll.edge_state)
        );
    }
}

fn tp_edge_scroll_handle_timeout(tp: &mut Tp, t: usize, now: Usec) {
    tp_edge_scroll_handle_event(tp, t, ScrollEvent::Timeout, now);
}

fn tp_edge_scroll_timer_new(tp: &Tp, t: usize) -> Sp<LibinputTimer> {
    let Some(device) = tp.device.try_pin() else {
        return Sp::null();
    };
    let Some(libinput) = device.base.seat.get().libinput.try_pin() else {
        return Sp::null();
    };
    // PORT: upstream never increments its timer counter, so every touch's timer is named "(0)".
    let name = format!(
        "{} ({}) edgescroll",
        crate::evdev::evdev_device_get_sysname(&device),
        0
    );
    let this = tp.self_.clone();
    libinput_timer_init(
        &libinput,
        &name,
        Rc::new(move |now| {
            if let Some(d) = this.try_pin() {
                tp_edge_scroll_handle_timeout(&mut d.tp.borrow_mut(), t, now);
            }
        }),
    )
}

pub fn tp_edge_scroll_init(tp: &mut Tp) {
    let mut want_horiz_scroll = true;

    let (width, height) = tp_get_size(tp).unwrap_or((0.0, 0.0));

    // Touchpads smaller than 40mm are not tall enough to have a
    // horizontal scroll area, it takes too much space away. But
    // clickpads have enough space here anyway because of the
    // software button area (and all these tiny clickpads were built
    // when software buttons were a thing, e.g. Lenovo *20 series)
    if !tp.buttons.is_clickpad {
        want_horiz_scroll = height >= 40.0;
    }

    // 7mm edge size
    let mm = PhysCoords {
        x: width - 7.0,
        y: height - 7.0,
    };
    let edges = tp_mm_to_units(tp, &mm);

    tp.scroll.right_edge = edges.x;
    if want_horiz_scroll {
        tp.scroll.bottom_edge = edges.y;
    } else {
        tp.scroll.bottom_edge = i32::MAX;
    }

    for t in 0..tp.touches.len() {
        tp.touches[t].scroll.direction = -1;
        tp.touches[t].scroll.timer = tp_edge_scroll_timer_new(tp, t);
    }
}

pub fn tp_remove_edge_scroll(tp: &mut Tp) {
    for t in tp.touches.iter() {
        tp_timer_cancel(&t.scroll.timer);
        tp_timer_destroy(&t.scroll.timer);
    }
}

pub fn tp_edge_scroll_handle_state(tp: &mut Tp, time: Usec) {
    if tp.scroll.method != LibinputConfigScrollMethod::Edge {
        for t in tp.touches.iter_mut() {
            if t.state == TouchState::Begin {
                t.scroll.edge_state = TpEdgeScrollTouchState::Area;
            } else if t.state == TouchState::End {
                t.scroll.edge_state = TpEdgeScrollTouchState::None;
            }
        }
        return;
    }

    for t in 0..tp.touches.len() {
        if !tp.touches[t].dirty {
            continue;
        }

        match tp.touches[t].state {
            TouchState::None | TouchState::Hovering => {}
            TouchState::Begin => tp_edge_scroll_handle_event(tp, t, ScrollEvent::Touch, time),
            TouchState::Update => tp_edge_scroll_handle_event(tp, t, ScrollEvent::Motion, time),
            TouchState::MaybeEnd | TouchState::End => {
                if tp.touches[t].state == TouchState::MaybeEnd {
                    // This shouldn't happen we transfer to TOUCH_END
                    // before processing state
                    tp_log_debug!(
                        tp,
                        "touch {}: unexpected state {}\n",
                        tp.touches[t].index,
                        tp.touches[t].state as u32
                    );
                }
                tp_edge_scroll_handle_event(tp, t, ScrollEvent::Release, time);
            }
        }
    }
}

pub fn tp_edge_scroll_post_events(tp: &mut Tp, time: Usec) -> i32 {
    let zero = NormalizedCoords { x: 0.0, y: 0.0 };

    for t in 0..tp.touches.len() {
        if !tp.touches[t].dirty {
            continue;
        }

        if tp.touches[t].palm.state != TouchPalmState::None || tp_thumb_ignored(tp, &tp.touches[t])
        {
            continue;
        }

        // only scroll with the finger in the previous edge
        if tp.touches[t].scroll.edge != 0
            && (tp_touch_get_edge(tp, &tp.touches[t]) & tp.touches[t].scroll.edge) == 0
        {
            continue;
        }

        let axis;
        let vertical;
        match tp.touches[t].scroll.edge {
            EDGE_NONE => {
                if tp.touches[t].scroll.direction != -1 {
                    // Send stop scroll event
                    tp_evdev_notify_axis_finger(
                        tp,
                        time,
                        bit(tp.touches[t].scroll.direction as u32),
                        &zero,
                    );
                    tp.touches[t].scroll.direction = -1;
                }
                continue;
            }
            EDGE_RIGHT => {
                axis = LibinputPointerAxis::ScrollVertical;
                vertical = true;
            }
            EDGE_BOTTOM => {
                axis = LibinputPointerAxis::ScrollHorizontal;
                vertical = false;
            }
            _ => continue, // EDGE_RIGHT | EDGE_BOTTOM: Don't know direction yet, skip
        }

        let raw = tp_get_delta(&tp.touches[t]);
        let fraw = DeviceFloatCoords {
            x: raw.x as f64,
            y: raw.y as f64,
        };
        // scroll is not accelerated
        let mut normalized = tp_filter_motion_unaccelerated(tp, &fraw, time);
        let delta = |n: &NormalizedCoords| if vertical { n.y } else { n.x };

        match tp.touches[t].scroll.edge_state {
            TpEdgeScrollTouchState::None | TpEdgeScrollTouchState::Area => {
                tp_log_bug_libinput!(
                    tp,
                    "unexpected scroll state {}\n",
                    tp.touches[t].scroll.edge_state as u32
                );
            }
            TpEdgeScrollTouchState::EdgeNew => {
                let tmp = normalized;
                normalized = tp_normalize_delta(
                    tp,
                    device_delta(tp.touches[t].point, tp.touches[t].scroll.initial),
                );
                if delta(&normalized).abs() < default_scroll_threshold() {
                    normalized = zero;
                } else {
                    normalized = tmp;
                }
            }
            TpEdgeScrollTouchState::Edge => {}
        }

        if delta(&normalized) == 0.0 {
            continue;
        }

        tp_evdev_notify_axis_finger(tp, time, bit(axis as u32), &normalized);
        tp.touches[t].scroll.direction = axis as i32;

        tp_edge_scroll_handle_event(tp, t, ScrollEvent::Posted, time);
    }

    0 // Edge touches are suppressed by edge_scroll_touch_active
}

pub fn tp_edge_scroll_stop_events(tp: &mut Tp, time: Usec) {
    let zero = NormalizedCoords { x: 0.0, y: 0.0 };

    for t in 0..tp.touches.len() {
        if tp.touches[t].scroll.direction != -1 {
            tp_evdev_notify_axis_finger(
                tp,
                time,
                bit(tp.touches[t].scroll.direction as u32),
                &zero,
            );
            let touch = &mut tp.touches[t];
            touch.scroll.direction = -1;
            // reset touch to area state, avoids loading the
            // state machine with special case handling
            touch.scroll.edge = EDGE_NONE;
            touch.scroll.edge_state = TpEdgeScrollTouchState::Area;
        }
    }
}

pub fn tp_edge_scroll_touch_active(_tp: &Tp, t: &TpTouch) -> bool {
    t.scroll.edge_state == TpEdgeScrollTouchState::Area
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evdev_mt_touchpad::test_support::*;

    fn tp_edge() -> Tp {
        let mut tp = tp_new_for_test(2, 5);
        tp.tap.enabled = false;
        tp.scroll.method = LibinputConfigScrollMethod::Edge;
        tp.scroll.right_edge = 3720;
        tp.scroll.bottom_edge = 2720;
        tp
    }

    #[test]
    fn touchpad_edge_scroll_right_edge() {
        let mut tp = tp_edge();
        touch_down(&mut tp, 0, 3800, 500, ms(10));
        assert_eq!(
            tp.touches[0].scroll.edge_state,
            TpEdgeScrollTouchState::EdgeNew
        );
        assert_eq!(tp.touches[0].scroll.edge, EDGE_RIGHT);
        assert!(!tp_edge_scroll_touch_active(&tp, &tp.touches[0]));
        for i in 1..10 {
            touch_move(&mut tp, 0, 3800, 500 + i * 100, ms(10 + 12 * i as u64));
        }
        assert_eq!(
            tp.touches[0].scroll.edge_state,
            TpEdgeScrollTouchState::Edge
        );
        assert_eq!(
            tp.touches[0].scroll.direction,
            LibinputPointerAxis::ScrollVertical as i32
        );
        touch_up(&mut tp, 0, 0, ms(200));
        assert_eq!(
            tp.touches[0].scroll.edge_state,
            TpEdgeScrollTouchState::None
        );
    }

    #[test]
    fn touchpad_edge_scroll_area_touch() {
        let mut tp = tp_edge();
        touch_down(&mut tp, 0, 2000, 1500, ms(10));
        assert_eq!(
            tp.touches[0].scroll.edge_state,
            TpEdgeScrollTouchState::Area
        );
        assert!(tp_edge_scroll_touch_active(&tp, &tp.touches[0]));
    }

    #[test]
    fn touchpad_edge_scroll_leaving_edge_becomes_area() {
        let mut tp = tp_edge();
        touch_down(&mut tp, 0, 3800, 500, ms(10));
        touch_move(&mut tp, 0, 2000, 500, ms(22));
        assert_eq!(
            tp.touches[0].scroll.edge_state,
            TpEdgeScrollTouchState::Area
        );
    }

    #[test]
    fn touchpad_edge_scroll_timeout_locks_edge() {
        let mut tp = tp_edge();
        touch_down(&mut tp, 0, 3800, 500, ms(10));
        tp_edge_scroll_handle_timeout(&mut tp, 0, ms(400));
        assert_eq!(
            tp.touches[0].scroll.edge_state,
            TpEdgeScrollTouchState::Edge
        );
    }

    #[test]
    fn touchpad_edge_scroll_no_edge_with_2fg_method() {
        let mut tp = tp_edge();
        tp.scroll.method = LibinputConfigScrollMethod::TwoFg;
        touch_down(&mut tp, 0, 3800, 500, ms(10));
        assert_eq!(tp_touch_get_edge(&tp, &tp.touches[0]), EDGE_NONE);
        assert_eq!(
            tp.touches[0].scroll.edge_state,
            TpEdgeScrollTouchState::Area
        );
    }
}
