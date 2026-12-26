// Ported from libinput 1.31.3 (MIT):
//   test/test-gestures.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `litest_add(func, required, excluded)` is `litest_for_each_device(required, excluded, ...)` and
// PORT: `litest_add_parametrized` is `litest_for_each_device_params`; `LITEST_NOT_APPLICABLE` and the plain
// PORT: `return` of the static helpers are early returns from the closure.
// PORT: gestures_swipe_3fg_unaccel is registered only when not running on valgrind upstream; there is no valgrind
// PORT: here, so it always runs.

// `litest_assert!(a < b)` on doubles keeps upstream's strict comparisons; the macro negates its condition.
#![allow(clippy::neg_cmp_op_on_partial_ord)]

mod support;

use hypertk_evdev::*;
use hypertk_libinput::libinput::*;
use hypertk_libinput::libinput_private::Libinput;
use hypertk_libinput::libinput_private_config::*;
use support::*;

// enum cardinal
const N: i32 = 0;
const NE: i32 = 1;
const E: i32 = 2;
const SE: i32 = 3;
const S: i32 = 4;
const SW: i32 = 5;
const W: i32 = 6;
const NW: i32 = 7;

/// enum hold_gesture_behaviour
#[derive(Clone, Copy, PartialEq, Eq)]
enum HoldGestureBehaviour {
    Ignore,
    Require,
}

const CARDINALS_30: [[i32; 2]; 8] = [
    [0, 30],
    [30, 30],
    [30, 0],
    [30, -30],
    [0, -30],
    [-30, -30],
    [-30, 0],
    [-30, 30],
];
const CARDINALS_3: [[i32; 2]; 8] = [
    [0, 3],
    [3, 3],
    [3, 0],
    [3, -3],
    [0, -3],
    [-3, -3],
    [-3, 0],
    [-3, 3],
];

fn next_event(li: &Libinput) -> Box<LibinputEvent> {
    libinput_get_event(li).expect("an event is queued")
}

fn has_gesture_cap(dev: &LitestDevice) -> bool {
    libinput_device_has_capability(&dev.libinput_device(), LibinputDeviceCapability::Gesture) != 0
}

fn has_code(dev: &LitestDevice, type_: u16, code: u16) -> bool {
    dev.desc.borrow().has_event_code(type_, code)
}

/// The `"direction"` parameter of the cardinal tests.
fn direction_params() -> Parameters {
    Parameters::new().named_i32(
        "direction",
        &[
            litest_named_i32!(N),
            litest_named_i32!(NE),
            litest_named_i32!(E),
            litest_named_i32!(SE),
            litest_named_i32!(S),
            litest_named_i32!(SW),
            litest_named_i32!(W),
            litest_named_i32!(NW),
        ],
    )
}

/// The `"fingers", 'u', 2, 3, 4, "tap-enabled", 'b'` parameters of the 3fg drag tests.
fn drag_params() -> Parameters {
    Parameters::new()
        .u32("fingers", &[3, 4])
        .bool("tap-enabled")
}

/// Checks the sign of a delta against the sign of the direction.
#[track_caller]
fn assert_same_direction(dir: f64, delta: f64) {
    if dir == 0.0 {
        litest_assert!(delta == 0.0);
    } else if dir < 0.0 {
        litest_assert!(delta < 0.0);
    } else if dir > 0.0 {
        litest_assert!(delta > 0.0);
    }
}

/// Checks a swipe update against the direction, accelerated and unaccelerated.
#[track_caller]
fn assert_swipe_update_direction(gevent: LibinputEventGesture<'_>, dir_x: f64, dir_y: f64) {
    assert_same_direction(dir_x, libinput_event_gesture_get_dx(gevent));
    assert_same_direction(dir_y, libinput_event_gesture_get_dy(gevent));
    assert_same_direction(dir_x, libinput_event_gesture_get_dx_unaccelerated(gevent));
    assert_same_direction(dir_y, libinput_event_gesture_get_dy_unaccelerated(gevent));
}

/// Checks the swipe begin (zero deltas), the updates in the direction, and after the fingers went up, the
/// uncancelled swipe end; `release` lifts the fingers.
#[track_caller]
fn assert_swipe_sequence(
    li: &Libinput,
    nfingers: i32,
    dir_x: f64,
    dir_y: f64,
    release: impl FnOnce(),
) {
    let event = next_event(li);
    let gevent = litest_is_gesture_event(&event, LibinputEventType::GestureSwipeBegin, nfingers);
    litest_assert!(libinput_event_gesture_get_dx(gevent) == 0.0);
    litest_assert!(libinput_event_gesture_get_dy(gevent) == 0.0);
    drop(event);

    while let Some(event) = libinput_get_event(li) {
        let gevent =
            litest_is_gesture_event(&event, LibinputEventType::GestureSwipeUpdate, nfingers);
        assert_swipe_update_direction(gevent, dir_x, dir_y);
    }

    release();
    litest_dispatch(li);
    let event = next_event(li);
    let gevent = litest_is_gesture_event(&event, LibinputEventType::GestureSwipeEnd, nfingers);
    litest_assert!(libinput_event_gesture_get_cancelled(gevent) == 0);
}

/// Checks the pinch begin (zero deltas, scale 1.0), the updates with a falling (`shrinking`) or rising scale and
/// small angle deltas, and after the fingers went up, the uncancelled pinch end.
#[track_caller]
fn assert_pinch_sequence(li: &Libinput, nfingers: i32, shrinking: bool, release: impl FnOnce()) {
    let event = next_event(li);
    let gevent = litest_is_gesture_event(&event, LibinputEventType::GesturePinchBegin, nfingers);
    let dx = libinput_event_gesture_get_dx(gevent);
    let dy = libinput_event_gesture_get_dy(gevent);
    let mut scale = libinput_event_gesture_get_scale(gevent);
    litest_assert!(dx == 0.0);
    litest_assert!(dy == 0.0);
    litest_assert!(scale == 1.0);
    drop(event);

    while let Some(event) = libinput_get_event(li) {
        let gevent =
            litest_is_gesture_event(&event, LibinputEventType::GesturePinchUpdate, nfingers);

        let oldscale = scale;
        scale = libinput_event_gesture_get_scale(gevent);

        if shrinking {
            litest_assert!(scale < oldscale);
        } else {
            litest_assert!(scale > oldscale);
        }

        let angle = libinput_event_gesture_get_angle_delta(gevent);
        litest_assert_double_le!(angle.abs(), 1.0);

        drop(event);
        litest_dispatch(li);
    }

    release();
    litest_dispatch(li);
    let event = next_event(li);
    let gevent = litest_is_gesture_event(&event, LibinputEventType::GesturePinchEnd, nfingers);
    litest_assert!(libinput_event_gesture_get_cancelled(gevent) == 0);
}

fn test_gesture_swipe_3fg(dev: &LitestDevice, cardinal: i32, hold: HoldGestureBehaviour) {
    let li = &*dev.libinput;

    if litest_slot_count(dev) < 3 {
        return;
    }

    let dir_x = f64::from(CARDINALS_30[cardinal as usize][0]);
    let dir_y = f64::from(CARDINALS_30[cardinal as usize][1]);

    litest_drain_events(li);

    dev.touch_down(0, 40.0, 40.0);
    dev.touch_down(1, 50.0, 40.0);
    dev.touch_down(2, 60.0, 40.0);
    litest_dispatch(li);

    if hold == HoldGestureBehaviour::Require {
        litest_timeout_gesture_hold(li);
    }

    dev.touch_move_three_touches(40.0, 40.0, 50.0, 40.0, 60.0, 40.0, dir_x, dir_y, 10);
    litest_dispatch(li);

    if hold == HoldGestureBehaviour::Require {
        litest_assert_gesture_event(li, LibinputEventType::GestureHoldBegin, 3);
        litest_assert_gesture_event(li, LibinputEventType::GestureHoldEnd, 3);
    }

    assert_swipe_sequence(li, 3, dir_x, dir_y, || {
        dev.touch_up(0);
        dev.touch_up(1);
        dev.touch_up(2);
    });
}

fn test_gesture_swipe_4fg(dev: &LitestDevice, cardinal: i32, hold: HoldGestureBehaviour) {
    let li = &*dev.libinput;

    if litest_slot_count(dev) < 4 {
        return;
    }

    let mut dir_x = f64::from(CARDINALS_3[cardinal as usize][0]);
    let mut dir_y = f64::from(CARDINALS_3[cardinal as usize][1]);

    litest_drain_events(li);

    dev.touch_down(0, 40.0, 40.0);
    dev.touch_down(1, 50.0, 40.0);
    dev.touch_down(2, 60.0, 40.0);
    dev.touch_down(3, 70.0, 40.0);
    litest_dispatch(li);

    if hold == HoldGestureBehaviour::Require {
        litest_timeout_gesture_hold(li);
    }

    for _ in 0..8 {
        dev.push_event_frame();

        dir_x += f64::from(CARDINALS_3[cardinal as usize][0]);
        dir_y += f64::from(CARDINALS_3[cardinal as usize][1]);

        dev.touch_move(0, 40.0 + dir_x, 40.0 + dir_y);
        dev.touch_move(1, 50.0 + dir_x, 40.0 + dir_y);
        dev.touch_move(2, 60.0 + dir_x, 40.0 + dir_y);
        dev.touch_move(3, 70.0 + dir_x, 40.0 + dir_y);
        dev.pop_event_frame();
        litest_dispatch(li);
    }

    litest_dispatch(li);

    if hold == HoldGestureBehaviour::Require {
        litest_assert_gesture_event(li, LibinputEventType::GestureHoldBegin, 4);
        litest_assert_gesture_event(li, LibinputEventType::GestureHoldEnd, 4);
    }

    assert_swipe_sequence(li, 4, dir_x, dir_y, || {
        dev.touch_up(0);
        dev.touch_up(1);
        dev.touch_up(2);
        dev.touch_up(3);
    });
}

/// The early return of the 2-finger pinch and spread helpers: the device is too small to spread the fingers wide
/// enough to avoid the scroll bias.
fn too_small_for_horizontal_pinch(dev: &LitestDevice, cardinal: i32) -> bool {
    if cardinal == E || cardinal == W {
        let (w, _h) = libinput_device_get_size(&dev.libinput_device()).unwrap_or((0.0, 0.0));
        // 0.6 because the code below gives us points like 20/y and 80/y. 45 because the threshold in the code is
        // 40mm
        if w * 0.6 < 45.0 {
            return true;
        }
    }
    false
}

/// One step of the pinch helpers: moves the direction 2 towards the center.
fn pinch_step(dir: &mut f64) {
    if *dir > 0.0 {
        *dir -= 2.0;
    } else if *dir < 0.0 {
        *dir += 2.0;
    }
}

fn test_gesture_pinch_2fg(dev: &LitestDevice, cardinal: i32, hold: HoldGestureBehaviour) {
    let li = &*dev.libinput;

    if litest_slot_count(dev) < 2 || !has_gesture_cap(dev) {
        return;
    }

    // If the device is too small to provide a finger spread wide enough to avoid the scroll bias, skip the test
    if too_small_for_horizontal_pinch(dev, cardinal) {
        return;
    }

    let mut dir_x = f64::from(CARDINALS_30[cardinal as usize][0]);
    let mut dir_y = f64::from(CARDINALS_30[cardinal as usize][1]);

    litest_drain_events(li);

    dev.touch_down(0, 50.0 + dir_x, 50.0 + dir_y);
    dev.touch_down(1, 50.0 - dir_x, 50.0 - dir_y);
    litest_dispatch(li);

    if hold == HoldGestureBehaviour::Require {
        litest_timeout_gesture_hold(li);
    }

    for _ in 0..8 {
        dev.push_event_frame();
        pinch_step(&mut dir_x);
        pinch_step(&mut dir_y);
        dev.touch_move(0, 50.0 + dir_x, 50.0 + dir_y);
        dev.touch_move(1, 50.0 - dir_x, 50.0 - dir_y);
        dev.pop_event_frame();
        litest_dispatch(li);
    }

    if hold == HoldGestureBehaviour::Require {
        litest_assert_gesture_event(li, LibinputEventType::GestureHoldBegin, 2);
        litest_assert_gesture_event(li, LibinputEventType::GestureHoldEnd, 2);
    }

    assert_pinch_sequence(li, 2, true, || {
        dev.touch_up(0);
        dev.touch_up(1);
    });
}

fn test_gesture_pinch_3fg(dev: &LitestDevice, cardinal: i32, hold: HoldGestureBehaviour) {
    let li = &*dev.libinput;

    if litest_slot_count(dev) < 3 {
        return;
    }

    let mut dir_x = f64::from(CARDINALS_30[cardinal as usize][0]);
    let mut dir_y = f64::from(CARDINALS_30[cardinal as usize][1]);

    litest_drain_events(li);

    dev.touch_down(0, 50.0 + dir_x, 50.0 + dir_y);
    dev.touch_down(1, 50.0 - dir_x, 50.0 - dir_y);
    dev.touch_down(2, 51.0 - dir_x, 51.0 - dir_y);
    litest_dispatch(li);

    if hold == HoldGestureBehaviour::Require {
        litest_timeout_gesture_hold(li);
    }

    for _ in 0..8 {
        dev.push_event_frame();
        pinch_step(&mut dir_x);
        pinch_step(&mut dir_y);
        dev.touch_move(0, 50.0 + dir_x, 50.0 + dir_y);
        dev.touch_move(1, 50.0 - dir_x, 50.0 - dir_y);
        dev.touch_move(2, 51.0 - dir_x, 51.0 - dir_y);
        dev.pop_event_frame();
        litest_dispatch(li);
    }

    if hold == HoldGestureBehaviour::Require {
        litest_assert_gesture_event(li, LibinputEventType::GestureHoldBegin, 3);
        litest_assert_gesture_event(li, LibinputEventType::GestureHoldEnd, 3);
    }

    assert_pinch_sequence(li, 3, true, || {
        dev.touch_up(0);
        dev.touch_up(1);
        dev.touch_up(2);
    });
}

fn test_gesture_pinch_4fg(dev: &LitestDevice, cardinal: i32, hold: HoldGestureBehaviour) {
    let li = &*dev.libinput;

    if litest_slot_count(dev) < 4 {
        return;
    }

    let mut dir_x = f64::from(CARDINALS_30[cardinal as usize][0]);
    let mut dir_y = f64::from(CARDINALS_30[cardinal as usize][1]);

    litest_drain_events(li);

    dev.touch_down(0, 50.0 + dir_x, 50.0 + dir_y);
    dev.touch_down(1, 50.0 - dir_x, 50.0 - dir_y);
    dev.touch_down(2, 51.0 - dir_x, 51.0 - dir_y);
    dev.touch_down(3, 52.0 - dir_x, 52.0 - dir_y);
    litest_dispatch(li);

    if hold == HoldGestureBehaviour::Require {
        litest_timeout_gesture_hold(li);
    }

    for _ in 0..7 {
        dev.push_event_frame();
        pinch_step(&mut dir_x);
        pinch_step(&mut dir_y);
        dev.touch_move(0, 50.0 + dir_x, 50.0 + dir_y);
        dev.touch_move(1, 50.0 - dir_x, 50.0 - dir_y);
        dev.touch_move(2, 51.0 - dir_x, 51.0 - dir_y);
        dev.touch_move(3, 52.0 - dir_x, 52.0 - dir_y);
        dev.pop_event_frame();
        litest_dispatch(li);
    }

    if hold == HoldGestureBehaviour::Require {
        litest_assert_gesture_event(li, LibinputEventType::GestureHoldBegin, 4);
        litest_assert_gesture_event(li, LibinputEventType::GestureHoldEnd, 4);
    }

    assert_pinch_sequence(li, 4, true, || {
        dev.touch_up(0);
        dev.touch_up(1);
        dev.touch_up(2);
        dev.touch_up(3);
    });
}

fn test_gesture_spread(dev: &LitestDevice, cardinal: i32, hold: HoldGestureBehaviour) {
    let li = &*dev.libinput;

    if litest_slot_count(dev) < 2 || !has_gesture_cap(dev) {
        return;
    }

    // If the device is too small to provide a finger spread wide enough to avoid the scroll bias, skip the test
    if too_small_for_horizontal_pinch(dev, cardinal) {
        return;
    }

    let mut dir_x = f64::from(CARDINALS_30[cardinal as usize][0]);
    let mut dir_y = f64::from(CARDINALS_30[cardinal as usize][1]);

    litest_drain_events(li);

    dev.touch_down(0, 50.0 + dir_x, 50.0 + dir_y);
    dev.touch_down(1, 50.0 - dir_x, 50.0 - dir_y);
    litest_dispatch(li);

    if hold == HoldGestureBehaviour::Require {
        litest_timeout_gesture_hold(li);
    }

    for _ in 0..15 {
        dev.push_event_frame();
        if dir_x > 0.0 {
            dir_x += 1.0;
        } else if dir_x < 0.0 {
            dir_x -= 1.0;
        }
        if dir_y > 0.0 {
            dir_y += 1.0;
        } else if dir_y < 0.0 {
            dir_y -= 1.0;
        }
        dev.touch_move(0, 50.0 + dir_x, 50.0 + dir_y);
        dev.touch_move(1, 50.0 - dir_x, 50.0 - dir_y);
        dev.pop_event_frame();
        litest_dispatch(li);
    }

    if hold == HoldGestureBehaviour::Require {
        litest_assert_gesture_event(li, LibinputEventType::GestureHoldBegin, 2);
        litest_assert_gesture_event(li, LibinputEventType::GestureHoldEnd, 2);
    }

    assert_pinch_sequence(li, 2, false, || {
        dev.touch_up(0);
        dev.touch_up(1);
    });
}

fn test_gesture_3fg_buttonarea_scroll(dev: &LitestDevice, hold: HoldGestureBehaviour) {
    let li = &*dev.libinput;

    if litest_slot_count(dev) < 3 {
        return;
    }

    litest_enable_buttonareas(dev);
    litest_enable_2fg_scroll(dev);
    litest_drain_events(li);

    dev.touch_down(0, 40.0, 20.0);
    dev.touch_down(1, 30.0, 20.0);
    // third finger in btnarea
    dev.touch_down(2, 50.0, 99.0);
    litest_dispatch(li);

    if hold == HoldGestureBehaviour::Require {
        litest_timeout_gesture_hold(li);
    }

    dev.touch_move_two_touches(40.0, 20.0, 30.0, 20.0, 0.0, 40.0, 10);

    dev.touch_up(0);
    dev.touch_up(1);
    litest_dispatch(li);

    if hold == HoldGestureBehaviour::Require {
        litest_assert_gesture_event(li, LibinputEventType::GestureHoldBegin, 2);
        litest_assert_gesture_event(li, LibinputEventType::GestureHoldEnd, 2);
    }

    litest_assert_scroll(
        li,
        LibinputEventType::PointerScrollFinger,
        LibinputPointerAxis::ScrollVertical,
        4,
    );
}

#[test]
fn gestures_cap() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let device = &dev.libinput_device();

        if dev.desc.borrow().has_property(INPUT_PROP_SEMI_MT) {
            litest_assert!(
                libinput_device_has_capability(device, LibinputDeviceCapability::Gesture) == 0
            );
        } else {
            litest_assert!(
                libinput_device_has_capability(device, LibinputDeviceCapability::Gesture) != 0
            );
        }
    });
}

#[test]
fn gestures_nocap() {
    litest_for_each_device(LITEST_ANY, LITEST_TOUCHPAD, |dev| {
        let device = &dev.libinput_device();

        litest_assert!(
            libinput_device_has_capability(device, LibinputDeviceCapability::Gesture) == 0
        );
    });
}

#[test]
fn gestures_swipe_3fg() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &direction_params(),
        |dev, params| {
            let cardinal = params.get_i32("direction");
            test_gesture_swipe_3fg(dev, cardinal, HoldGestureBehaviour::Ignore);
        },
    );
}

/// The body of gestures_swipe_3fg_btntool and gestures_swipe_4fg_btntool: two touches plus `btn_tool` for the
/// finger count.
fn test_gesture_swipe_btntool(dev: &LitestDevice, cardinal: i32, btn_tool: u16, nfingers: i32) {
    let li = &*dev.libinput;

    if litest_slot_count(dev) > 2 || !has_code(dev, EV_KEY, btn_tool) || !has_gesture_cap(dev) {
        litest_not_applicable!();
    }

    let dir_x = f64::from(CARDINALS_30[cardinal as usize][0]);
    let dir_y = f64::from(CARDINALS_30[cardinal as usize][1]);

    litest_drain_events(li);

    dev.touch_down(0, 40.0, 40.0);
    dev.touch_down(1, 50.0, 40.0);
    dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
    dev.event(EV_KEY, btn_tool, 1);
    dev.event(EV_SYN, SYN_REPORT, 0);

    litest_dispatch(li);
    dev.touch_move_two_touches(40.0, 40.0, 50.0, 40.0, dir_x, dir_y, 10);
    litest_dispatch(li);

    assert_swipe_sequence(li, nfingers, dir_x, dir_y, || {
        dev.touch_up(0);
        dev.touch_up(1);
    });
}

#[test]
fn gestures_swipe_3fg_btntool() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &direction_params(),
        |dev, params| {
            let cardinal = params.get_i32("direction");
            test_gesture_swipe_btntool(dev, cardinal, BTN_TOOL_TRIPLETAP, 3);
        },
    );
}

#[test]
fn gestures_swipe_3fg_btntool_pinch_like() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &*dev.libinput;

        if litest_slot_count(dev) > 2
            || !has_code(dev, EV_KEY, BTN_TOOL_TRIPLETAP)
            || !has_gesture_cap(dev)
        {
            litest_not_applicable!();
        }

        litest_drain_events(li);

        // Technically a pinch position + pinch movement, but expect swipe for nfingers > nslots
        dev.touch_down(0, 20.0, 60.0);
        dev.touch_down(1, 50.0, 20.0);
        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
        dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_dispatch(li);
        dev.touch_move_to(0, 20.0, 60.0, 10.0, 80.0, 20);
        litest_dispatch(li);

        let event = next_event(li);
        litest_is_gesture_event(&event, LibinputEventType::GestureSwipeBegin, 3);
        drop(event);

        while let Some(event) = libinput_get_event(li) {
            litest_is_gesture_event(&event, LibinputEventType::GestureSwipeUpdate, 3);
        }

        dev.touch_up(0);
        dev.touch_up(1);
        litest_dispatch(li);
        let event = next_event(li);
        let gevent = litest_is_gesture_event(&event, LibinputEventType::GestureSwipeEnd, 3);
        litest_assert!(libinput_event_gesture_get_cancelled(gevent) == 0);
    });
}

#[test]
fn gestures_swipe_4fg() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &direction_params(),
        |dev, params| {
            let cardinal = params.get_i32("direction");
            test_gesture_swipe_4fg(dev, cardinal, HoldGestureBehaviour::Ignore);
        },
    );
}

#[test]
fn gestures_swipe_4fg_btntool() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &direction_params(),
        |dev, params| {
            let cardinal = params.get_i32("direction");
            test_gesture_swipe_btntool(dev, cardinal, BTN_TOOL_QUADTAP, 4);
        },
    );
}

#[test]
fn gestures_pinch() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &direction_params(),
        |dev, params| {
            let cardinal = params.get_i32("direction");
            test_gesture_pinch_2fg(dev, cardinal, HoldGestureBehaviour::Ignore);
        },
    );
}

#[test]
fn gestures_pinch_3fg() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &direction_params(),
        |dev, params| {
            let cardinal = params.get_i32("direction");
            test_gesture_pinch_3fg(dev, cardinal, HoldGestureBehaviour::Ignore);
        },
    );
}

#[test]
fn gestures_pinch_4fg() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &direction_params(),
        |dev, params| {
            let cardinal = params.get_i32("direction");
            test_gesture_pinch_4fg(dev, cardinal, HoldGestureBehaviour::Ignore);
        },
    );
}

#[test]
fn gestures_spread() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &direction_params(),
        |dev, params| {
            let cardinal = params.get_i32("direction");
            test_gesture_spread(dev, cardinal, HoldGestureBehaviour::Ignore);
        },
    );
}

#[test]
fn gestures_time_usec() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &*dev.libinput;

        if litest_slot_count(dev) < 3 {
            litest_not_applicable!();
        }

        litest_drain_events(li);

        dev.touch_down(0, 40.0, 40.0);
        dev.touch_down(1, 50.0, 40.0);
        dev.touch_down(2, 60.0, 40.0);
        litest_dispatch(li);
        dev.touch_move_three_touches(40.0, 40.0, 50.0, 40.0, 60.0, 40.0, 0.0, 30.0, 30);

        litest_dispatch(li);
        let event = next_event(li);
        let gevent = litest_is_gesture_event(&event, LibinputEventType::GestureSwipeBegin, 3);
        let time_usec = libinput_event_gesture_get_time_usec(gevent);
        litest_assert_int_eq!(
            libinput_event_gesture_get_time(gevent),
            (time_usec / 1000) as u32
        );
    });
}

#[test]
fn gestures_3fg_buttonarea_scroll() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_SINGLE_TOUCH, |dev| {
        test_gesture_3fg_buttonarea_scroll(dev, HoldGestureBehaviour::Ignore);
    });
}

#[test]
fn gestures_3fg_buttonarea_scroll_btntool() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &*dev.libinput;

        if litest_slot_count(dev) > 2 {
            litest_not_applicable!();
        }

        litest_enable_buttonareas(dev);
        litest_enable_2fg_scroll(dev);
        litest_drain_events(li);

        // first finger in btnarea
        dev.touch_down(0, 20.0, 99.0);
        dev.touch_down(1, 30.0, 20.0);
        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
        dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        dev.touch_move_to(1, 30.0, 20.0, 30.0, 70.0, 10);

        dev.touch_up(1);
        litest_dispatch(li);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollFinger,
            LibinputPointerAxis::ScrollVertical,
            4,
        );
    });
}

#[test]
fn gestures_swipe_3fg_unaccel() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &*dev.libinput;
        let mut reference_ux = 0.0;
        let mut reference_uy = 0.0;

        // This magic number is an artifact of the acceleration code. The maximum factor in the touchpad accel
        // profile is 4.8 times the speed setting (1.000875 at default setting 0). The factor applied to the const
        // acceleration is the 0.9 baseline. So our two sets of coordinates are:
        // accel = 4.8 * delta * normalize_magic
        // unaccel = 0.9 * delta * normalize_magic
        //
        // Since delta and the normalization magic are the same for both, our accelerated deltas can be a maximum
        // of 4.8/0.9 bigger than the unaccelerated deltas.
        //
        // If any of the accel methods numbers change, this will have to change here too.
        let max_factor = 5.34;

        if litest_slot_count(dev) < 3 {
            litest_not_applicable!();
        }

        litest_drain_events(li);
        dev.touch_down(0, 40.0, 20.0);
        dev.touch_down(1, 50.0, 20.0);
        dev.touch_down(2, 60.0, 20.0);
        litest_dispatch(li);
        dev.touch_move_three_touches(40.0, 20.0, 50.0, 20.0, 60.0, 20.0, 30.0, 40.0, 10);
        litest_dispatch(li);

        let event = next_event(li);
        litest_is_gesture_event(&event, LibinputEventType::GestureSwipeBegin, 3);
        drop(event);
        let mut event = libinput_get_event(li);
        loop {
            let ev = event.expect("a swipe update is queued");
            let gevent = litest_is_gesture_event(&ev, LibinputEventType::GestureSwipeUpdate, 3);
            let dx = libinput_event_gesture_get_dx(gevent);
            let dy = libinput_event_gesture_get_dy(gevent);
            let ux = libinput_event_gesture_get_dx_unaccelerated(gevent);
            let uy = libinput_event_gesture_get_dy_unaccelerated(gevent);

            litest_assert_double_ne!(ux, 0.0);
            litest_assert_double_ne!(uy, 0.0);

            if reference_ux == 0.0 {
                reference_ux = ux;
            }
            if reference_uy == 0.0 {
                reference_uy = uy;
            }

            // The unaccelerated delta should be the same for every event, but we have rounding errors since we only
            // control input data as percentage of the touchpad size. so we just eyeball it
            litest_assert_double_gt!(ux, reference_ux - 2.0);
            litest_assert_double_lt!(ux, reference_ux + 2.0);
            litest_assert_double_gt!(uy, reference_uy - 2.0);
            litest_assert_double_lt!(uy, reference_uy + 2.0);

            // All our touchpads are large enough to make this is a fast swipe, we don't expect deceleration, unaccel
            // should always be less than accel delta
            litest_assert_double_lt!(ux, dx);
            litest_assert_double_lt!(ux, dx);

            // Check our accelerated delta is within the expected maximum.
            litest_assert_double_lt!(dx, ux * max_factor);
            litest_assert_double_lt!(dy, uy * max_factor);

            drop(ev);
            event = libinput_get_event(li);
            if event.is_none() {
                break;
            }
        }

        dev.touch_up(0);
        dev.touch_up(1);
        dev.touch_up(2);
    });
}

#[test]
fn gestures_hold_config_default_disabled() {
    litest_for_each_device(LITEST_TOUCHPAD | LITEST_SEMI_MT, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        litest_assert_int_eq!(libinput_device_config_gesture_hold_is_available(device), 0);
        litest_assert_enum_eq!(
            libinput_device_config_gesture_get_hold_default_enabled(device),
            LibinputConfigHoldState::Disabled
        );
        litest_assert_enum_eq!(
            libinput_device_config_gesture_get_hold_default_enabled(device),
            LibinputConfigHoldState::Disabled
        );
    });
}

#[test]
fn gestures_hold_config_default_enabled() {
    litest_for_each_device(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH | LITEST_SEMI_MT,
        |dev| {
            let device = &dev.libinput_device();

            litest_assert_int_eq!(libinput_device_config_gesture_hold_is_available(device), 1);
            litest_assert_enum_eq!(
                libinput_device_config_gesture_get_hold_default_enabled(device),
                LibinputConfigHoldState::Enabled
            );
            litest_assert_enum_eq!(
                libinput_device_config_gesture_get_hold_enabled(device),
                LibinputConfigHoldState::Enabled
            );
        },
    );
}

#[test]
fn gestures_hold_config_set_invalid() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        // The C enum has no negative constants, so its underlying type is unsigned and -1 wraps around.
        litest_assert_enum_eq!(
            libinput_device_config_gesture_set_hold_enabled(
                device,
                LibinputConfigHoldState((-1_i32).cast_unsigned())
            ),
            LibinputConfigStatus::Invalid
        );
        litest_assert_enum_eq!(
            libinput_device_config_gesture_set_hold_enabled(device, LibinputConfigHoldState(2)),
            LibinputConfigStatus::Invalid
        );
    });
}

#[test]
fn gestures_hold_config_is_available() {
    litest_for_each_device(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH | LITEST_SEMI_MT,
        |dev| {
            let device = &dev.libinput_device();

            litest_assert_int_eq!(libinput_device_config_gesture_hold_is_available(device), 1);
            litest_assert_enum_eq!(
                libinput_device_config_gesture_get_hold_enabled(device),
                LibinputConfigHoldState::Enabled
            );
            litest_assert_enum_eq!(
                libinput_device_config_gesture_set_hold_enabled(
                    device,
                    LibinputConfigHoldState::Disabled
                ),
                LibinputConfigStatus::Success
            );
            litest_assert_enum_eq!(
                libinput_device_config_gesture_get_hold_enabled(device),
                LibinputConfigHoldState::Disabled
            );
        },
    );
}

#[test]
fn gestures_hold_config_is_not_available() {
    litest_for_each_device(LITEST_TOUCHPAD | LITEST_SEMI_MT, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        litest_assert_int_eq!(libinput_device_config_gesture_hold_is_available(device), 0);
        litest_assert_enum_eq!(
            libinput_device_config_gesture_get_hold_enabled(device),
            LibinputConfigHoldState::Disabled
        );
        litest_assert_enum_eq!(
            libinput_device_config_gesture_set_hold_enabled(
                device,
                LibinputConfigHoldState::Enabled
            ),
            LibinputConfigStatus::Unsupported
        );
        litest_assert_enum_eq!(
            libinput_device_config_gesture_set_hold_enabled(
                device,
                LibinputConfigHoldState::Disabled
            ),
            LibinputConfigStatus::Success
        );
    });
}

/// The `switch (nfingers)` fall-through that puts the fingers down, highest slot first.
fn hold_fingers_down(dev: &LitestDevice, nfingers: i32) {
    if nfingers >= 4 {
        dev.touch_down(3, 70.0, 30.0);
    }
    if nfingers >= 3 {
        dev.touch_down(2, 60.0, 30.0);
    }
    if nfingers >= 2 {
        dev.touch_down(1, 50.0, 30.0);
    }
    if nfingers >= 1 {
        dev.touch_down(0, 40.0, 30.0);
    }
}

/// The `switch (nfingers)` fall-through that lifts the fingers, highest slot first.
fn hold_fingers_up(dev: &LitestDevice, nfingers: i32) {
    for slot in (0..nfingers).rev() {
        dev.touch_up(slot as u32);
    }
}

/// The `"fingers", 'i', 4, 1, 2, 3, 4, "tap", 'b'` parameters of the hold tests.
fn hold_params() -> Parameters {
    Parameters::new().i32("fingers", &[1, 2, 3, 4]).bool("tap")
}

#[test]
fn gestures_hold() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &hold_params(),
        |dev, params| {
            let li = &*dev.libinput;
            let nfingers = params.get_i32("fingers");
            let tap_enabled = params.get_bool("tap");

            if litest_slot_count(dev) < nfingers {
                litest_not_applicable!();
            }

            if tap_enabled {
                litest_enable_tap(&dev.libinput_device());
            } else {
                litest_disable_tap(&dev.libinput_device());
            }

            litest_drain_events(li);

            hold_fingers_down(dev, nfingers);

            litest_timeout_gesture_hold(li);

            if has_gesture_cap(dev) {
                litest_assert_gesture_event(li, LibinputEventType::GestureHoldBegin, nfingers);
            } else {
                litest_assert_empty_queue(li);
            }

            hold_fingers_up(dev, nfingers);

            litest_dispatch(li);
            if has_gesture_cap(dev) {
                let ev = next_event(li);
                let gev = litest_is_gesture_event(&ev, LibinputEventType::GestureHoldEnd, nfingers);
                litest_assert!(libinput_event_gesture_get_cancelled(gev) == 0);
            }

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn gestures_hold_cancel() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &hold_params(),
        |dev, params| {
            let li = &*dev.libinput;
            let nfingers = params.get_i32("fingers");
            let tap_enabled = params.get_bool("tap");

            if litest_slot_count(dev) < nfingers {
                litest_not_applicable!();
            }

            if tap_enabled {
                litest_enable_tap(&dev.libinput_device());
            } else {
                litest_disable_tap(&dev.libinput_device());
            }
            litest_drain_events(li);

            let last_finger = nfingers - 1;

            litest_drain_events(li);

            hold_fingers_down(dev, nfingers);

            litest_timeout_gesture_hold(li);

            dev.touch_up(last_finger as u32);
            litest_dispatch(li);
            litest_timeout_gesture_hold(li);

            if has_gesture_cap(dev) {
                litest_assert_gesture_event(li, LibinputEventType::GestureHoldBegin, nfingers);
                let ev = next_event(li);
                let gev = litest_is_gesture_event(&ev, LibinputEventType::GestureHoldEnd, nfingers);
                if nfingers > 1 {
                    litest_assert!(libinput_event_gesture_get_cancelled(gev) != 0);
                } else {
                    // can't cancel a 1fg gesture
                    litest_assert!(libinput_event_gesture_get_cancelled(gev) == 0);
                }
            }

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn gestures_hold_then_swipe_3fg() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &direction_params(),
        |dev, params| {
            let cardinal = params.get_i32("direction");
            test_gesture_swipe_3fg(dev, cardinal, HoldGestureBehaviour::Require);
        },
    );
}

#[test]
fn gestures_hold_then_swipe_4fg() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &direction_params(),
        |dev, params| {
            let cardinal = params.get_i32("direction");
            test_gesture_swipe_4fg(dev, cardinal, HoldGestureBehaviour::Require);
        },
    );
}

#[test]
fn gestures_hold_then_pinch_2fg() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &direction_params(),
        |dev, params| {
            let cardinal = params.get_i32("direction");
            test_gesture_pinch_2fg(dev, cardinal, HoldGestureBehaviour::Require);
        },
    );
}

#[test]
fn gestures_hold_then_pinch_3fg() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &direction_params(),
        |dev, params| {
            let cardinal = params.get_i32("direction");
            test_gesture_pinch_3fg(dev, cardinal, HoldGestureBehaviour::Require);
        },
    );
}

#[test]
fn gestures_hold_then_pinch_4fg() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &direction_params(),
        |dev, params| {
            let cardinal = params.get_i32("direction");
            test_gesture_pinch_4fg(dev, cardinal, HoldGestureBehaviour::Require);
        },
    );
}

#[test]
fn gestures_hold_then_spread() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &direction_params(),
        |dev, params| {
            let cardinal = params.get_i32("direction");
            test_gesture_spread(dev, cardinal, HoldGestureBehaviour::Require);
        },
    );
}

#[test]
fn gestures_hold_then_3fg_buttonarea_scroll() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_SINGLE_TOUCH, |dev| {
        test_gesture_3fg_buttonarea_scroll(dev, HoldGestureBehaviour::Require);
    });
}

#[test]
fn gestures_hold_once_on_double_tap() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &*dev.libinput;

        if !has_gesture_cap(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_drain_events(li);

        // First tap, a hold gesture must be generated
        dev.touch_down(0, 50.0, 50.0);
        litest_timeout_gesture_quick_hold(li);
        dev.touch_up(0);
        litest_dispatch(li);

        litest_assert_gesture_event(li, LibinputEventType::GestureHoldBegin, 1);
        litest_assert_gesture_event(li, LibinputEventType::GestureHoldEnd, 1);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
        litest_assert_empty_queue(li);

        // Double tap, don't generate an extra hold gesture
        dev.touch_down(0, 50.0, 50.0);
        dev.touch_up(0);
        litest_timeout_gesture_quick_hold(li);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn gestures_hold_once_tap_n_drag() {
    let params = Parameters::new().i32("fingers", &[1, 2, 3]);
    litest_for_each_device_params(LITEST_TOUCHPAD, LITEST_ANY, &params, |dev, params| {
        let li = &*dev.libinput;
        let nfingers = params.get_i32("fingers");

        if nfingers > litest_slot_count(dev) {
            litest_not_applicable!();
        }

        if !has_gesture_cap(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_drag_lock(&dev.libinput_device());
        litest_drain_events(li);

        let button = match nfingers {
            1 => BTN_LEFT,
            2 => BTN_RIGHT,
            3 => BTN_MIDDLE,
            _ => litest_assert_not_reached!(),
        };
        let button = u32::from(button);

        if nfingers >= 3 {
            dev.touch_down(2, 60.0, 30.0);
        }
        if nfingers >= 2 {
            dev.touch_down(1, 50.0, 30.0);
        }
        dev.touch_down(0, 40.0, 30.0);
        litest_timeout_gesture_quick_hold(li);

        hold_fingers_up(dev, nfingers);
        litest_dispatch(li);

        // "Quick" hold gestures are only generated when using 1 or 2 fingers
        if nfingers == 1 || nfingers == 2 {
            litest_assert_gesture_event(li, LibinputEventType::GestureHoldBegin, nfingers);
            litest_assert_gesture_event(li, LibinputEventType::GestureHoldEnd, nfingers);
        }

        // Tap and drag, don't generate an extra hold gesture
        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 80.0, 80.0, 20);
        litest_dispatch(li);

        litest_assert_button_event(li, button, LibinputButtonState::Pressed);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        dev.touch_up(0);
        litest_dispatch(li);

        litest_assert_button_event(li, button, LibinputButtonState::Released);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn gestures_hold_and_motion_before_timeout() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &*dev.libinput;

        if !has_gesture_cap(dev) {
            litest_not_applicable!();
        }

        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        litest_dispatch(li);

        dev.touch_move_to(0, 50.0, 50.0, 51.0, 51.0, 1);
        dev.touch_move_to(0, 51.0, 51.0, 50.0, 50.0, 1);

        litest_timeout_gesture_quick_hold(li);

        litest_drain_events_of_type(li, &[LibinputEventType::PointerMotion]);

        litest_assert_gesture_event(li, LibinputEventType::GestureHoldBegin, 1);

        dev.touch_up(0);
        litest_dispatch(li);

        litest_assert_gesture_event(li, LibinputEventType::GestureHoldEnd, 1);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn gestures_hold_and_motion_after_timeout() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &*dev.libinput;

        if !has_gesture_cap(dev) {
            litest_not_applicable!();
        }

        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        litest_timeout_gesture_quick_hold(li);

        litest_assert_gesture_event(li, LibinputEventType::GestureHoldBegin, 1);

        dev.touch_move_to(0, 50.0, 50.0, 51.0, 51.0, 1);
        dev.touch_move_to(0, 51.0, 51.0, 50.0, 50.0, 1);
        litest_dispatch(li);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        dev.touch_up(0);
        litest_dispatch(li);

        litest_assert_gesture_event(li, LibinputEventType::GestureHoldEnd, 1);
        litest_assert_empty_queue(li);
    });
}

/// `drain_cancelled_swipe_gesture`
#[track_caller]
fn drain_cancelled_swipe_gesture(li: &Libinput) {
    litest_drain_events_of_type(
        li,
        &[
            LibinputEventType::GestureSwipeBegin,
            LibinputEventType::GestureSwipeUpdate,
        ],
    );

    let end = next_event(li);
    let gev = litest_is_gesture_event(&end, LibinputEventType::GestureSwipeEnd, -1);
    litest_assert!(libinput_event_gesture_get_cancelled(gev) != 0);
}

/// The common start of the 3fg drag tests: `LITEST_NOT_APPLICABLE` checks, then 3fg drag for `finger_count` and
/// tapping as requested. Returns false when the test does not apply.
fn setup_3fg_drag(dev: &LitestDevice, finger_count: u32, tap_enabled: bool) -> bool {
    if litest_slot_count(dev) < 3 {
        return false;
    }

    if libinput_device_config_3fg_drag_get_finger_count(&dev.libinput_device())
        < finger_count as i32
    {
        return false;
    }

    litest_enable_3fg_drag(&dev.libinput_device(), finger_count);
    if tap_enabled {
        litest_enable_tap(&dev.libinput_device());
    } else {
        litest_disable_tap(&dev.libinput_device());
    }
    true
}

/// The 3fg drag motion loop: moves all fingers down to y 60 in steps of 2, waiting past the drag-or-swipe timeout
/// after the first finger's move of each step to escape the swipe.
fn drag_3fg_motion_escaping_swipe(dev: &LitestDevice, finger_count: u32, y: &mut f64) {
    let li = &*dev.libinput;
    while *y < 60.0 {
        *y += 2.0;
        for i in 0..finger_count {
            dev.touch_move(i, 10.0 + f64::from(i), *y);
            if i == 0 {
                // Wait after the first movement to escape the swipe
                litest_timeout_3fg_drag_or_swipe(li);
            }
        }
        litest_dispatch(li);
    }
}

/// Moves all fingers down to y 60 in steps of 2 without waiting.
fn drag_3fg_motion_fast(dev: &LitestDevice, finger_count: u32, y: &mut f64) {
    let li = &*dev.libinput;
    while *y < 60.0 {
        *y += 2.0;
        for i in 0..finger_count {
            dev.touch_move(i, 10.0 + f64::from(i), *y);
        }
        litest_dispatch(li);
    }
}

fn drag_3fg_fingers_down(dev: &LitestDevice, finger_count: u32, y: f64) {
    for i in 0..finger_count {
        dev.touch_down(i, 10.0 + f64::from(i), y);
    }
}

fn drag_3fg_fingers_up(dev: &LitestDevice, finger_count: u32) {
    for i in 0..finger_count {
        dev.touch_up(i);
    }
}

#[test]
fn gestures_3fg_drag() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &drag_params(),
        |dev, params| {
            let li = &*dev.libinput;

            let finger_count = params.get_u32("fingers");
            let tap_enabled = params.get_bool("tap-enabled");

            if !setup_3fg_drag(dev, finger_count, tap_enabled) {
                litest_not_applicable!();
            }

            litest_drain_events(li);

            let mut y = 30.0;
            drag_3fg_fingers_down(dev, finger_count, y);

            litest_dispatch(li);

            litest_drain_events_of_type(
                li,
                &[
                    LibinputEventType::GestureHoldBegin,
                    LibinputEventType::GestureHoldEnd,
                ],
            );

            if tap_enabled {
                litest_checkpoint!("Expecting no immediate button press as tapping is enabled");
                litest_assert_empty_queue(li);
            } else {
                litest_checkpoint!("Expecting immediate swipe begin tapping is disabled");
                litest_assert_gesture_event(
                    li,
                    LibinputEventType::GestureSwipeBegin,
                    finger_count as i32,
                );
            }

            drag_3fg_motion_escaping_swipe(dev, finger_count, &mut y);

            drain_cancelled_swipe_gesture(li);
            litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            drag_3fg_fingers_up(dev, finger_count);

            litest_dispatch(li);
            litest_assert_empty_queue(li);

            litest_timeout_3fg_drag(li);

            litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
        },
    );
}

#[test]
fn gestures_3fg_drag_lock_resume_3fg_motion() {
    let params = drag_params().bool("wait");
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &params,
        |dev, params| {
            let li = &*dev.libinput;

            let finger_count = params.get_u32("fingers");
            let tap_enabled = params.get_bool("tap-enabled");
            let wait_for_timeout = params.get_bool("wait");

            if !setup_3fg_drag(dev, finger_count, tap_enabled) {
                litest_not_applicable!();
            }

            litest_drain_events(li);

            litest_checkpoint!("Putting three fingers down + movement)");
            let mut y = 30.0;
            drag_3fg_fingers_down(dev, finger_count, y);

            litest_dispatch(li);

            drag_3fg_motion_escaping_swipe(dev, finger_count, &mut y);
            drain_cancelled_swipe_gesture(li);
            litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            litest_checkpoint!("Releasing all fingers");
            drag_3fg_fingers_up(dev, finger_count);

            litest_dispatch(li);
            litest_assert_empty_queue(li);

            litest_checkpoint!("Putting three fingers down (no movement)");
            y = 30.0;
            drag_3fg_fingers_down(dev, finger_count, y);
            litest_dispatch(li);
            litest_assert_empty_queue(li);

            litest_dispatch(li);

            litest_checkpoint!("Waiting past finger switch timeout");
            litest_timeout_finger_switch(li);

            if wait_for_timeout {
                litest_checkpoint!("Waiting past tap/3fg drag timeout");
                litest_timeout_3fg_drag(li);
                litest_assert_empty_queue(li);
            }

            litest_checkpoint!("Moving three fingers");
            drag_3fg_motion_fast(dev, finger_count, &mut y);
            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            litest_checkpoint!("Releasing three fingers");
            drag_3fg_fingers_up(dev, finger_count);
            litest_dispatch(li);
            litest_assert_empty_queue(li);

            litest_timeout_3fg_drag(li);

            litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
        },
    );
}

#[test]
fn gestures_3fg_drag_lock_resume_3fg_release_no_motion() {
    let params = drag_params().bool("wait");
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &params,
        |dev, params| {
            let li = &*dev.libinput;

            let finger_count = params.get_u32("fingers");
            let tap_enabled = params.get_bool("tap-enabled");
            let wait_for_timeout = params.get_bool("wait");

            // tap-enabled for 4fg finger count doesn't make a difference
            let expect_tap = finger_count <= 3 && tap_enabled && !wait_for_timeout;

            if !setup_3fg_drag(dev, finger_count, tap_enabled) {
                litest_not_applicable!();
            }

            litest_drain_events(li);

            litest_checkpoint!("Putting {} fingers down with motion for drag", finger_count);
            let mut y = 30.0;
            drag_3fg_fingers_down(dev, finger_count, y);

            litest_dispatch(li);
            drag_3fg_motion_escaping_swipe(dev, finger_count, &mut y);
            drain_cancelled_swipe_gesture(li);
            litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            drag_3fg_fingers_up(dev, finger_count);

            litest_dispatch(li);
            litest_assert_empty_queue(li);

            litest_checkpoint!("Putting {} fingers down again (no motion)", finger_count);
            y = 30.0;
            drag_3fg_fingers_down(dev, finger_count, y);
            litest_dispatch(li);
            litest_assert_empty_queue(li);

            litest_checkpoint!("Waiting past finger switch timeout");
            litest_timeout_finger_switch(li);

            if wait_for_timeout {
                litest_checkpoint!("Waiting past tap/3fg drag timeout");
                litest_timeout_3fg_drag(li);
                litest_assert_empty_queue(li);
            }

            litest_checkpoint!("Releasing {} fingers", finger_count);
            drag_3fg_fingers_up(dev, finger_count);
            litest_dispatch(li);

            if expect_tap {
                // If we're not waiting and tapping is enabled, this is the equivalent of a 3fg tap within the drag
                // timeout
                litest_checkpoint!("Expecting 3fg drag release");
                litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
                litest_checkpoint!("Expecting 3fg tap");
                litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Pressed);
                litest_assert_button_event(
                    li,
                    u32::from(BTN_MIDDLE),
                    LibinputButtonState::Released,
                );
            }

            litest_assert_empty_queue(li);
            litest_timeout_3fg_drag(li);

            if !expect_tap {
                litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
            }

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn gestures_3fg_drag_lock_resume_1fg_motion() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &drag_params(),
        |dev, params| {
            let li = &*dev.libinput;

            let finger_count = params.get_u32("fingers");
            let tap_enabled = params.get_bool("tap-enabled");

            if !setup_3fg_drag(dev, finger_count, tap_enabled) {
                litest_not_applicable!();
            }

            litest_drain_events(li);

            litest_checkpoint!("Putting 3 fingers down + motion to trigger 3fg drag");
            let mut y = 30.0;
            drag_3fg_fingers_down(dev, finger_count, y);

            drag_3fg_motion_escaping_swipe(dev, finger_count, &mut y);
            drain_cancelled_swipe_gesture(li);
            litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            litest_checkpoint!("Releasing 3 fingers");
            drag_3fg_fingers_up(dev, finger_count);

            litest_dispatch(li);
            litest_assert_empty_queue(li);

            litest_checkpoint!("Putting 1 finger down and moving it");
            // fingers are up, now let's put one finger down and move it
            y = 30.0;
            dev.touch_down(0, 10.0, y);
            litest_dispatch(li);
            litest_assert_empty_queue(li);

            // We need to wait until the gesture code accepts this is one finger only
            litest_timeout_finger_switch(li);

            while y < 60.0 {
                y += 2.0;
                dev.touch_move(0, 10.0, y);
                litest_dispatch(li);
            }

            litest_checkpoint!("Expecting drag button release and motion");
            litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            dev.touch_up(0);
            litest_dispatch(li);
            litest_assert_empty_queue(li);

            litest_timeout_3fg_drag(li);
        },
    );
}

#[test]
fn gestures_3fg_drag_lock_resume_2fg_scroll() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &drag_params(),
        |dev, params| {
            let li = &*dev.libinput;

            let finger_count = params.get_u32("fingers");
            let tap_enabled = params.get_bool("tap-enabled");

            if !setup_3fg_drag(dev, finger_count, tap_enabled) {
                litest_not_applicable!();
            }

            litest_drain_events(li);

            litest_checkpoint!("Putting 3 fingers down + motion to trigger 3fg drag");
            let mut y = 30.0;
            drag_3fg_fingers_down(dev, finger_count, y);

            drag_3fg_motion_escaping_swipe(dev, finger_count, &mut y);
            drain_cancelled_swipe_gesture(li);
            litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            litest_checkpoint!("Releasing 3 fingers");
            drag_3fg_fingers_up(dev, finger_count);

            litest_dispatch(li);
            litest_assert_empty_queue(li);

            litest_checkpoint!("Putting 2 fingers down and moving them");
            y = 30.0;
            dev.touch_down(0, 10.0, y);
            dev.touch_down(1, 20.0, y);
            litest_dispatch(li);
            litest_assert_empty_queue(li);

            litest_timeout_finger_switch(li);

            while y < 60.0 {
                y += 2.0;
                dev.touch_move(0, 10.0, y);
                dev.touch_move(1, 20.0, y);
                litest_dispatch(li);
            }

            litest_checkpoint!("Expecting drag button release and scroll");
            litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
            litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);

            dev.touch_up(0);
            litest_dispatch(li);
            litest_assert_empty_queue(li);

            litest_timeout_3fg_drag(li);
        },
    );
}

#[test]
fn gestures_3fg_drag_lock_resume_1fg_tap() {
    let params = Parameters::new().i32("fingers", &[3, 4]);
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &params,
        |dev, params| {
            let li = &*dev.libinput;
            let finger_count = params.get_i32("fingers");

            if litest_slot_count(dev) < 3 {
                litest_not_applicable!();
            }

            if libinput_device_config_3fg_drag_get_finger_count(&dev.libinput_device())
                < finger_count
            {
                litest_not_applicable!();
            }

            litest_enable_3fg_drag(&dev.libinput_device(), finger_count as u32);
            litest_enable_tap(&dev.libinput_device());

            litest_drain_events(li);

            litest_checkpoint!("Putting 3 fingers down for 3fg drag");
            let mut y = 30.0;
            drag_3fg_fingers_down(dev, finger_count as u32, y);

            litest_dispatch(li);

            drag_3fg_motion_escaping_swipe(dev, finger_count as u32, &mut y);
            litest_drain_events_of_type(
                li,
                &[
                    LibinputEventType::GestureHoldBegin,
                    LibinputEventType::GestureHoldEnd,
                ],
            );
            drain_cancelled_swipe_gesture(li);
            litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            litest_checkpoint!("Releasing 3 fingers");
            drag_3fg_fingers_up(dev, finger_count as u32);

            litest_dispatch(li);
            litest_assert_empty_queue(li);

            litest_checkpoint!("Tapping with 1 finger");
            // fingers are up, now let's tap with one finger
            y = 30.0;
            dev.touch_down(0, 10.0, y);
            litest_dispatch(li);
            litest_assert_empty_queue(li);
            dev.touch_up(0);
            litest_dispatch(li);

            litest_timeout_tap(li);

            litest_checkpoint!("Expecting drag release followed by 1fg tap");

            // 3fg drag lock must be cancelled
            litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
            // And a 1fg tap
            litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
            litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
            litest_assert_empty_queue(li);

            litest_timeout_3fg_drag(li);
        },
    );
}

#[test]
fn gestures_3fg_drag_fast_swipe() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &drag_params(),
        |dev, params| {
            let li = &*dev.libinput;

            let finger_count = params.get_u32("fingers");
            let tap_enabled = params.get_bool("tap-enabled");

            if !setup_3fg_drag(dev, finger_count, tap_enabled) {
                litest_not_applicable!();
            }

            litest_drain_events(li);

            let mut y = 30.0;
            drag_3fg_fingers_down(dev, finger_count, y);

            drag_3fg_motion_fast(dev, finger_count, &mut y);

            litest_drain_events_of_type(
                li,
                &[
                    LibinputEventType::GestureHoldBegin,
                    LibinputEventType::GestureHoldEnd,
                ],
            );

            let begin = next_event(li);
            litest_is_gesture_event(
                &begin,
                LibinputEventType::GestureSwipeBegin,
                finger_count as i32,
            );
            drop(begin);

            while let Some(update) = libinput_get_event(li) {
                litest_is_gesture_event(
                    &update,
                    LibinputEventType::GestureSwipeUpdate,
                    finger_count as i32,
                );
            }

            drag_3fg_fingers_up(dev, finger_count);

            litest_dispatch(li);

            let end = next_event(li);
            let gev = litest_is_gesture_event(
                &end,
                LibinputEventType::GestureSwipeEnd,
                finger_count as i32,
            );
            litest_assert!(libinput_event_gesture_get_cancelled(gev) == 0);
        },
    );
}

#[test]
fn gestures_3fg_drag_slow_start() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &drag_params(),
        |dev, params| {
            let li = &*dev.libinput;

            let finger_count = params.get_u32("fingers");
            let tap_enabled = params.get_bool("tap-enabled");

            if !setup_3fg_drag(dev, finger_count, tap_enabled) {
                litest_not_applicable!();
            }

            litest_drain_events(li);

            // Fingers are set down, then we do nothing, then we swipe fast. Because we did nothing at first even fast
            // movement must become a 3fg drag, not a swipe.
            let mut y = 30.0;
            drag_3fg_fingers_down(dev, finger_count, y);

            litest_checkpoint!("Waiting past timeout before fast finger move");
            litest_timeout_3fg_drag_or_swipe(li);

            // Now move fast
            drag_3fg_motion_fast(dev, finger_count, &mut y);

            drain_cancelled_swipe_gesture(li);
            litest_checkpoint!("Expecting button press for 3fg drag");
            litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            drag_3fg_fingers_up(dev, finger_count);

            litest_dispatch(li);
            litest_assert_empty_queue(li);

            litest_timeout_3fg_drag(li);

            litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
        },
    );
}
