// Ported from libinput 1.31.3 (MIT):
//   test/test-touchpad-tap.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `litest_add(func, required, excluded)` is `litest_for_each_device(required, excluded, ...)`,
// PORT: `litest_add_parametrized` is `litest_for_each_device_params`, `litest_add_for_device` is `litest_with_device`.
// PORT: `LITEST_NOT_APPLICABLE` is an early return from the per-device closure. Every test keeps its upstream
// PORT: START_TEST name; the helpers below (`button_for_fingers`, `fingers_down`, `fingers_up`) are not upstream
// PORT: functions, they stand for the `switch (nfingers)` blocks with `_fallthrough_` that upstream repeats inline.

mod support;

use hypertk_evdev::*;
use hypertk_libinput::libinput::*;
use hypertk_libinput::libinput_private::Libinput;
use support::*;

const PRESSED: LibinputButtonState = LibinputButtonState::Pressed;
const RELEASED: LibinputButtonState = LibinputButtonState::Released;
const LEFT: u32 = BTN_LEFT as u32;
const RIGHT: u32 = BTN_RIGHT as u32;
const MIDDLE: u32 = BTN_MIDDLE as u32;

/// The `switch (nfingers) { case 1: button = BTN_LEFT; ... default: litest_abort_msg(...) }` block.
fn button_for_fingers(nfingers: i32) -> u32 {
    match nfingers {
        1 => LEFT,
        2 => RIGHT,
        3 => MIDDLE,
        _ => litest_abort_msg!("Unexpected number of fingers ({})", nfingers),
    }
}

/// The `switch (nfingers) { case 3: litest_touch_down(dev, first + 2, 60, 30); _fallthrough_; ... }` block:
/// slots `first + 2`, `first + 1` and `first` go down at x 60, 50 and 40.
fn fingers_down_from(dev: &LitestDevice, nfingers: i32, first: u32) {
    if nfingers >= 3 {
        dev.touch_down(first + 2, 60.0, 30.0);
    }
    if nfingers >= 2 {
        dev.touch_down(first + 1, 50.0, 30.0);
    }
    if nfingers >= 1 {
        dev.touch_down(first, 40.0, 30.0);
    }
}

/// The `switch (nfingers) { case 3: litest_touch_up(dev, first + 2); _fallthrough_; ... }` block.
fn fingers_up_from(dev: &LitestDevice, nfingers: i32, first: u32) {
    if nfingers >= 3 {
        dev.touch_up(first + 2);
    }
    if nfingers >= 2 {
        dev.touch_up(first + 1);
    }
    if nfingers >= 1 {
        dev.touch_up(first);
    }
}

fn fingers_down(dev: &LitestDevice, nfingers: i32) {
    fingers_down_from(dev, nfingers, 0);
}

fn fingers_up(dev: &LitestDevice, nfingers: i32) {
    fingers_up_from(dev, nfingers, 0);
}

/// `event = libinput_get_event(li); ptrev = litest_is_button_event(event, button, state);
/// time = libinput_event_pointer_get_time(ptrev); libinput_event_destroy(event);`
#[track_caller]
fn button_event_time(li: &Libinput, button: u32, state: LibinputButtonState) -> u32 {
    let event = libinput_get_event(li).expect("event");
    let ptrev = litest_is_button_event(&event, button, state);
    libinput_event_pointer_get_time(ptrev)
}

/// The same with `libinput_event_pointer_get_time_usec`.
#[track_caller]
fn button_event_time_usec(li: &Libinput, button: u32, state: LibinputButtonState) -> u64 {
    let event = libinput_get_event(li).expect("event");
    let ptrev = litest_is_button_event(&event, button, state);
    libinput_event_pointer_get_time_usec(ptrev)
}

/// `litest_test_param_get_i32(test_env->params, "map")` as the enum.
fn tap_map_param(p: &TestParams) -> LibinputConfigTapButtonMap {
    match p.get_i32("map") {
        0 => LibinputConfigTapButtonMap::Lrm,
        1 => LibinputConfigTapButtonMap::Lmr,
        map => litest_abort_msg!("Invalid map range {}", map),
    }
}

/// `"map", 'I', 2, litest_named_i32(LIBINPUT_CONFIG_TAP_MAP_LRM, "LRM"), litest_named_i32(LIBINPUT_CONFIG_TAP_MAP_LMR, "LMR")`
fn map_params() -> Parameters {
    Parameters::new().named_i32(
        "map",
        &[
            Named::new(LibinputConfigTapButtonMap::Lrm as i32, "LRM"),
            Named::new(LibinputConfigTapButtonMap::Lmr as i32, "LMR"),
        ],
    )
}

/// `"fingers", 'i', 3, 1, 2, 3, "taps", 'i', 3, 3, 4, 5`
fn fingers_taps_params() -> Parameters {
    Parameters::new()
        .i32("fingers", &[1, 2, 3])
        .i32("taps", &[3, 4, 5])
}

/// `"fingers", 'i', 3, 1, 2, 3`
fn fingers_params() -> Parameters {
    Parameters::new().i32("fingers", &[1, 2, 3])
}

/// `"fingers_1st", 'i', 3, 1, 2, 3, "fingers_2nd", 'i', 3, 1, 2, 3`
fn fingers_1st_2nd_params() -> Parameters {
    Parameters::new()
        .i32("fingers_1st", &[1, 2, 3])
        .i32("fingers_2nd", &[1, 2, 3])
}

/// `"which", 'I', n, litest_named_i32(0, "first"), ...`
fn which_params(n: usize) -> Parameters {
    const NAMES: [&str; 4] = ["first", "second", "third", "fourth"];
    let values: Vec<Named> = NAMES
        .iter()
        .take(n)
        .enumerate()
        .map(|(i, name)| Named::new(i as i32, name))
        .collect();
    Parameters::new().named_i32("which", &values)
}

/// `struct axis_replacement axes[] = { { ABS_MT_PRESSURE, 75 }, { -1, 0 } };`
const PALM_AXES: [AxisReplacement; 1] = [AxisReplacement {
    evcode: ABS_MT_PRESSURE,
    value: 75.0,
}];

#[test]
fn touchpad_1fg_tap() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_up(0);

        litest_dispatch(li);

        litest_assert_button_event(li, LEFT, PRESSED);
        litest_timeout_tap(li);
        litest_assert_button_event(li, LEFT, RELEASED);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_doubletap() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_ANY,
        &fingers_1st_2nd_params(),
        |dev, p| {
            let li = &dev.libinput;
            let nfingers = p.get_i32("fingers_1st");
            let nfingers2 = p.get_i32("fingers_2nd");

            if nfingers > litest_slot_count(dev) {
                litest_not_applicable!();
            }
            if nfingers2 > litest_slot_count(dev) {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);
            let button2 = button_for_fingers(nfingers2);

            litest_drain_events(li);

            // one to three finger down, all fingers up, repeat with possibly different number of fingers -> two
            // button event pairs
            fingers_down(dev, nfingers);
            msleep(10);
            fingers_up(dev, nfingers);
            msleep(10);

            fingers_down(dev, nfingers2);
            msleep(10);
            fingers_up(dev, nfingers2);

            litest_timeout_tap(li);

            let mut oldtime = button_event_time(li, button, PRESSED);

            let mut curtime = button_event_time(li, button, RELEASED);
            litest_assert_int_lt!(oldtime, curtime);

            curtime = button_event_time(li, button2, PRESSED);
            litest_assert_int_lt!(oldtime, curtime);
            oldtime = curtime;

            curtime = button_event_time(li, button2, RELEASED);
            litest_assert_int_lt!(oldtime, curtime);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_multitap() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_ANY,
        &fingers_taps_params(),
        |dev, p| {
            let li = &dev.libinput;
            let mut oldtime = 0u32;
            let nfingers = p.get_i32("fingers");
            let range = p.get_i32("taps");

            if nfingers > litest_slot_count(dev) {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_enable_drag_lock(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);

            litest_drain_events(li);

            for _ntaps in 0..=range {
                fingers_down(dev, nfingers);
                fingers_up(dev, nfingers);

                litest_dispatch(li);
                msleep(10);
            }

            litest_timeout_tapndrag(li);

            for _ntaps in 0..=range {
                let mut curtime = button_event_time(li, button, PRESSED);
                litest_assert_int_gt!(curtime, oldtime);

                curtime = button_event_time(li, button, RELEASED);
                litest_assert_int_ge!(curtime, oldtime);
                oldtime = curtime;
            }
            litest_timeout_tapndrag(li);
            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_multitap_n_drag_move() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_ANY,
        &fingers_taps_params(),
        |dev, p| {
            let li = &dev.libinput;
            let mut oldtime = 0u32;
            let nfingers = p.get_i32("fingers");
            let range = p.get_i32("taps");

            if nfingers > litest_slot_count(dev) {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_enable_drag_lock(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);

            litest_drain_events(li);

            for _ntaps in 0..=range {
                fingers_down(dev, nfingers);
                fingers_up(dev, nfingers);
                litest_dispatch(li);
                msleep(10);
            }

            litest_dispatch(li);
            dev.touch_down(0, 50.0, 50.0);
            dev.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
            litest_dispatch(li);

            for _ntaps in 0..range {
                let mut curtime = button_event_time(li, button, PRESSED);
                litest_assert_int_gt!(curtime, oldtime);

                curtime = button_event_time(li, button, RELEASED);
                litest_assert_int_ge!(curtime, oldtime);
                oldtime = curtime;
            }

            let curtime = button_event_time(li, button, PRESSED);
            litest_assert_int_gt!(curtime, oldtime);

            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            dev.touch_up(0);
            litest_timeout_tapndrag(li);
            litest_assert_button_event(li, button, RELEASED);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_multitap_n_drag_2fg() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &fingers_taps_params(),
        |dev, p| {
            let li = &dev.libinput;
            let mut oldtime = 0u32;
            let nfingers = p.get_i32("fingers");
            let range = p.get_i32("taps");

            if dev.evdev().has_property(INPUT_PROP_SEMI_MT) {
                litest_not_applicable!();
            }

            if nfingers > litest_slot_count(dev) {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_enable_drag_lock(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);

            litest_drain_events(li);

            for _ntaps in 0..=range {
                fingers_down(dev, nfingers);
                fingers_up(dev, nfingers);

                litest_dispatch(li);
                msleep(10);
            }

            litest_dispatch(li);
            dev.touch_down(0, 50.0, 50.0);
            dev.touch_move_to(0, 50.0, 50.0, 30.0, 50.0, 10);
            dev.touch_down(1, 70.0, 50.0);
            litest_dispatch(li);

            for _ntaps in 0..range {
                let mut curtime = button_event_time(li, button, PRESSED);
                litest_assert_int_gt!(curtime, oldtime);

                curtime = button_event_time(li, button, RELEASED);
                litest_assert_int_ge!(curtime, oldtime);
                oldtime = curtime;
            }

            let curtime = button_event_time(li, button, PRESSED);
            litest_assert_int_gt!(curtime, oldtime);

            dev.touch_move_to(1, 70.0, 50.0, 90.0, 50.0, 10);

            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            dev.touch_up(1);
            dev.touch_up(0);
            litest_timeout_tapndrag(li);
            litest_assert_button_event(li, button, RELEASED);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_multitap_n_drag_click() {
    litest_for_each_device_params(
        LITEST_CLICKPAD,
        LITEST_ANY,
        &fingers_taps_params(),
        |dev, p| {
            let li = &dev.libinput;
            let mut oldtime = 0u32;
            let nfingers = p.get_i32("fingers");
            let range = p.get_i32("taps");

            if nfingers > litest_slot_count(dev) {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_enable_drag_lock(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);

            litest_drain_events(li);

            for _ntaps in 0..=range {
                fingers_down(dev, nfingers);
                fingers_up(dev, nfingers);

                litest_dispatch(li);
                msleep(10);
            }

            dev.touch_down(0, 50.0, 50.0);
            litest_dispatch(li);
            dev.button_click(BTN_LEFT, true);
            dev.button_click(BTN_LEFT, false);
            litest_dispatch(li);

            for _ntaps in 0..=range {
                let mut curtime = button_event_time(li, button, PRESSED);
                litest_assert_int_gt!(curtime, oldtime);

                curtime = button_event_time(li, button, RELEASED);
                litest_assert_int_ge!(curtime, oldtime);
                oldtime = curtime;
            }

            litest_assert_button_event(li, LEFT, PRESSED);
            litest_assert_button_event(li, LEFT, RELEASED);
            dev.touch_up(0);
            litest_timeout_tapndrag(li);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_multitap_timeout() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_ANY,
        &fingers_taps_params(),
        |dev, p| {
            let li = &dev.libinput;
            let nfingers = p.get_i32("fingers");
            let range = p.get_i32("taps");

            if nfingers > litest_slot_count(dev) {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_enable_drag_lock(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);

            litest_drain_events(li);

            for _ntaps in 0..=range {
                fingers_down(dev, nfingers);
                msleep(10);
                fingers_up(dev, nfingers);

                litest_dispatch(li);
                msleep(10);
            }

            litest_timeout_tapndrag(li);

            for _ntaps in 0..=range {
                let ptime = button_event_time(li, button, PRESSED);
                let rtime = button_event_time(li, button, RELEASED);
                litest_assert_int_lt!(ptime, rtime);
            }

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_multitap_n_drag_timeout() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_ANY,
        &fingers_taps_params(),
        |dev, p| {
            let li = &dev.libinput;
            let mut oldtime = 0u32;
            let nfingers = p.get_i32("fingers");
            let range = p.get_i32("taps");

            if nfingers > litest_slot_count(dev) {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_enable_drag_lock(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);

            litest_drain_events(li);

            for _ntaps in 0..=range {
                fingers_down(dev, nfingers);
                msleep(10);
                fingers_up(dev, nfingers);

                litest_dispatch(li);
                msleep(10);
            }

            litest_dispatch(li);
            dev.touch_down(0, 50.0, 50.0);

            litest_timeout_tap(li);

            for _ntaps in 0..range {
                let mut curtime = button_event_time(li, button, PRESSED);
                litest_assert_int_gt!(curtime, oldtime);

                curtime = button_event_time(li, button, RELEASED);
                litest_assert_int_gt!(curtime, oldtime);
                oldtime = curtime;
            }

            let curtime = button_event_time(li, button, PRESSED);
            litest_assert_int_gt!(curtime, oldtime);

            dev.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);

            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            dev.touch_up(0);
            litest_timeout_tapndrag(li);
            litest_assert_button_event(li, button, RELEASED);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_multitap_n_drag_high_delay() {
    let params = Parameters::new()
        .i32("fingers", &[1, 2, 3])
        .i32("taps", &[1, 2, 3]);
    litest_for_each_device_params(LITEST_TOUCHPAD, LITEST_ANY, &params, |dev, p| {
        let li = &dev.libinput;
        let nfingers = p.get_i32("fingers");
        let range = p.get_i32("taps");

        if nfingers > litest_slot_count(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_enable_drag_lock(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        let button = button_for_fingers(nfingers);

        litest_drain_events(li);

        for _ntaps in 0..=range {
            // Tap timeout is 180ms after a touch or release. Make sure we go over 180ms for touch+release, but
            // stay under 180ms for each single event.
            fingers_down(dev, nfingers);
            litest_dispatch(li);
            msleep(100);

            fingers_up(dev, nfingers);
            litest_dispatch(li);
            msleep(100);
        }

        litest_dispatch(li);
        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 50.0, 70.0, 10);
        litest_dispatch(li);

        for _ntaps in 0..range {
            litest_assert_button_event(li, button, PRESSED);
            litest_assert_button_event(li, button, RELEASED);
        }

        litest_assert_button_event(li, button, PRESSED);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        dev.touch_up(0);
        litest_timeout_tapndrag(li);
        litest_assert_button_event(li, button, RELEASED);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_multitap_n_drag_tap() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_ANY,
        &fingers_taps_params(),
        |dev, p| {
            let li = &dev.libinput;
            let mut oldtime = 0u32;
            let nfingers = p.get_i32("fingers");
            let range = p.get_i32("taps");

            if nfingers > litest_slot_count(dev) {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_enable_drag_lock(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);

            litest_drain_events(li);

            for _ntaps in 0..=range {
                fingers_down(dev, nfingers);
                msleep(10);
                fingers_up(dev, nfingers);

                litest_dispatch(li);
                msleep(10);
            }

            litest_dispatch(li);
            dev.touch_down(0, 50.0, 50.0);
            litest_timeout_tap(li);

            for _ntaps in 0..range {
                let mut curtime = button_event_time(li, button, PRESSED);
                litest_assert_int_gt!(curtime, oldtime);

                curtime = button_event_time(li, button, RELEASED);
                litest_assert_int_ge!(curtime, oldtime);
                oldtime = curtime;
            }

            let curtime = button_event_time(li, button, PRESSED);
            litest_assert_int_gt!(curtime, oldtime);

            dev.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);

            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            dev.touch_up(0);
            dev.touch_down(0, 70.0, 50.0);
            dev.touch_up(0);
            litest_assert_button_event(li, button, RELEASED);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_multitap_n_drag_tap_click() {
    litest_for_each_device_params(
        LITEST_CLICKPAD,
        LITEST_ANY,
        &fingers_taps_params(),
        |dev, p| {
            let li = &dev.libinput;
            let mut oldtime = 0u32;
            let nfingers = p.get_i32("fingers");
            let range = p.get_i32("taps");

            if nfingers > litest_slot_count(dev) {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_enable_drag_lock(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);

            litest_drain_events(li);

            for _ntaps in 0..=range {
                fingers_down(dev, nfingers);
                msleep(10);
                fingers_up(dev, nfingers);

                litest_dispatch(li);
                msleep(10);
            }

            litest_dispatch(li);
            dev.touch_down(0, 50.0, 50.0);
            litest_timeout_tap(li);

            for _ntaps in 0..range {
                let mut curtime = button_event_time(li, button, PRESSED);
                litest_assert_int_gt!(curtime, oldtime);

                curtime = button_event_time(li, button, RELEASED);
                litest_assert_int_ge!(curtime, oldtime);
                oldtime = curtime;
            }

            let curtime = button_event_time(li, button, PRESSED);
            litest_assert_int_gt!(curtime, oldtime);

            dev.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);

            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            dev.touch_up(0);
            dev.touch_down(0, 70.0, 50.0);
            dev.button_click(BTN_LEFT, true);
            dev.button_click(BTN_LEFT, false);
            litest_dispatch(li);

            litest_assert_button_event(li, button, RELEASED);

            // the physical click
            litest_assert_button_event(li, LEFT, PRESSED);
            litest_assert_button_event(li, LEFT, RELEASED);
            dev.touch_up(0);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_tap_n_drag() {
    litest_for_each_device_params(LITEST_TOUCHPAD, LITEST_ANY, &fingers_params(), |dev, p| {
        let li = &dev.libinput;
        let nfingers = p.get_i32("fingers");

        if nfingers > litest_slot_count(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_drag_lock(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        let button = button_for_fingers(nfingers);

        litest_drain_events(li);

        fingers_down(dev, nfingers);
        fingers_up(dev, nfingers);
        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 80.0, 80.0, 20);

        litest_dispatch(li);

        litest_assert_button_event(li, button, PRESSED);

        litest_dispatch(li);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        dev.touch_up(0);

        // don't use helper functions here, we expect the event be available immediately, not after a timeout
        // that the helper functions may trigger.
        litest_dispatch(li);
        let event = litest_assert_notnull!(libinput_get_event(li));
        litest_is_button_event(&event, button, RELEASED);
        drop(event);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_tap_n_drag_draglock() {
    litest_for_each_device_params(LITEST_TOUCHPAD, LITEST_ANY, &fingers_params(), |dev, p| {
        let li = &dev.libinput;
        let nfingers = p.get_i32("fingers");

        if nfingers > litest_slot_count(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_enable_drag_lock(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        let button = button_for_fingers(nfingers);

        litest_drain_events(li);

        fingers_down(dev, nfingers);
        fingers_up(dev, nfingers);
        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 80.0, 80.0, 20);
        dev.touch_up(0);

        litest_dispatch(li);

        litest_assert_button_event(li, button, PRESSED);

        litest_dispatch(li);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        // lift finger, set down again, should continue dragging
        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 80.0, 80.0, 20);
        dev.touch_up(0);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        litest_timeout_tap(li);

        litest_assert_button_event(li, button, RELEASED);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_tap_n_drag_draglock_tap() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_ANY,
        &fingers_1st_2nd_params(),
        |dev, p| {
            let li = &dev.libinput;
            let nfingers = p.get_i32("fingers_1st");
            let nfingers2 = p.get_i32("fingers_2nd");

            if nfingers > litest_slot_count(dev) {
                litest_not_applicable!();
            }

            if nfingers2 > litest_slot_count(dev) {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_enable_drag_lock(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);

            litest_drain_events(li);

            fingers_down(dev, nfingers);
            fingers_up(dev, nfingers);
            dev.touch_down(0, 50.0, 50.0);
            dev.touch_move_to(0, 50.0, 50.0, 80.0, 80.0, 20);
            dev.touch_up(0);

            litest_dispatch(li);

            litest_assert_button_event(li, button, PRESSED);

            litest_dispatch(li);

            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            // lift finger, set down again, should continue dragging
            dev.touch_down(0, 50.0, 50.0);
            dev.touch_move_to(0, 50.0, 50.0, 80.0, 80.0, 20);

            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            dev.touch_up(0);

            fingers_down(dev, nfingers2);
            fingers_up(dev, nfingers2);

            litest_assert_button_event(li, button, RELEASED);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_tap_n_drag_draglock_tap_click() {
    litest_for_each_device_params(LITEST_CLICKPAD, LITEST_ANY, &fingers_params(), |dev, p| {
        let li = &dev.libinput;
        let nfingers = p.get_i32("fingers");

        if nfingers > litest_slot_count(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_enable_drag_lock(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        let button = button_for_fingers(nfingers);

        litest_drain_events(li);

        fingers_down(dev, nfingers);
        fingers_up(dev, nfingers);
        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 80.0, 80.0, 20);
        litest_dispatch(li);

        litest_assert_button_event(li, button, PRESSED);

        litest_dispatch(li);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        dev.touch_up(0);
        dev.touch_down(0, 50.0, 50.0);
        dev.button_click(BTN_LEFT, true);
        dev.button_click(BTN_LEFT, false);
        litest_dispatch(li);

        litest_assert_button_event(li, button, RELEASED);

        // the physical click
        litest_assert_button_event(li, LEFT, PRESSED);
        litest_assert_button_event(li, LEFT, RELEASED);
        dev.touch_up(0);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_tap_n_drag_draglock_timeout() {
    litest_for_each_device_params(LITEST_TOUCHPAD, LITEST_ANY, &fingers_params(), |dev, p| {
        let li = &dev.libinput;
        let nfingers = p.get_i32("fingers");

        if nfingers > litest_slot_count(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_enable_drag_lock(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        let button = button_for_fingers(nfingers);

        litest_drain_events(li);

        fingers_down(dev, nfingers);
        fingers_up(dev, nfingers);
        dev.touch_down(0, 50.0, 50.0);
        litest_timeout_tap(li);

        litest_assert_button_event(li, button, PRESSED);

        litest_assert_empty_queue(li);
        dev.touch_up(0);
        litest_timeout_tapndrag(li);
        litest_assert_button_event(li, button, RELEASED);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_tap_n_drag_draglock_sticky() {
    litest_for_each_device_params(LITEST_TOUCHPAD, LITEST_ANY, &fingers_params(), |dev, p| {
        let li = &dev.libinput;
        let nfingers = p.get_i32("fingers");

        if nfingers > litest_slot_count(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_enable_drag_lock_sticky(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        let button = button_for_fingers(nfingers);

        litest_drain_events(li);

        fingers_down(dev, nfingers);
        fingers_up(dev, nfingers);
        dev.touch_down(0, 50.0, 50.0);
        litest_timeout_tap(li);

        litest_assert_button_event(li, button, PRESSED);

        litest_assert_empty_queue(li);
        dev.touch_up(0);

        litest_timeout_tapndrag(li);
        litest_assert_empty_queue(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_up(0);
        litest_assert_button_event(li, button, RELEASED);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_tap_n_drag_2fg() {
    // Test: tap with 1-3 fingers (multiple times), then a 1fg move followed by a second finger down and *both*
    // fingers moving. This is a special behavior catering for the use-case when a user needs a second finger
    // down to "hold" the drag while resetting the first finger. Even though it's 2fg movement, we expect it to
    // behave like a 1fg drag. This behavior may change in the future.
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &fingers_params(),
        |dev, p| {
            let li = &dev.libinput;
            let nfingers = p.get_i32("fingers");

            if nfingers > litest_slot_count(dev) {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_disable_drag_lock(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);

            litest_drain_events(li);

            fingers_down(dev, nfingers);
            fingers_up(dev, nfingers);
            dev.touch_down(0, 30.0, 70.0);
            litest_timeout_tap(li);
            dev.touch_down(1, 80.0, 70.0);
            dev.touch_move_to(0, 30.0, 70.0, 30.0, 30.0, 10);
            litest_dispatch(li);

            litest_assert_button_event(li, button, PRESSED);

            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            dev.touch_up(0);
            dev.touch_up(1);

            litest_assert_button_event(li, button, RELEASED);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_tap_n_drag_2fg_scroll() {
    // Test: tap with 1-3 fingers, then immediate 2fg scroll. We expect this to be a tap followed by a scroll.
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &fingers_params(),
        |dev, p| {
            let li = &dev.libinput;
            let nfingers = p.get_i32("fingers");

            if nfingers > litest_slot_count(dev) {
                litest_not_applicable!();
            }

            litest_enable_2fg_scroll(dev);
            litest_enable_tap(&dev.libinput_device());
            litest_disable_drag_lock(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);

            litest_drain_events(li);

            fingers_down(dev, nfingers);
            fingers_up(dev, nfingers);

            // Two fingers down + move to trigger scrolling
            litest_dispatch(li);
            dev.touch_down(0, 50.0, 50.0);
            dev.touch_down(1, 70.0, 50.0);
            litest_dispatch(li);
            dev.touch_move_two_touches(50.0, 50.0, 70.0, 50.0, 0.0, 20.0, 10);
            litest_dispatch(li);
            dev.touch_up(0);
            dev.touch_up(1);
            litest_dispatch(li);

            litest_assert_button_event(li, button, PRESSED);
            litest_assert_button_event(li, button, RELEASED);

            litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_tap_n_drag_draglock_2fg_scroll() {
    // Test: tap with 1-3 fingers, trigger drag-lock, then immediate 2fg scroll. We expect this to be a
    // tap-and-drag followed by a scroll.
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &fingers_params(),
        |dev, p| {
            let li = &dev.libinput;
            let nfingers = p.get_i32("fingers");

            if nfingers > litest_slot_count(dev) {
                litest_not_applicable!();
            }

            litest_enable_2fg_scroll(dev);
            litest_enable_tap(&dev.libinput_device());
            litest_enable_drag_lock(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);

            litest_drain_events(li);

            fingers_down(dev, nfingers);
            fingers_up(dev, nfingers);

            // Drag with one finger
            dev.touch_down(0, 50.0, 50.0);
            dev.touch_move_to(0, 50.0, 50.0, 50.0, 70.0, 10);

            litest_assert_button_event(li, button, PRESSED);
            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            // Release finger to trigger drag-lock
            dev.touch_up(0);

            // Two fingers down + move to trigger scrolling
            litest_dispatch(li);
            dev.touch_down(0, 50.0, 50.0);
            dev.touch_down(1, 70.0, 50.0);
            litest_dispatch(li);
            dev.touch_move_two_touches(50.0, 50.0, 70.0, 50.0, 0.0, 20.0, 10);
            litest_dispatch(li);
            dev.touch_up(0);
            dev.touch_up(1);
            litest_dispatch(li);

            litest_assert_button_event(li, button, RELEASED);

            litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_tap_n_drag_3fg_btntool() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH | LITEST_APPLE_CLICKPAD,
        &fingers_params(),
        |dev, p| {
            let li = &dev.libinput;
            let nfingers = p.get_i32("fingers");

            if litest_slot_count(dev) > 2 || !dev.evdev().has_event_code(EV_KEY, BTN_TOOL_TRIPLETAP)
            {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);

            litest_drain_events(li);

            match nfingers {
                3 => {
                    dev.touch_down(0, 40.0, 30.0);
                    dev.touch_down(1, 50.0, 30.0);
                    dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 1);
                    dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
                    dev.event(EV_SYN, SYN_REPORT, 0);
                }
                2 => {
                    dev.touch_down(1, 50.0, 30.0);
                    dev.touch_down(0, 40.0, 30.0);
                }
                1 => dev.touch_down(0, 40.0, 30.0),
                _ => {}
            }
            if nfingers >= 3 {
                dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 0);
                dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 1);
                dev.event(EV_SYN, SYN_REPORT, 0);
            }
            if nfingers >= 2 {
                dev.touch_up(1);
            }
            if nfingers >= 1 {
                dev.touch_up(0);
            }
            dev.touch_down(0, 30.0, 70.0);
            litest_timeout_tap(li);
            dev.touch_down(1, 80.0, 90.0);
            dev.touch_move_to(0, 30.0, 70.0, 30.0, 30.0, 5);
            litest_dispatch(li);

            litest_assert_button_event(li, button, PRESSED);

            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            // Putting down a third finger should end the drag
            dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 1);
            dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);

            litest_assert_button_event(li, button, RELEASED);

            // Releasing the fingers should not cause any events
            dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 0);
            dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            dev.touch_up(1);
            dev.touch_up(0);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_tap_n_drag_3fg() {
    // Test: tap with 1-3 fingers (multiple times), then a 1fg move followed by a second finger down and *both*
    // fingers moving. This is a special behavior catering for the use-case when a user needs a second finger
    // down to "hold" the drag while resetting the first finger. Even though it's 2fg movement, we expect it to
    // behave like a 1fg drag. This behavior may change in the future.
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &fingers_params(),
        |dev, p| {
            let li = &dev.libinput;
            let nfingers = p.get_i32("fingers");

            if litest_slot_count(dev) < 3 {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);

            litest_drain_events(li);

            fingers_down(dev, nfingers);
            fingers_up(dev, nfingers);
            // 1fg down triggers the drag
            dev.touch_down(0, 30.0, 70.0);
            litest_timeout_tap(li);
            // 2fg is allowed now without cancelling the drag
            dev.touch_down(1, 80.0, 90.0);
            dev.touch_move_to(0, 30.0, 70.0, 30.0, 30.0, 10);
            litest_dispatch(li);

            litest_assert_button_event(li, button, PRESSED);

            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            // Putting down a third finger should end the drag
            dev.touch_down(2, 50.0, 50.0);

            litest_dispatch(li);

            litest_assert_button_event(li, button, RELEASED);

            // Releasing the fingers should not cause any events
            dev.touch_up(2);
            dev.touch_up(1);
            dev.touch_up(0);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_tap_n_drag_3fg_swipe() {
    // Test: tap with 1-3 fingers, then immediate 3fg swipe. We expect this to be a tap followed by a swipe.
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &fingers_params(),
        |dev, p| {
            let li = &dev.libinput;
            let nfingers = p.get_i32("fingers");

            if litest_slot_count(dev) < 3 {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);

            litest_drain_events(li);

            fingers_down(dev, nfingers);
            fingers_up(dev, nfingers);

            dev.touch_down(0, 30.0, 50.0);
            dev.touch_down(1, 50.0, 50.0);
            dev.touch_down(2, 80.0, 50.0);
            litest_dispatch(li);
            dev.touch_move_three_touches(30.0, 50.0, 50.0, 50.0, 80.0, 50.0, 0.0, 20.0, 10);
            litest_dispatch(li);

            litest_assert_button_event(li, button, PRESSED);
            litest_assert_button_event(li, button, RELEASED);

            litest_assert_gesture_event(li, LibinputEventType::GestureSwipeBegin, 3);
            litest_assert_only_typed_events(li, LibinputEventType::GestureSwipeUpdate);

            dev.touch_up(2);
            dev.touch_up(1);
            dev.touch_up(0);
            litest_assert_gesture_event(li, LibinputEventType::GestureSwipeEnd, 3);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_tap_n_drag_draglock_3fg_swipe() {
    // Test: tap with 1-3 fingers, trigger drag-lock, then immediate 3fg swipe. We expect this to be a
    // tap-and-drag followed by a swipe.
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &fingers_params(),
        |dev, p| {
            let li = &dev.libinput;
            let nfingers = p.get_i32("fingers");

            if litest_slot_count(dev) < 3 {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_enable_drag_lock(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);

            litest_drain_events(li);

            fingers_down(dev, nfingers);
            fingers_up(dev, nfingers);

            // Drag with one finger
            dev.touch_down(0, 50.0, 50.0);
            dev.touch_move_to(0, 50.0, 50.0, 50.0, 70.0, 10);

            litest_assert_button_event(li, button, PRESSED);
            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            // Release finger to trigger drag-lock
            dev.touch_up(0);

            dev.touch_down(0, 30.0, 50.0);
            dev.touch_down(1, 50.0, 50.0);
            dev.touch_down(2, 80.0, 50.0);
            litest_dispatch(li);
            dev.touch_move_three_touches(30.0, 50.0, 50.0, 50.0, 80.0, 50.0, 0.0, 20.0, 10);
            litest_dispatch(li);

            litest_assert_button_event(li, button, RELEASED);

            litest_assert_gesture_event(li, LibinputEventType::GestureSwipeBegin, 3);
            litest_assert_only_typed_events(li, LibinputEventType::GestureSwipeUpdate);

            dev.touch_up(2);
            dev.touch_up(1);
            dev.touch_up(0);
            litest_assert_gesture_event(li, LibinputEventType::GestureSwipeEnd, 3);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_2fg_tap() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH | LITEST_SEMI_MT,
        &map_params(),
        |dev, p| {
            let li = &dev.libinput;
            let map = tap_map_param(p);

            litest_enable_tap(&dev.libinput_device());
            litest_set_tap_map(&dev.libinput_device(), map);
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = match map {
                LibinputConfigTapButtonMap::Lrm => RIGHT,
                LibinputConfigTapButtonMap::Lmr => MIDDLE,
            };

            litest_drain_events(li);

            dev.touch_down(0, 50.0, 50.0);
            dev.touch_down(1, 70.0, 70.0);
            dev.touch_up(0);
            dev.touch_up(1);

            litest_timeout_tap(li);

            let ptime = button_event_time_usec(li, button, PRESSED);
            let rtime = button_event_time_usec(li, button, RELEASED);

            litest_assert_int_lt!(ptime, rtime);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_2fg_tap_inverted() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &map_params(),
        |dev, p| {
            let li = &dev.libinput;
            let map = tap_map_param(p);

            litest_enable_tap(&dev.libinput_device());
            litest_set_tap_map(&dev.libinput_device(), map);
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = match map {
                LibinputConfigTapButtonMap::Lrm => RIGHT,
                LibinputConfigTapButtonMap::Lmr => MIDDLE,
            };

            litest_drain_events(li);

            dev.touch_down(0, 50.0, 50.0);
            dev.touch_down(1, 70.0, 70.0);
            dev.touch_up(1);
            dev.touch_up(0);

            litest_timeout_tap(li);

            let ptime = button_event_time_usec(li, button, PRESSED);
            let rtime = button_event_time_usec(li, button, RELEASED);

            litest_assert_int_lt!(ptime, rtime);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_2fg_tap_move_on_release() {
    litest_for_each_device(
        LITEST_TOUCHPAD | LITEST_SEMI_MT,
        LITEST_SINGLE_TOUCH,
        |dev| {
            let li = &dev.libinput;

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());
            litest_drain_events(li);

            dev.touch_down(0, 50.0, 50.0);
            dev.touch_down(1, 70.0, 70.0);

            dev.push_event_frame();
            dev.touch_move(0, 55.0, 55.0);
            dev.touch_up(1);
            dev.pop_event_frame();

            dev.touch_up(0);

            litest_dispatch(li);

            litest_assert_button_event(li, RIGHT, PRESSED);
            litest_assert_button_event(li, RIGHT, RELEASED);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_2fg_tap_n_hold_first() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_down(1, 70.0, 70.0);
        dev.touch_up(1);

        litest_dispatch(li);

        litest_assert_empty_queue(li);
        litest_timeout_tap(li);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_2fg_tap_n_hold_second() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_down(1, 70.0, 70.0);
        dev.touch_up(0);

        litest_dispatch(li);

        litest_assert_empty_queue(li);
        litest_timeout_tap(li);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_2fg_tap_quickrelease() {
    litest_for_each_device(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH | LITEST_SEMI_MT,
        |dev| {
            let li = &dev.libinput;

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());
            litest_drain_events(li);

            dev.touch_down(0, 50.0, 50.0);
            dev.touch_down(1, 70.0, 70.0);
            dev.event(EV_ABS, ABS_MT_SLOT, 0);
            dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
            dev.event(EV_ABS, ABS_MT_SLOT, 1);
            dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
            dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
            dev.event(EV_KEY, BTN_TOUCH, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);

            litest_dispatch(li);

            litest_assert_button_event(li, RIGHT, PRESSED);
            litest_timeout_tap(li);
            litest_assert_button_event(li, RIGHT, RELEASED);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_1fg_tap_click() {
    litest_for_each_device(LITEST_TOUCHPAD | LITEST_BUTTON, LITEST_CLICKPAD, |dev| {
        let li = &dev.libinput;

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        // Finger down, finger up -> tap button press
        // Physical button click -> no button press/release
        // Tap timeout -> tap button release
        dev.touch_down(0, 50.0, 50.0);
        dev.touch_up(0);
        dev.event(EV_KEY, BTN_LEFT, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        dev.event(EV_KEY, BTN_LEFT, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_timeout_tap(li);

        litest_assert_button_event(li, LEFT, PRESSED);
        litest_assert_button_event(li, LEFT, RELEASED);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_2fg_tap_click() {
    litest_for_each_device(
        LITEST_TOUCHPAD | LITEST_BUTTON,
        LITEST_SINGLE_TOUCH | LITEST_CLICKPAD,
        |dev| {
            let li = &dev.libinput;

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());
            litest_drain_events(li);

            // two fingers down, left button click, fingers up -> one left button, one right button event pair
            dev.touch_down(0, 50.0, 50.0);
            dev.touch_down(1, 70.0, 50.0);
            dev.event(EV_KEY, BTN_LEFT, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            dev.event(EV_KEY, BTN_LEFT, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);
            dev.touch_up(1);
            dev.touch_up(0);

            litest_dispatch(li);

            litest_assert_button_event(li, LEFT, PRESSED);
            litest_assert_button_event(li, LEFT, RELEASED);
            litest_assert_button_event(li, RIGHT, PRESSED);
            litest_assert_button_event(li, RIGHT, RELEASED);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn clickpad_2fg_tap_click() {
    litest_for_each_device(
        LITEST_CLICKPAD,
        LITEST_SINGLE_TOUCH | LITEST_APPLE_CLICKPAD,
        |dev| {
            let li = &dev.libinput;

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());
            litest_drain_events(li);

            // two fingers down, button click, fingers up -> only one button left event pair
            dev.touch_down(0, 50.0, 50.0);
            dev.touch_down(1, 70.0, 50.0);
            dev.event(EV_KEY, BTN_LEFT, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            dev.event(EV_KEY, BTN_LEFT, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);
            dev.touch_up(1);
            dev.touch_up(0);

            litest_dispatch(li);

            litest_assert_button_event(li, LEFT, PRESSED);
            litest_assert_button_event(li, LEFT, RELEASED);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_2fg_tap_click_apple() {
    litest_for_each_device(LITEST_APPLE_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        // two fingers down, button click, fingers up -> only one button right event pair (apple have clickfinger
        // enabled by default)
        dev.touch_down(0, 50.0, 50.0);
        dev.touch_down(1, 70.0, 50.0);
        dev.event(EV_KEY, BTN_LEFT, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        dev.event(EV_KEY, BTN_LEFT, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        dev.touch_up(1);
        dev.touch_up(0);

        litest_dispatch(li);

        litest_assert_button_event(li, RIGHT, PRESSED);
        litest_assert_button_event(li, RIGHT, RELEASED);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_no_2fg_tap_after_move() {
    litest_for_each_device(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH | LITEST_SEMI_MT,
        |dev| {
            let li = &dev.libinput;

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());
            litest_drain_events(li);

            // one finger down, move past threshold, second finger down, first finger up -> no event
            dev.touch_down(0, 50.0, 50.0);
            dev.touch_move_to(0, 50.0, 50.0, 90.0, 90.0, 10);
            litest_drain_events(li);

            dev.touch_down(1, 70.0, 50.0);
            dev.touch_up(0);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_no_2fg_tap_after_timeout() {
    litest_for_each_device(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH | LITEST_SEMI_MT,
        |dev| {
            let li = &dev.libinput;

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());
            litest_drain_events(li);

            // one finger down, wait past tap timeout, second finger down, first finger up -> no event
            dev.touch_down(0, 50.0, 50.0);
            litest_timeout_tap(li);
            litest_drain_events(li);

            dev.touch_down(1, 70.0, 50.0);
            dev.touch_up(0);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_no_first_fg_tap_after_move() {
    litest_for_each_device(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH | LITEST_SEMI_MT,
        |dev| {
            let li = &dev.libinput;

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());
            litest_drain_events(li);

            // one finger down, second finger down, second finger moves beyond threshold, first finger up -> no event
            dev.touch_down(0, 50.0, 50.0);
            dev.touch_down(1, 70.0, 50.0);
            litest_dispatch(li);
            dev.touch_move_to(1, 70.0, 50.0, 90.0, 90.0, 10);
            litest_dispatch(li);
            dev.touch_up(0);
            dev.touch_up(1);
            litest_dispatch(li);

            while let Some(event) = libinput_get_event(li) {
                litest_assert_event_type_not_one_of(&event, &[LibinputEventType::PointerButton]);
            }
        },
    );
}

#[test]
fn touchpad_double_tap_click() {
    // Real buttons don't interfere with tapping, so don't run those for pads with buttons
    litest_for_each_device_params(LITEST_CLICKPAD, LITEST_ANY, &fingers_params(), |dev, p| {
        let li = &dev.libinput;
        let nfingers = p.get_i32("fingers");

        if nfingers > litest_slot_count(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        let button = button_for_fingers(nfingers);

        litest_drain_events(li);

        // finger(s) down, up, one finger down, button click, finger up -> two button event pairs
        fingers_down(dev, nfingers);
        fingers_up(dev, nfingers);
        dev.touch_down(0, 50.0, 50.0);
        dev.event(EV_KEY, BTN_LEFT, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        dev.event(EV_KEY, BTN_LEFT, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        dev.touch_up(0);

        litest_dispatch(li);

        litest_assert_button_event(li, button, PRESSED);
        litest_assert_button_event(li, button, RELEASED);
        litest_assert_button_event(li, LEFT, PRESSED);
        litest_assert_button_event(li, LEFT, RELEASED);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_tap_n_drag_click() {
    litest_for_each_device_params(LITEST_CLICKPAD, LITEST_ANY, &fingers_params(), |dev, p| {
        let li = &dev.libinput;
        let nfingers = p.get_i32("fingers");

        if nfingers > litest_slot_count(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        let button = button_for_fingers(nfingers);

        litest_drain_events(li);

        // finger(s) down, up, one finger down, move, button click, finger up -> two button event pairs, motion
        // allowed
        fingers_down(dev, nfingers);
        fingers_up(dev, nfingers);
        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 80.0, 50.0, 10);

        litest_assert_button_event(li, button, PRESSED);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        dev.event(EV_KEY, BTN_LEFT, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_assert_button_event(li, button, RELEASED);
        litest_assert_button_event(li, LEFT, PRESSED);

        dev.event(EV_KEY, BTN_LEFT, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        dev.touch_up(0);

        litest_dispatch(li);

        litest_assert_button_event(li, LEFT, RELEASED);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_3fg_tap() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &map_params(),
        |dev, p| {
            let li = &dev.libinput;
            let map = tap_map_param(p);

            if litest_slot_count(dev) < 3 {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_set_tap_map(&dev.libinput_device(), map);
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = match map {
                LibinputConfigTapButtonMap::Lrm => MIDDLE,
                LibinputConfigTapButtonMap::Lmr => RIGHT,
            };

            for i in 0..3u32 {
                litest_drain_events(li);

                dev.touch_down(0, 50.0, 50.0);
                msleep(5);
                dev.touch_down(1, 70.0, 50.0);
                msleep(5);
                dev.touch_down(2, 80.0, 50.0);
                msleep(10);

                dev.touch_up((i + 2) % 3);
                dev.touch_up((i + 1) % 3);
                dev.touch_up(i % 3);

                litest_timeout_tap(li);

                let ptime = button_event_time_usec(li, button, PRESSED);
                let rtime = button_event_time_usec(li, button, RELEASED);

                litest_assert_int_lt!(ptime, rtime);
            }
        },
    );
}

#[test]
fn touchpad_3fg_tap_tap_again() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        if litest_slot_count(dev) < 3 {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        msleep(5);
        dev.touch_down(1, 70.0, 50.0);
        msleep(5);
        dev.touch_down(2, 80.0, 50.0);
        msleep(10);
        dev.touch_up(0);
        msleep(10);
        dev.touch_down(0, 80.0, 50.0);
        msleep(10);
        dev.touch_up(0);
        dev.touch_up(1);
        dev.touch_up(2);

        litest_timeout_tap(li);

        for _i in 0..2 {
            let ptime = button_event_time_usec(li, MIDDLE, PRESSED);
            let rtime = button_event_time_usec(li, MIDDLE, RELEASED);

            litest_assert_int_lt!(ptime, rtime);
        }
    });
}

#[test]
fn touchpad_3fg_tap_quickrelease() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        if litest_slot_count(dev) < 3 {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_down(1, 70.0, 50.0);
        dev.touch_down(2, 80.0, 50.0);
        dev.event(EV_ABS, ABS_MT_SLOT, 0);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
        dev.event(EV_ABS, ABS_MT_SLOT, 1);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
        dev.event(EV_ABS, ABS_MT_SLOT, 2);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
        dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 0);
        dev.event(EV_KEY, BTN_TOUCH, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_dispatch(li);

        litest_assert_button_event(li, MIDDLE, PRESSED);
        litest_timeout_tap(li);
        litest_assert_button_event(li, MIDDLE, RELEASED);

        litest_dispatch(li);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_3fg_tap_pressure_btntool() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        if litest_slot_count(dev) >= 3 || !dev.evdev().has_event_code(EV_KEY, BTN_TOOL_TRIPLETAP) {
            litest_not_applicable!();
        }

        // libinput doesn't export when it uses pressure detection, so we need to reconstruct this here.
        // Specifically, semi-mt devices are non-mt in libinput, so if they have ABS_PRESSURE, they'll use it.
        if !dev.evdev().has_event_code(EV_ABS, ABS_MT_PRESSURE) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_enable_edge_scroll(dev);
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_down(1, 70.0, 50.0);

        litest_timeout_tap(li);
        litest_drain_events(li);

        // drop below the pressure threshold in the same frame as starting a third touch, see
        //   E: 8713.954784 0001 014e 0001 # EV_KEY / BTN_TOOL_TRIPLETAP   1
        // in https://bugs.freedesktop.org/attachment.cgi?id=137672
        dev.event(EV_ABS, ABS_MT_PRESSURE, 3);
        dev.event(EV_ABS, ABS_PRESSURE, 3);
        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
        dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        dev.push_event_frame();
        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 1);
        dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 0);
        dev.pop_event_frame();

        dev.touch_up(0);
        dev.touch_up(1);
        litest_timeout_tap(li);

        litest_assert_button_event(li, MIDDLE, PRESSED);
        litest_assert_button_event(li, MIDDLE, RELEASED);
    });
}

#[test]
fn touchpad_3fg_tap_hover_btntool() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        if litest_slot_count(dev) >= 3 || !dev.evdev().has_event_code(EV_KEY, BTN_TOOL_TRIPLETAP) {
            litest_not_applicable!();
        }

        // libinput doesn't export when it uses pressure detection, so we need to reconstruct this here.
        // Specifically, semi-mt devices are non-mt in libinput, so if they have ABS_PRESSURE, they'll use it.
        if dev.evdev().has_event_code(EV_ABS, ABS_MT_PRESSURE) {
            litest_not_applicable!();
        }

        if dev.evdev().has_property(INPUT_PROP_SEMI_MT)
            && dev.evdev().has_event_code(EV_ABS, ABS_PRESSURE)
        {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_enable_edge_scroll(dev);
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_down(1, 70.0, 50.0);
        litest_dispatch(li);

        dev.touch_move_to(0, 50.0, 50.0, 50.0, 70.0, 10);
        dev.touch_move_to(1, 70.0, 50.0, 50.0, 70.0, 10);
        litest_drain_events(li);

        // drop below the pressure threshold in the same frame as starting a third touch
        dev.event(EV_KEY, BTN_TOUCH, 0);
        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
        dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        dev.push_event_frame();
        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 1);
        dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 0);
        dev.pop_event_frame();
        litest_assert_empty_queue(li);

        dev.touch_up(0);
        dev.touch_up(1);
    });
}

#[test]
fn touchpad_3fg_tap_btntool() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &map_params(),
        |dev, p| {
            let li = &dev.libinput;
            let map = tap_map_param(p);

            if litest_slot_count(dev) >= 3
                || !dev.evdev().has_event_code(EV_KEY, BTN_TOOL_TRIPLETAP)
            {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_set_tap_map(&dev.libinput_device(), map);
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = match map {
                LibinputConfigTapButtonMap::Lrm => MIDDLE,
                LibinputConfigTapButtonMap::Lmr => RIGHT,
            };

            litest_drain_events(li);

            dev.touch_down(0, 50.0, 50.0);
            dev.touch_down(1, 70.0, 50.0);
            dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 1);
            dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);
            dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 0);
            dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            dev.touch_up(1);
            dev.touch_up(0);

            litest_dispatch(li);

            litest_assert_button_event(li, button, PRESSED);
            litest_timeout_tap(li);
            litest_assert_button_event(li, button, RELEASED);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_3fg_tap_btntool_inverted() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &map_params(),
        |dev, p| {
            let li = &dev.libinput;
            let map = tap_map_param(p);

            if litest_slot_count(dev) > 3 || !dev.evdev().has_event_code(EV_KEY, BTN_TOOL_TRIPLETAP)
            {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_set_tap_map(&dev.libinput_device(), map);
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = match map {
                LibinputConfigTapButtonMap::Lrm => MIDDLE,
                LibinputConfigTapButtonMap::Lmr => RIGHT,
            };

            litest_drain_events(li);

            dev.touch_down(0, 50.0, 50.0);
            dev.touch_down(1, 70.0, 50.0);
            dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 1);
            dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);
            dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 0);
            dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            dev.touch_up(0);
            dev.touch_up(1);

            litest_dispatch(li);

            litest_assert_button_event(li, button, PRESSED);
            litest_timeout_tap(li);
            litest_assert_button_event(li, button, RELEASED);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_3fg_tap_btntool_pointerjump() {
    litest_with_device_params(
        DeviceType::SynapticsTopbuttonpad,
        &map_params(),
        |dev, p| {
            let li = &dev.libinput;
            let map = tap_map_param(p);

            if litest_slot_count(dev) > 3 || !dev.evdev().has_event_code(EV_KEY, BTN_TOOL_TRIPLETAP)
            {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_set_tap_map(&dev.libinput_device(), map);
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = match map {
                LibinputConfigTapButtonMap::Lrm => MIDDLE,
                LibinputConfigTapButtonMap::Lmr => RIGHT,
            };

            litest_drain_events(li);

            dev.touch_down(0, 50.0, 50.0);
            dev.touch_down(1, 70.0, 50.0);
            dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 1);
            dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);
            // Pointer jump should be ignored
            dev.touch_move_to(0, 50.0, 50.0, 20.0, 20.0, 0);
            litest_dispatch(li);
            dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 0);
            dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            dev.touch_up(1);
            dev.touch_up(0);

            litest_dispatch(li);

            litest_assert_button_event(li, button, PRESSED);
            litest_timeout_tap(li);
            litest_assert_button_event(li, button, RELEASED);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_3fg_tap_slot_release_btntool() {
    litest_with_device(DeviceType::SynapticsTopbuttonpad, |dev| {
        let li = &dev.libinput;

        // Synaptics touchpads sometimes end one touch point after setting BTN_TOOL_TRIPLETAP.
        // https://gitlab.freedesktop.org/libinput/libinput/issues/99
        litest_drain_events(li);
        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        // touch 1 down
        dev.event(EV_ABS, ABS_MT_SLOT, 0);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, 1);
        dev.event(EV_ABS, ABS_MT_POSITION_X, 2200);
        dev.event(EV_ABS, ABS_MT_POSITION_Y, 3200);
        dev.event(EV_ABS, ABS_MT_PRESSURE, 78);
        dev.event(EV_ABS, ABS_X, 2200);
        dev.event(EV_ABS, ABS_Y, 3200);
        dev.event(EV_ABS, ABS_PRESSURE, 78);
        dev.event(EV_KEY, BTN_TOOL_FINGER, 1);
        dev.event(EV_KEY, BTN_TOUCH, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        msleep(2);

        // touch 2 and TRIPLETAP down
        dev.event(EV_ABS, ABS_MT_SLOT, 1);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, 1);
        dev.event(EV_ABS, ABS_MT_POSITION_X, 2500);
        dev.event(EV_ABS, ABS_MT_POSITION_Y, 3800);
        dev.event(EV_ABS, ABS_MT_PRESSURE, 73);
        dev.event(EV_KEY, BTN_TOOL_FINGER, 0);
        dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        msleep(2);

        // touch 2 up, coordinate jump + ends slot 1, TRIPLETAP stays
        litest_disable_log_handler(li);
        dev.event(EV_ABS, ABS_MT_SLOT, 0);
        dev.event(EV_ABS, ABS_MT_POSITION_X, 2500);
        dev.event(EV_ABS, ABS_MT_POSITION_Y, 3800);
        dev.event(EV_ABS, ABS_MT_PRESSURE, 78);
        dev.event(EV_ABS, ABS_MT_SLOT, 1);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
        dev.event(EV_ABS, ABS_X, 2500);
        dev.event(EV_ABS, ABS_Y, 3800);
        dev.event(EV_ABS, ABS_PRESSURE, 78);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        msleep(2);

        // slot 2 reactivated
        dev.event(EV_ABS, ABS_MT_SLOT, 0);
        dev.event(EV_ABS, ABS_MT_POSITION_X, 2500);
        dev.event(EV_ABS, ABS_MT_POSITION_Y, 3800);
        dev.event(EV_ABS, ABS_MT_PRESSURE, 78);
        dev.event(EV_ABS, ABS_MT_SLOT, 1);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, 3);
        dev.event(EV_ABS, ABS_MT_POSITION_X, 3500);
        dev.event(EV_ABS, ABS_MT_POSITION_Y, 3500);
        dev.event(EV_ABS, ABS_MT_PRESSURE, 73);
        dev.event(EV_ABS, ABS_X, 2200);
        dev.event(EV_ABS, ABS_Y, 3200);
        dev.event(EV_ABS, ABS_PRESSURE, 78);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        litest_restore_log_handler(li);

        // now end all three
        dev.event(EV_ABS, ABS_MT_SLOT, 0);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
        dev.event(EV_ABS, ABS_MT_SLOT, 1);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
        dev.event(EV_KEY, BTN_TOUCH, 0);
        dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_timeout_tap(li);

        litest_assert_button_event(li, MIDDLE, PRESSED);
        litest_assert_button_event(li, MIDDLE, RELEASED);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_3fg_tap_after_scroll() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        if litest_slot_count(dev) <= 3 {
            litest_not_applicable!();
        }

        litest_enable_2fg_scroll(dev);
        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        dev.touch_down(0, 40.0, 20.0);
        dev.touch_down(1, 50.0, 20.0);
        litest_drain_events(li);

        // 2fg scroll
        dev.touch_move_two_touches(40.0, 20.0, 50.0, 20.0, 0.0, 20.0, 10);
        litest_drain_events(li);

        litest_timeout_tap(li);

        // third finger tap without the other two fingers moving
        dev.touch_down(2, 60.0, 40.0);
        litest_dispatch(li);
        dev.touch_up(2);
        litest_dispatch(li);

        litest_timeout_tap(li);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_4fg_tap() {
    litest_for_each_device(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH | LITEST_SEMI_MT,
        |dev| {
            let li = &dev.libinput;

            if litest_slot_count(dev) <= 4 {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            for i in 0..4u32 {
                litest_drain_events(li);

                dev.touch_down(0, 50.0, 50.0);
                dev.touch_down(1, 70.0, 50.0);
                dev.touch_down(2, 80.0, 50.0);
                dev.touch_down(3, 90.0, 50.0);

                dev.touch_up((i + 3) % 4);
                dev.touch_up((i + 2) % 4);
                dev.touch_up((i + 1) % 4);
                dev.touch_up(i % 4);

                litest_dispatch(li);
                litest_assert_empty_queue(li);
                litest_timeout_tap(li);
                litest_assert_empty_queue(li);
            }
        },
    );
}

#[test]
fn touchpad_4fg_tap_quickrelease() {
    litest_for_each_device(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH | LITEST_SEMI_MT,
        |dev| {
            let li = &dev.libinput;

            if litest_slot_count(dev) <= 4 {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());
            litest_drain_events(li);

            dev.touch_down(0, 50.0, 50.0);
            dev.touch_down(1, 70.0, 50.0);
            dev.touch_down(2, 80.0, 50.0);
            dev.touch_down(3, 90.0, 50.0);

            dev.event(EV_ABS, ABS_MT_SLOT, 0);
            dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
            dev.event(EV_ABS, ABS_MT_SLOT, 1);
            dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
            dev.event(EV_ABS, ABS_MT_SLOT, 2);
            dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
            dev.event(EV_ABS, ABS_MT_SLOT, 3);
            dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
            dev.event(EV_KEY, BTN_TOOL_QUADTAP, 0);
            dev.event(EV_KEY, BTN_TOUCH, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);

            litest_dispatch(li);
            litest_assert_empty_queue(li);
            litest_timeout_tap(li);
            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_move_after_touch() {
    let params = Parameters::new().i32("fingers", &[2, 3, 4, 5]);
    litest_for_each_device_params(LITEST_TOUCHPAD, LITEST_ANY, &params, |dev, p| {
        let li = &dev.libinput;
        let nfingers = p.get_i32("fingers");

        if nfingers > litest_slot_count(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        // respective number of fingers down
        if !(1..=5).contains(&nfingers) {
            litest_abort_msg!("Unexpected number of fingers ({})", nfingers);
        }
        if nfingers >= 5 {
            dev.touch_down(4, 80.0, 30.0);
        }
        if nfingers >= 4 {
            dev.touch_down(3, 70.0, 30.0);
        }
        fingers_down(dev, nfingers);

        // move finger 1
        litest_dispatch(li);
        dev.touch_move_to(0, 40.0, 30.0, 70.0, 60.0, 10);
        litest_dispatch(li);

        // lift finger 1, put it back
        dev.touch_up(0);
        litest_dispatch(li);
        dev.touch_down(0, 40.0, 30.0);
        litest_dispatch(li);

        // lift fingers up
        if nfingers >= 5 {
            dev.touch_up(4);
        }
        if nfingers >= 4 {
            dev.touch_up(3);
        }
        fingers_up(dev, nfingers);
        litest_timeout_tap(li);

        litest_assert_no_typed_events(li, LibinputEventType::PointerButton);
    });
}

#[test]
fn touchpad_5fg_tap() {
    litest_for_each_device(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH | LITEST_SEMI_MT,
        |dev| {
            let li = &dev.libinput;

            if litest_slot_count(dev) < 5 {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            for i in 0..5u32 {
                litest_drain_events(li);

                dev.touch_down(0, 20.0, 50.0);
                dev.touch_down(1, 30.0, 50.0);
                dev.touch_down(2, 40.0, 50.0);
                dev.touch_down(3, 50.0, 50.0);
                dev.touch_down(4, 60.0, 50.0);

                dev.touch_up((i + 4) % 5);
                dev.touch_up((i + 3) % 5);
                dev.touch_up((i + 2) % 5);
                dev.touch_up((i + 1) % 5);
                dev.touch_up(i % 5);

                litest_dispatch(li);
                litest_assert_empty_queue(li);
                litest_timeout_tap(li);
                litest_assert_empty_queue(li);
            }
        },
    );
}

#[test]
fn touchpad_5fg_tap_quickrelease() {
    litest_for_each_device(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH | LITEST_SEMI_MT,
        |dev| {
            let li = &dev.libinput;

            if litest_slot_count(dev) < 5 {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());
            litest_drain_events(li);

            dev.touch_down(0, 20.0, 50.0);
            dev.touch_down(1, 30.0, 50.0);
            dev.touch_down(2, 40.0, 50.0);
            dev.touch_down(3, 70.0, 50.0);
            dev.touch_down(4, 90.0, 50.0);

            dev.event(EV_ABS, ABS_MT_SLOT, 0);
            dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
            dev.event(EV_ABS, ABS_MT_SLOT, 1);
            dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
            dev.event(EV_ABS, ABS_MT_SLOT, 2);
            dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
            dev.event(EV_ABS, ABS_MT_SLOT, 3);
            dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
            dev.event(EV_ABS, ABS_MT_SLOT, 4);
            dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
            dev.event(EV_KEY, BTN_TOOL_QUINTTAP, 0);
            dev.event(EV_KEY, BTN_TOUCH, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);

            litest_dispatch(li);
            litest_assert_empty_queue(li);
            litest_timeout_tap(li);
            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn clickpad_1fg_tap_click() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        // finger down, button click, finger up -> only one button left event pair
        dev.touch_down(0, 50.0, 50.0);
        dev.event(EV_KEY, BTN_LEFT, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        dev.event(EV_KEY, BTN_LEFT, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        dev.touch_up(0);
        litest_timeout_tap(li);

        litest_assert_button_event(li, LEFT, PRESSED);
        litest_assert_button_event(li, LEFT, RELEASED);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_tap_is_available() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        litest_assert_int_ge!(
            libinput_device_config_tap_get_finger_count(&dev.libinput_device()),
            1
        );
    });
}

#[test]
fn touchpad_tap_is_not_available() {
    litest_for_each_device(LITEST_ANY, LITEST_TOUCHPAD, |dev| {
        let device = &*dev.libinput_device();
        litest_assert_int_eq!(libinput_device_config_tap_get_finger_count(device), 0);
        litest_assert_enum_eq!(
            libinput_device_config_tap_get_enabled(device),
            LibinputConfigTapState::Disabled
        );
        litest_assert_enum_eq!(
            libinput_device_config_tap_set_enabled(device, LibinputConfigTapState::Enabled),
            LibinputConfigStatus::Unsupported
        );
        litest_assert_enum_eq!(
            libinput_device_config_tap_set_enabled(device, LibinputConfigTapState::Disabled),
            LibinputConfigStatus::Success
        );
    });
}

#[test]
fn touchpad_tap_default_disabled() {
    litest_for_each_device(LITEST_TOUCHPAD | LITEST_BUTTON, LITEST_ANY, |dev| {
        // this test is only run on specific devices
        litest_assert_enum_eq!(
            libinput_device_config_tap_get_enabled(&dev.libinput_device()),
            LibinputConfigTapState::Disabled
        );
        litest_assert_enum_eq!(
            libinput_device_config_tap_get_default_enabled(&dev.libinput_device()),
            LibinputConfigTapState::Disabled
        );
    });
}

#[test]
fn touchpad_tap_default_enabled() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_BUTTON, |dev| {
        // this test is only run on specific devices
        litest_assert_enum_eq!(
            libinput_device_config_tap_get_enabled(&dev.libinput_device()),
            LibinputConfigTapState::Enabled
        );
        litest_assert_enum_eq!(
            libinput_device_config_tap_get_default_enabled(&dev.libinput_device()),
            LibinputConfigTapState::Enabled
        );
    });
}

#[test]
fn touchpad_tap_invalid() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        // PORT: out-of-range enum values go through the raw-integer entry point, the typed one cannot hold them.
        litest_assert_enum_eq!(
            libinput_device_config_tap_set_enabled_raw(&dev.libinput_device(), 2),
            LibinputConfigStatus::Invalid
        );
        litest_assert_enum_eq!(
            libinput_device_config_tap_set_enabled_raw(&dev.libinput_device(), -1),
            LibinputConfigStatus::Invalid
        );
    });
}

#[test]
fn touchpad_tap_default_map() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let mut map = libinput_device_config_tap_get_button_map(&dev.libinput_device());
        litest_assert_enum_eq!(map, LibinputConfigTapButtonMap::Lrm);

        map = libinput_device_config_tap_get_default_button_map(&dev.libinput_device());
        litest_assert_enum_eq!(map, LibinputConfigTapButtonMap::Lrm);
    });
}

#[test]
fn touchpad_tap_map_unsupported() {
    litest_for_each_device(LITEST_ANY, LITEST_TOUCHPAD, |dev| {
        let mut map = libinput_device_config_tap_get_button_map(&dev.libinput_device());
        litest_assert_enum_eq!(map, LibinputConfigTapButtonMap::Lrm);
        map = libinput_device_config_tap_get_default_button_map(&dev.libinput_device());
        litest_assert_enum_eq!(map, LibinputConfigTapButtonMap::Lrm);

        let mut status = libinput_device_config_tap_set_button_map(
            &dev.libinput_device(),
            LibinputConfigTapButtonMap::Lmr,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);
        status = libinput_device_config_tap_set_button_map(
            &dev.libinput_device(),
            LibinputConfigTapButtonMap::Lrm,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);
    });
}

#[test]
fn touchpad_tap_set_map() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let device = &*dev.libinput_device();

        let mut map = LibinputConfigTapButtonMap::Lrm;
        let mut status = libinput_device_config_tap_set_button_map(device, map);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        map = libinput_device_config_tap_get_button_map(device);
        litest_assert_enum_eq!(map, LibinputConfigTapButtonMap::Lrm);

        map = LibinputConfigTapButtonMap::Lmr;
        status = libinput_device_config_tap_set_button_map(device, map);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        map = libinput_device_config_tap_get_button_map(device);
        litest_assert_enum_eq!(map, LibinputConfigTapButtonMap::Lmr);

        // PORT: out-of-range enum values go through the raw-integer entry point, the typed one cannot hold them.
        let raw_map = LibinputConfigTapButtonMap::Lrm as i32 - 1;
        status = libinput_device_config_tap_set_button_map_raw(device, raw_map);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);

        let raw_map = LibinputConfigTapButtonMap::Lmr as i32 + 1;
        status = libinput_device_config_tap_set_button_map_raw(device, raw_map);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
    });
}

#[test]
fn touchpad_tap_set_map_no_tapping() {
    litest_for_each_device(LITEST_ANY, LITEST_TOUCHPAD, |dev| {
        let device = &*dev.libinput_device();

        let mut map = LibinputConfigTapButtonMap::Lrm;
        let mut status = libinput_device_config_tap_set_button_map(device, map);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);

        map = LibinputConfigTapButtonMap::Lmr;
        status = libinput_device_config_tap_set_button_map(device, map);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);

        // PORT: out-of-range enum values go through the raw-integer entry point, the typed one cannot hold them.
        let raw_map = LibinputConfigTapButtonMap::Lrm as i32 - 1;
        status = libinput_device_config_tap_set_button_map_raw(device, raw_map);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);

        let raw_map = LibinputConfigTapButtonMap::Lmr as i32 + 1;
        status = libinput_device_config_tap_set_button_map_raw(device, raw_map);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
    });
}

#[test]
fn touchpad_tap_get_map_no_tapping() {
    litest_for_each_device(LITEST_ANY, LITEST_TOUCHPAD, |dev| {
        let device = &*dev.libinput_device();

        let mut map = libinput_device_config_tap_get_button_map(device);
        litest_assert_enum_eq!(map, LibinputConfigTapButtonMap::Lrm);

        map = libinput_device_config_tap_get_default_button_map(device);
        litest_assert_enum_eq!(map, LibinputConfigTapButtonMap::Lrm);
    });
}

#[test]
fn touchpad_tap_map_delayed() {
    litest_for_each_device(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH | LITEST_SEMI_MT,
        |dev| {
            let li = &dev.libinput;

            litest_enable_tap(&dev.libinput_device());
            litest_set_tap_map(&dev.libinput_device(), LibinputConfigTapButtonMap::Lrm);
            litest_disable_hold_gestures(&dev.libinput_device());
            litest_drain_events(li);

            dev.touch_down(0, 50.0, 50.0);
            dev.touch_down(1, 70.0, 70.0);
            litest_dispatch(li);

            litest_set_tap_map(&dev.libinput_device(), LibinputConfigTapButtonMap::Lmr);
            let map = libinput_device_config_tap_get_button_map(&dev.libinput_device());
            litest_assert_enum_eq!(map, LibinputConfigTapButtonMap::Lmr);

            dev.touch_up(0);
            dev.touch_up(1);

            litest_dispatch(li);

            litest_assert_button_event(li, RIGHT, PRESSED);
            litest_timeout_tap(li);
            litest_assert_button_event(li, RIGHT, RELEASED);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_drag_default_disabled() {
    litest_for_each_device(LITEST_ANY, LITEST_TOUCHPAD, |dev| {
        // this test is only run on specific devices
        litest_assert_enum_eq!(
            libinput_device_config_tap_get_default_drag_enabled(&dev.libinput_device()),
            LibinputConfigDragState::Disabled
        );
        litest_assert_enum_eq!(
            libinput_device_config_tap_get_drag_enabled(&dev.libinput_device()),
            LibinputConfigDragState::Disabled
        );
    });
}

#[test]
fn touchpad_drag_default_enabled() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_BUTTON, |dev| {
        // this test is only run on specific devices
        litest_assert_enum_eq!(
            libinput_device_config_tap_get_default_drag_enabled(&dev.libinput_device()),
            LibinputConfigDragState::Enabled
        );
        litest_assert_enum_eq!(
            libinput_device_config_tap_get_drag_enabled(&dev.libinput_device()),
            LibinputConfigDragState::Enabled
        );
    });
}

#[test]
fn touchpad_drag_config_invalid() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        // PORT: out-of-range enum values go through the raw-integer entry point, the typed one cannot hold them.
        litest_assert_enum_eq!(
            libinput_device_config_tap_set_drag_enabled_raw(&dev.libinput_device(), 2),
            LibinputConfigStatus::Invalid
        );
        litest_assert_enum_eq!(
            libinput_device_config_tap_set_drag_enabled_raw(&dev.libinput_device(), -1),
            LibinputConfigStatus::Invalid
        );
    });
}

#[test]
fn touchpad_drag_config_unsupported() {
    litest_for_each_device(LITEST_ANY, LITEST_TOUCHPAD, |dev| {
        litest_assert_enum_eq!(
            libinput_device_config_tap_get_default_drag_enabled(&dev.libinput_device()),
            LibinputConfigDragState::Disabled
        );
        litest_assert_enum_eq!(
            libinput_device_config_tap_get_drag_enabled(&dev.libinput_device()),
            LibinputConfigDragState::Disabled
        );
        let mut status = libinput_device_config_tap_set_drag_enabled(
            &dev.libinput_device(),
            LibinputConfigDragState::Enabled,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);
        status = libinput_device_config_tap_set_drag_enabled(
            &dev.libinput_device(),
            LibinputConfigDragState::Disabled,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
    });
}

#[test]
fn touchpad_drag_config_enabledisable() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        litest_disable_hold_gestures(&dev.libinput_device());

        litest_enable_tap(&dev.libinput_device());

        litest_disable_tap_drag(&dev.libinput_device());
        let mut state = libinput_device_config_tap_get_drag_enabled(&dev.libinput_device());
        litest_assert_enum_eq!(state, LibinputConfigDragState::Disabled);

        litest_enable_tap_drag(&dev.libinput_device());
        state = libinput_device_config_tap_get_drag_enabled(&dev.libinput_device());
        litest_assert_enum_eq!(state, LibinputConfigDragState::Enabled);

        // same thing with tapping disabled
        litest_enable_tap(&dev.libinput_device());

        litest_disable_tap_drag(&dev.libinput_device());
        state = libinput_device_config_tap_get_drag_enabled(&dev.libinput_device());
        litest_assert_enum_eq!(state, LibinputConfigDragState::Disabled);

        litest_enable_tap_drag(&dev.libinput_device());
        state = libinput_device_config_tap_get_drag_enabled(&dev.libinput_device());
        litest_assert_enum_eq!(state, LibinputConfigDragState::Enabled);
    });
}

#[test]
fn touchpad_drag_disabled() {
    litest_for_each_device_params(LITEST_TOUCHPAD, LITEST_ANY, &fingers_params(), |dev, p| {
        let li = &dev.libinput;
        let nfingers = p.get_i32("fingers");

        if nfingers > litest_slot_count(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_tap_drag(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        let button = button_for_fingers(nfingers);

        litest_drain_events(li);

        fingers_down(dev, nfingers);
        // lift fingers up
        fingers_up(dev, nfingers);

        litest_dispatch(li);
        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 90.0, 90.0, 10);
        dev.touch_up(0);
        litest_dispatch(li);

        litest_assert_button_event(li, button, PRESSED);
        litest_assert_button_event(li, button, RELEASED);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn touchpad_drag_disabled_immediate() {
    litest_for_each_device_params(LITEST_TOUCHPAD, LITEST_ANY, &fingers_params(), |dev, p| {
        let li = &dev.libinput;
        let nfingers = p.get_i32("fingers");

        if nfingers > litest_slot_count(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_tap_drag(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        let button = button_for_fingers(nfingers);

        litest_drain_events(li);

        fingers_down(dev, nfingers);
        msleep(10); // to force a time difference
        litest_dispatch(li);
        fingers_up(dev, nfingers);
        litest_dispatch(li);

        let press_time = u64::from(button_event_time(li, button, PRESSED));
        let release_time = u64::from(button_event_time(li, button, RELEASED));

        litest_assert_int_gt!(release_time, press_time);
    });
}

#[test]
fn touchpad_drag_disabled_multitap_no_drag() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_ANY,
        &fingers_taps_params(),
        |dev, p| {
            let li = &dev.libinput;
            let mut oldtime = 0u32;
            let nfingers = p.get_i32("fingers");
            let range = p.get_i32("taps");

            if nfingers > litest_slot_count(dev) {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_disable_tap_drag(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);

            litest_drain_events(li);

            for _ntaps in 0..=range {
                fingers_down(dev, nfingers);
                fingers_up(dev, nfingers);

                litest_dispatch(li);
                msleep(10);
            }

            litest_dispatch(li);
            dev.touch_down(0, 50.0, 50.0);
            dev.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
            litest_dispatch(li);

            for _ntaps in 0..=range {
                let mut curtime = button_event_time(li, button, PRESSED);
                litest_assert_int_gt!(curtime, oldtime);

                curtime = button_event_time(li, button, RELEASED);
                litest_assert_int_ge!(curtime, oldtime);
                oldtime = curtime;
            }

            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_drag_lock_default_disabled() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let device = &*dev.libinput_device();

        litest_assert_enum_eq!(
            libinput_device_config_tap_get_drag_lock_enabled(device),
            LibinputConfigDragLockState::Disabled
        );
        litest_assert_enum_eq!(
            libinput_device_config_tap_get_default_drag_lock_enabled(device),
            LibinputConfigDragLockState::Disabled
        );

        // PORT: LIBINPUT_CONFIG_DRAG_LOCK_ENABLED is the legacy spelling of ENABLED_TIMEOUT, the same value; the
        // PORT: Rust enum has one variant for both, so the first set below is upstream's ENABLED.
        let mut status = libinput_device_config_tap_set_drag_lock_enabled(
            device,
            LibinputConfigDragLockState::EnabledTimeout,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        // ENABLED is a legacy spelling for ENABLED_TIMEOUT
        litest_assert_enum_eq!(
            libinput_device_config_tap_get_drag_lock_enabled(device),
            LibinputConfigDragLockState::EnabledTimeout
        );

        status = libinput_device_config_tap_set_drag_lock_enabled(
            device,
            LibinputConfigDragLockState::Disabled,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        litest_assert_enum_eq!(
            libinput_device_config_tap_get_drag_lock_enabled(device),
            LibinputConfigDragLockState::Disabled
        );

        status = libinput_device_config_tap_set_drag_lock_enabled(
            device,
            LibinputConfigDragLockState::EnabledTimeout,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        litest_assert_enum_eq!(
            libinput_device_config_tap_get_drag_lock_enabled(device),
            LibinputConfigDragLockState::EnabledTimeout
        );

        status = libinput_device_config_tap_set_drag_lock_enabled(
            device,
            LibinputConfigDragLockState::EnabledSticky,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        litest_assert_enum_eq!(
            libinput_device_config_tap_get_drag_lock_enabled(device),
            LibinputConfigDragLockState::EnabledSticky
        );

        // PORT: out-of-range enum values go through the raw-integer entry point, the typed one cannot hold them.
        status = libinput_device_config_tap_set_drag_lock_enabled_raw(device, 3);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
    });
}

#[test]
fn touchpad_drag_lock_default_unavailable() {
    litest_for_each_device(LITEST_ANY, LITEST_TOUCHPAD, |dev| {
        let device = &*dev.libinput_device();

        litest_assert_enum_eq!(
            libinput_device_config_tap_get_drag_lock_enabled(device),
            LibinputConfigDragLockState::Disabled
        );
        litest_assert_enum_eq!(
            libinput_device_config_tap_get_default_drag_lock_enabled(device),
            LibinputConfigDragLockState::Disabled
        );

        // PORT: LIBINPUT_CONFIG_DRAG_LOCK_ENABLED and ENABLED_TIMEOUT are the same value and the same variant here,
        // PORT: so upstream's two calls with them are both this call.
        let mut status = libinput_device_config_tap_set_drag_lock_enabled(
            device,
            LibinputConfigDragLockState::EnabledTimeout,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);

        status = libinput_device_config_tap_set_drag_lock_enabled(
            device,
            LibinputConfigDragLockState::EnabledTimeout,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);

        status = libinput_device_config_tap_set_drag_lock_enabled(
            device,
            LibinputConfigDragLockState::EnabledSticky,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);

        status = libinput_device_config_tap_set_drag_lock_enabled(
            device,
            LibinputConfigDragLockState::Disabled,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        // PORT: out-of-range enum values go through the raw-integer entry point, the typed one cannot hold them.
        status = libinput_device_config_tap_set_drag_lock_enabled_raw(device, 3);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
    });
}

/// `touchpad_has_palm_pressure`, a static helper of test-touchpad-tap.c.
fn touchpad_has_palm_pressure(dev: &LitestDevice) -> bool {
    let evdev = dev.evdev();

    if dev.which == DeviceType::SynapticsPressurepad {
        return false;
    }

    if evdev.has_event_code(EV_ABS, ABS_MT_PRESSURE) {
        return evdev.get_abs_resolution(ABS_MT_PRESSURE) == 0;
    }

    false
}

#[test]
fn touchpad_tap_palm_on_idle() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !touchpad_has_palm_pressure(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        // Finger down is immediately palm

        dev.touch_down_extended(0, 50.0, 50.0, &PALM_AXES);
        dev.touch_up(0);

        litest_dispatch(li);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_tap_palm_on_touch() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !touchpad_has_palm_pressure(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        // Finger down is palm after touch begin

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to_extended(0, 50.0, 50.0, 50.0, 50.0, Some(&PALM_AXES), 1);
        dev.touch_up(0);

        litest_dispatch(li);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_tap_palm_on_touch_hold_timeout() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !touchpad_has_palm_pressure(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        // Finger down is palm after tap timeout

        dev.touch_down(0, 50.0, 50.0);
        litest_timeout_tap(li);
        dev.touch_move_to_extended(0, 50.0, 50.0, 50.0, 50.0, Some(&PALM_AXES), 1);
        dev.touch_up(0);

        litest_dispatch(li);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_tap_palm_on_touch_hold_move() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !touchpad_has_palm_pressure(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        // Finger down is palm after tap move threshold

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 60.0, 60.0, 10);
        litest_drain_events(li);

        dev.touch_move_to_extended(0, 60.0, 60.0, 60.0, 60.0, Some(&PALM_AXES), 1);
        dev.touch_up(0);

        litest_dispatch(li);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_tap_palm_on_tapped() {
    litest_for_each_device_params(LITEST_TOUCHPAD, LITEST_ANY, &fingers_params(), |dev, p| {
        let li = &dev.libinput;
        let nfingers = p.get_i32("fingers");

        if !touchpad_has_palm_pressure(dev) {
            litest_not_applicable!();
        }

        if nfingers > litest_slot_count(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        let button = button_for_fingers(nfingers);

        litest_drain_events(li);

        // tap + palm down

        fingers_down(dev, nfingers);
        fingers_up(dev, nfingers);
        litest_dispatch(li);

        litest_assert_button_event(li, button, PRESSED);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to_extended(0, 50.0, 50.0, 50.0, 50.0, Some(&PALM_AXES), 1);
        dev.touch_up(0);

        litest_timeout_tap(li);

        litest_assert_button_event(li, button, RELEASED);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_tap_palm_on_tapped_palm_down() {
    litest_for_each_device_params(LITEST_TOUCHPAD, LITEST_ANY, &fingers_params(), |dev, p| {
        let li = &dev.libinput;
        let nfingers = p.get_i32("fingers");

        if !touchpad_has_palm_pressure(dev) {
            litest_not_applicable!();
        }

        if nfingers > litest_slot_count(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        let button = button_for_fingers(nfingers);

        litest_drain_events(li);

        // tap + palm down

        fingers_down(dev, nfingers);
        fingers_up(dev, nfingers);
        litest_dispatch(li);

        litest_assert_button_event(li, button, PRESSED);

        dev.touch_down_extended(0, 50.0, 50.0, &PALM_AXES);
        dev.touch_move_to_extended(0, 50.0, 50.0, 50.0, 50.0, Some(&PALM_AXES), 1);
        dev.touch_up(0);

        litest_timeout_tap(li);

        litest_assert_button_event(li, button, RELEASED);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_tap_palm_on_tapped_doubletap() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &fingers_1st_2nd_params(),
        |dev, p| {
            let li = &dev.libinput;
            let nfingers = p.get_i32("fingers_1st");
            let nfingers2 = p.get_i32("fingers_2nd");

            if !touchpad_has_palm_pressure(dev) {
                litest_not_applicable!();
            }

            if nfingers > litest_slot_count(dev) {
                litest_not_applicable!();
            }

            if nfingers2 + 1 > litest_slot_count(dev) {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);
            let button2 = button_for_fingers(nfingers2);

            litest_drain_events(li);

            // tap + palm down + tap with additional finger(s)

            fingers_down(dev, nfingers);
            fingers_up(dev, nfingers);
            litest_dispatch(li);

            litest_assert_button_event(li, button, PRESSED);

            dev.touch_down(0, 50.0, 50.0);
            dev.touch_move_to_extended(0, 50.0, 50.0, 50.0, 50.0, Some(&PALM_AXES), 1);

            litest_dispatch(li);

            fingers_down_from(dev, nfingers2, 1);
            fingers_up_from(dev, nfingers2, 1);

            litest_timeout_tap(li);

            litest_assert_button_event(li, button, RELEASED);
            litest_assert_button_event(li, button2, PRESSED);
            litest_assert_button_event(li, button2, RELEASED);

            dev.touch_up(0);
            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_tap_palm_on_drag() {
    litest_for_each_device_params(LITEST_TOUCHPAD, LITEST_ANY, &fingers_params(), |dev, p| {
        let li = &dev.libinput;
        let nfingers = p.get_i32("fingers");

        if !touchpad_has_palm_pressure(dev) {
            litest_not_applicable!();
        }

        if nfingers > litest_slot_count(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        let button = button_for_fingers(nfingers);

        litest_drain_events(li);

        // tap + finger down (->drag), finger turns into palm

        fingers_down(dev, nfingers);
        fingers_up(dev, nfingers);
        litest_dispatch(li);

        litest_assert_button_event(li, button, PRESSED);

        dev.touch_down(0, 50.0, 50.0);
        litest_timeout_tap(li);

        dev.touch_move_to_extended(0, 50.0, 50.0, 50.0, 50.0, Some(&PALM_AXES), 1);
        litest_dispatch(li);

        litest_assert_button_event(li, button, RELEASED);

        dev.touch_up(0);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_tap_palm_on_drag_2fg() {
    let params =
        fingers_params().named_i32("which", &[Named::new(0, "first"), Named::new(1, "second")]);
    litest_for_each_device_params(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, &params, |dev, p| {
        let li = &dev.libinput;
        let which = p.get_i32("which");
        let this = (which % 2) as u32;
        let other = ((which + 1) % 2) as u32;
        let nfingers = p.get_i32("fingers");

        if !touchpad_has_palm_pressure(dev) {
            litest_not_applicable!();
        }

        if nfingers > litest_slot_count(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        let button = button_for_fingers(nfingers);

        litest_drain_events(li);

        // tap + finger down, 2nd finger down, finger turns to palm

        fingers_down(dev, nfingers);
        fingers_up(dev, nfingers);
        litest_dispatch(li);

        litest_assert_button_event(li, button, PRESSED);

        dev.touch_down(this, 50.0, 50.0);
        litest_timeout_tap(li);
        dev.touch_down(other, 60.0, 50.0);
        litest_dispatch(li);

        dev.touch_move_to_extended(this, 50.0, 50.0, 50.0, 50.0, Some(&PALM_AXES), 1);
        litest_dispatch(li);

        dev.touch_move_to(other, 60.0, 50.0, 65.0, 50.0, 10);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
        dev.touch_up(other);

        litest_assert_button_event(li, button, RELEASED);

        dev.touch_up(this);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_tap_palm_on_touch_2() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &which_params(2),
        |dev, p| {
            let li = &dev.libinput;
            let which = p.get_i32("which");
            let this = (which % 2) as u32;
            let other = ((which + 1) % 2) as u32;

            if !touchpad_has_palm_pressure(dev) {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());
            litest_drain_events(li);

            // 2fg tap with one finger detected as palm
            dev.touch_down(0, 50.0, 50.0);
            dev.touch_down(1, 60.0, 60.0);
            litest_drain_events(li);
            dev.touch_move_to_extended(this, 50.0, 50.0, 50.0, 50.0, Some(&PALM_AXES), 1);

            dev.touch_up(this);
            dev.touch_up(other);

            litest_dispatch(li);
            litest_assert_button_event(li, LEFT, PRESSED);
            litest_timeout_tap(li);
            litest_assert_button_event(li, LEFT, RELEASED);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_tap_palm_on_touch_2_retouch() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &which_params(2),
        |dev, p| {
            let li = &dev.libinput;
            let which = p.get_i32("which");
            let this = (which % 2) as u32;
            let other = ((which + 1) % 2) as u32;

            if !touchpad_has_palm_pressure(dev) {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());
            litest_drain_events(li);

            // 2fg tap with one finger detected as palm, that finger is lifted and taps again as not-palm
            dev.touch_down(this, 50.0, 50.0);
            dev.touch_down(other, 60.0, 60.0);
            litest_drain_events(li);
            dev.touch_move_to_extended(this, 50.0, 50.0, 50.0, 50.0, Some(&PALM_AXES), 1);
            dev.touch_up(this);
            litest_dispatch(li);

            dev.touch_down(this, 70.0, 70.0);
            dev.touch_up(this);
            dev.touch_up(other);

            litest_dispatch(li);
            litest_assert_button_event(li, RIGHT, PRESSED);
            litest_timeout_tap(li);
            litest_assert_button_event(li, RIGHT, RELEASED);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_tap_palm_on_touch_3() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &which_params(3),
        |dev, p| {
            let li = &dev.libinput;
            let which = p.get_i32("which");
            let this = (which % 3) as u32;

            if litest_slot_count(dev) < 3 {
                litest_not_applicable!();
            }

            if !touchpad_has_palm_pressure(dev) {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());
            litest_drain_events(li);

            // 3fg tap with one finger detected as palm, that finger is lifted, other two fingers lifted cause 2fg tap
            dev.touch_down(this, 50.0, 50.0);
            dev.touch_down((this + 1) % 3, 60.0, 50.0);
            dev.touch_down((this + 2) % 3, 70.0, 50.0);
            litest_drain_events(li);
            dev.touch_move_to_extended(this, 50.0, 50.0, 50.0, 50.0, Some(&PALM_AXES), 1);
            dev.touch_up(this);
            litest_dispatch(li);

            dev.touch_up((this + 1) % 3);
            dev.touch_up((this + 2) % 3);

            litest_dispatch(li);
            litest_assert_button_event(li, RIGHT, PRESSED);
            litest_timeout_tap(li);
            litest_assert_button_event(li, RIGHT, RELEASED);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_tap_palm_on_touch_3_retouch() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &which_params(3),
        |dev, p| {
            let li = &dev.libinput;
            let which = p.get_i32("which");
            let this = (which % 3) as u32;

            if litest_slot_count(dev) < 3 {
                litest_not_applicable!();
            }

            if !touchpad_has_palm_pressure(dev) {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());
            litest_drain_events(li);

            // 3fg tap with one finger detected as palm, that finger is lifted, then put down again as normal finger
            // -> 3fg tap
            dev.touch_down(this, 50.0, 50.0);
            dev.touch_down((this + 1) % 3, 60.0, 50.0);
            dev.touch_down((this + 2) % 3, 70.0, 50.0);
            litest_drain_events(li);
            litest_timeout_tap(li);

            dev.touch_move_to_extended(this, 50.0, 50.0, 50.0, 50.0, Some(&PALM_AXES), 1);
            dev.touch_up(this);
            litest_dispatch(li);

            dev.touch_down(this, 50.0, 50.0);
            dev.touch_up(this);
            dev.touch_up((this + 1) % 3);
            dev.touch_up((this + 2) % 3);

            litest_dispatch(li);
            litest_assert_button_event(li, MIDDLE, PRESSED);
            litest_timeout_tap(li);
            litest_assert_button_event(li, MIDDLE, RELEASED);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_tap_palm_on_touch_4() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &which_params(4),
        |dev, p| {
            let li = &dev.libinput;
            let which = p.get_i32("which");
            let this = (which % 4) as u32;

            if litest_slot_count(dev) < 4 {
                litest_not_applicable!();
            }

            if !touchpad_has_palm_pressure(dev) {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());
            litest_drain_events(li);

            // 4fg tap with one finger detected as palm, that finger is lifted, other two fingers lifted cause nothing
            // because we terminate tapping as soon as 4 fingers are down
            dev.touch_down(this, 50.0, 50.0);
            dev.touch_down((this + 1) % 4, 60.0, 50.0);
            dev.touch_down((this + 2) % 4, 70.0, 50.0);
            dev.touch_down((this + 3) % 4, 80.0, 50.0);
            litest_drain_events(li);
            dev.touch_move_to_extended(this, 50.0, 50.0, 50.0, 50.0, Some(&PALM_AXES), 1);
            dev.touch_up(this);
            litest_dispatch(li);

            dev.touch_up((this + 1) % 4);
            dev.touch_up((this + 2) % 4);
            dev.touch_up((this + 3) % 4);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_tap_palm_after_tap() {
    litest_for_each_device_params(LITEST_TOUCHPAD, LITEST_ANY, &fingers_params(), |dev, p| {
        let li = &dev.libinput;
        let nfingers = p.get_i32("fingers");

        if !touchpad_has_palm_pressure(dev) {
            litest_not_applicable!();
        }

        if nfingers > litest_slot_count(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        let button = button_for_fingers(nfingers);

        litest_drain_events(li);

        fingers_down(dev, nfingers);
        fingers_up(dev, nfingers);
        litest_dispatch(li);

        litest_dispatch(li);
        litest_assert_button_event(li, button, PRESSED);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to_extended(0, 50.0, 50.0, 50.0, 50.0, Some(&PALM_AXES), 1);
        dev.touch_up(0);

        litest_timeout_tap(li);
        litest_assert_button_event(li, button, RELEASED);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_tap_palm_multitap() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_ANY,
        &fingers_taps_params(),
        |dev, p| {
            let li = &dev.libinput;
            let nfingers = p.get_i32("fingers");
            let range = p.get_i32("taps");

            if !touchpad_has_palm_pressure(dev) {
                litest_not_applicable!();
            }

            if nfingers > litest_slot_count(dev) {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);

            litest_drain_events(li);

            for _ntaps in 0..=range {
                fingers_down(dev, nfingers);
                fingers_up(dev, nfingers);

                litest_dispatch(li);
                msleep(10);
            }

            dev.touch_down(0, 50.0, 50.0);
            dev.touch_move_to_extended(0, 50.0, 50.0, 50.0, 50.0, Some(&PALM_AXES), 1);
            dev.touch_up(0);
            litest_timeout_tap(li);

            for _ntaps in 0..=range {
                litest_assert_button_event(li, button, PRESSED);
                litest_assert_button_event(li, button, RELEASED);
            }

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_tap_palm_multitap_timeout() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_ANY,
        &fingers_taps_params(),
        |dev, p| {
            let li = &dev.libinput;
            let nfingers = p.get_i32("fingers");
            let range = p.get_i32("taps");

            if !touchpad_has_palm_pressure(dev) {
                litest_not_applicable!();
            }

            if nfingers > litest_slot_count(dev) {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);

            litest_drain_events(li);

            for _ntaps in 0..=range {
                fingers_down(dev, nfingers);
                fingers_up(dev, nfingers);

                litest_dispatch(li);
                msleep(10);
            }

            dev.touch_down(0, 50.0, 50.0);
            dev.touch_move_to_extended(0, 50.0, 50.0, 50.0, 50.0, Some(&PALM_AXES), 1);
            litest_timeout_tap(li);

            for _ntaps in 0..=range {
                litest_assert_button_event(li, button, PRESSED);
                litest_assert_button_event(li, button, RELEASED);
            }

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_tap_palm_multitap_down_again() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH,
        &fingers_taps_params(),
        |dev, p| {
            let li = &dev.libinput;
            let nfingers = p.get_i32("fingers");
            let range = p.get_i32("taps");

            if !touchpad_has_palm_pressure(dev) {
                litest_not_applicable!();
            }

            if nfingers + 1 > litest_slot_count(dev) {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);

            litest_drain_events(li);

            for _ntaps in 0..=range {
                fingers_down(dev, nfingers);
                fingers_up(dev, nfingers);

                litest_dispatch(li);
                msleep(10);
            }

            dev.touch_down(0, 50.0, 50.0);
            dev.touch_move_to_extended(0, 50.0, 50.0, 50.0, 50.0, Some(&PALM_AXES), 1);
            litest_dispatch(li);

            // keep palm finger down
            for _ntaps in 0..=range {
                fingers_down_from(dev, nfingers, 1);
                fingers_up_from(dev, nfingers, 1);

                litest_dispatch(li);
                msleep(10);
            }

            litest_timeout_tap(li);

            for _ntaps in 0..=2 * range + 1 {
                litest_assert_button_event(li, button, PRESSED);
                litest_assert_button_event(li, button, RELEASED);
            }

            dev.touch_up(0);
            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_tap_palm_multitap_click() {
    litest_for_each_device_params(
        LITEST_CLICKPAD,
        LITEST_ANY,
        &fingers_taps_params(),
        |dev, p| {
            let li = &dev.libinput;
            let nfingers = p.get_i32("fingers");
            let range = p.get_i32("taps");

            if !touchpad_has_palm_pressure(dev) {
                litest_not_applicable!();
            }

            if nfingers > litest_slot_count(dev) {
                litest_not_applicable!();
            }

            litest_enable_tap(&dev.libinput_device());
            litest_disable_hold_gestures(&dev.libinput_device());

            let button = button_for_fingers(nfingers);

            litest_drain_events(li);

            for _ntaps in 0..=range {
                fingers_down(dev, nfingers);
                fingers_up(dev, nfingers);

                litest_dispatch(li);
                msleep(10);
            }

            dev.touch_down(0, 50.0, 50.0);
            dev.touch_move_to_extended(0, 50.0, 50.0, 50.0, 50.0, Some(&PALM_AXES), 1);
            litest_dispatch(li);
            // keep palm finger down

            dev.button_click(BTN_LEFT, true);
            dev.button_click(BTN_LEFT, false);
            litest_dispatch(li);

            for _ntaps in 0..=range {
                litest_assert_button_event(li, button, PRESSED);
                litest_assert_button_event(li, button, RELEASED);
            }

            // the click
            litest_assert_button_event(li, LEFT, PRESSED);
            litest_assert_button_event(li, LEFT, RELEASED);
            dev.touch_up(0);
            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_tap_palm_click_then_tap() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !touchpad_has_palm_pressure(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down_extended(0, 50.0, 50.0, &PALM_AXES);
        litest_dispatch(li);

        dev.button_click(BTN_LEFT, true);
        dev.button_click(BTN_LEFT, false);
        litest_dispatch(li);

        litest_assert_button_event(li, LEFT, PRESSED);
        litest_assert_button_event(li, LEFT, RELEASED);

        dev.touch_up(0);
        litest_assert_empty_queue(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_up(0);
        litest_timeout_tap(li);

        litest_assert_button_event(li, LEFT, PRESSED);
        litest_assert_button_event(li, LEFT, RELEASED);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_tap_palm_dwt_tap() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !touchpad_has_palm_pressure(dev) {
            litest_not_applicable!();
        }

        let keyboard = litest_add_device(&dev.context(), DeviceType::Keyboard);

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_B, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        litest_dispatch(li);

        keyboard.keyboard_key(KEY_B, false);
        litest_drain_events(li);
        litest_timeout_dwt_long(li);

        // Changes to palm after dwt timeout
        dev.touch_move_to_extended(0, 50.0, 50.0, 50.0, 50.0, Some(&PALM_AXES), 1);
        litest_dispatch(li);

        dev.touch_up(0);
        litest_dispatch(li);

        litest_assert_empty_queue(li);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_tap_palm_3fg_start() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if litest_slot_count(dev) < 3 || !litest_has_palm_detect_size(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.push_event_frame();
        dev.touch_down(0, 50.0, 50.0);
        dev.touch_down(1, 55.0, 55.0);
        dev.touch_down(2, 99.0, 55.0); // edge palm
        dev.pop_event_frame();
        litest_dispatch(li);

        dev.touch_up(2); // release the palm
        litest_assert_empty_queue(li);

        dev.touch_up(0);
        dev.touch_up(1);

        litest_dispatch(li);
        litest_assert_button_event(li, RIGHT, PRESSED);
        litest_assert_button_event(li, RIGHT, RELEASED);
        litest_assert_empty_queue(li);
    });
}
