// Ported from libinput 1.31.3 (MIT):
//   test/test-touchpad.c, from touchpad_trackpoint_mb_click to the end of the file
// See LICENSES/libinput-MIT.txt.
//
// PORT: `litest_add(func, required, excluded)` is `litest_for_each_device(required, excluded, ...)`, the
// PORT: parametrized registrations loop over their parameters inside the one test; `LITEST_NOT_APPLICABLE` is
// PORT: `litest_not_applicable!()`, an early return from the device's run.
// PORT: a second context (`litest_create_context()` plus `libinput_path_add_device(devnode)`) is
// PORT: `litest_create_context_in(&dev.env)` plus `litest_path_add_device`, so it sees the same simulated device.

#[allow(unused_imports)]
use super::support::*;
use hypertk_evdev::*;
use hypertk_libinput::libinput::*;
use hypertk_libinput::libinput_private::Libinput;

// libinput-util.h
const VENDOR_ID_APPLE: i32 = 0x5ac;
const VENDOR_ID_CHICONY: i32 = 0x4f2;
const VENDOR_ID_GENERIC: i32 = 0x1209;
const VENDOR_ID_WACOM: i32 = 0x56a;

fn has_disable_while_typing(device: &LitestDevice) -> bool {
    libinput_device_config_dwt_is_available(&device.libinput_device()) != 0
}

fn dwt_init_paired_keyboard(li: &Ctx, touchpad: &LitestDevice) -> LitestDevice {
    let mut which = DeviceType::Keyboard;
    let vendor = touchpad.evdev().get_id_vendor();

    if vendor == VENDOR_ID_APPLE {
        which = DeviceType::AppleKeyboard;
    }

    if vendor == VENDOR_ID_CHICONY {
        which = DeviceType::AcerHawaiiKeyboard;
    }

    if vendor == VENDOR_ID_GENERIC {
        which = DeviceType::GenericUsbcomboKeyboard;
    }

    litest_add_device(li, which)
}

fn touchpad_has_touch_size(dev: &LitestDevice) -> bool {
    let evdev = dev.evdev();

    if !evdev.has_event_code(EV_ABS, ABS_MT_TOUCH_MAJOR) {
        return false;
    }

    if evdev.get_id_vendor() == VENDOR_ID_APPLE {
        return true;
    }

    false
}

#[track_caller]
fn assert_btnevent_from_device(device: &LitestDevice, button: u16, state: LibinputButtonState) {
    let li = &device.libinput;

    litest_dispatch(li);
    let e = libinput_get_event(li).expect("button event");
    litest_is_button_event(&e, u32::from(button), state);

    litest_assert!(libinput_event_get_device(&e) == device.libinput_device());
}

#[test]
fn touchpad_trackpoint_mb_click() {
    litest_with_device(DeviceType::SynapticsTrackpointButtons, |touchpad| {
        let li = touchpad.context();

        let trackpoint = litest_add_device(&li, DeviceType::Trackpoint);
        let status = libinput_device_config_scroll_set_method(
            &trackpoint.libinput_device(),
            LibinputConfigScrollMethod::OnButtonDown,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        litest_drain_events(&li);
        touchpad.button_click_debounced(&li, BTN_2, true); // middle
        touchpad.button_click_debounced(&li, BTN_2, false);

        assert_btnevent_from_device(&trackpoint, BTN_MIDDLE, LibinputButtonState::Pressed);
        assert_btnevent_from_device(&trackpoint, BTN_MIDDLE, LibinputButtonState::Released);
        litest_device_destroy(trackpoint);
    });
}

#[test]
fn touchpad_trackpoint_buttons_softbuttons() {
    litest_with_device(DeviceType::SynapticsTrackpointButtons, |touchpad| {
        let li = touchpad.context();

        let trackpoint = litest_add_device(&li, DeviceType::Trackpoint);

        litest_drain_events(&li);

        touchpad.touch_down(0, 95.0, 90.0);
        touchpad.button_click_debounced(&li, BTN_LEFT, true);
        touchpad.button_click_debounced(&li, BTN_1, true);
        touchpad.button_click_debounced(&li, BTN_LEFT, false);
        touchpad.touch_up(0);
        touchpad.button_click_debounced(&li, BTN_1, false);

        assert_btnevent_from_device(touchpad, BTN_RIGHT, LibinputButtonState::Pressed);
        assert_btnevent_from_device(&trackpoint, BTN_RIGHT, LibinputButtonState::Pressed);
        assert_btnevent_from_device(touchpad, BTN_RIGHT, LibinputButtonState::Released);
        assert_btnevent_from_device(&trackpoint, BTN_RIGHT, LibinputButtonState::Released);

        touchpad.touch_down(0, 95.0, 90.0);
        touchpad.button_click_debounced(&li, BTN_LEFT, true);
        touchpad.button_click_debounced(&li, BTN_1, true);
        touchpad.button_click_debounced(&li, BTN_1, false);
        touchpad.button_click_debounced(&li, BTN_LEFT, false);
        touchpad.touch_up(0);

        assert_btnevent_from_device(touchpad, BTN_RIGHT, LibinputButtonState::Pressed);
        assert_btnevent_from_device(&trackpoint, BTN_RIGHT, LibinputButtonState::Pressed);
        assert_btnevent_from_device(&trackpoint, BTN_RIGHT, LibinputButtonState::Released);
        assert_btnevent_from_device(touchpad, BTN_RIGHT, LibinputButtonState::Released);

        litest_device_destroy(trackpoint);
    });
}

#[test]
fn touchpad_trackpoint_buttons_2fg_scroll() {
    litest_with_device(DeviceType::SynapticsTrackpointButtons, |touchpad| {
        let li = touchpad.context();

        let trackpoint = litest_add_device(&li, DeviceType::Trackpoint);

        litest_drain_events(&li);

        touchpad.touch_down(0, 40.0, 70.0);
        touchpad.touch_down(1, 60.0, 70.0);
        touchpad.touch_move_two_touches(40.0, 70.0, 60.0, 70.0, 0.0, -40.0, 10);

        litest_dispatch(&li);
        litest_wait_for_event(&li);

        // Make sure we get scroll events but _not_ the scroll release
        while let Some(e) = libinput_get_event(&li) {
            let pev = litest_is_axis_event(
                &e,
                LibinputEventType::PointerScrollFinger,
                LibinputPointerAxis::ScrollVertical,
                None,
            );
            let val = litest_event_pointer_get_value(pev, LibinputPointerAxis::ScrollVertical);
            litest_assert!(val != 0.0);
        }

        touchpad.button_click_debounced(&li, BTN_1, true);
        assert_btnevent_from_device(&trackpoint, BTN_RIGHT, LibinputButtonState::Pressed);

        touchpad.touch_move_to(0, 40.0, 30.0, 40.0, 70.0, 10);
        touchpad.touch_move_to(1, 60.0, 30.0, 60.0, 70.0, 10);

        litest_assert_only_axis_events(&li, LibinputEventType::PointerScrollFinger);

        while let Some(e) = libinput_get_event(&li) {
            let pev = litest_is_axis_event(
                &e,
                LibinputEventType::PointerScrollFinger,
                LibinputPointerAxis::ScrollVertical,
                None,
            );
            let val = litest_event_pointer_get_value(pev, LibinputPointerAxis::ScrollVertical);
            litest_assert!(val != 0.0);
        }

        touchpad.button_click_debounced(&li, BTN_1, false);
        assert_btnevent_from_device(&trackpoint, BTN_RIGHT, LibinputButtonState::Released);

        // the movement lags behind the touch movement, so the first couple events can be downwards even though we
        // started scrolling up. do a short scroll up, drain those events, then we can use litest_assert_scroll()
        // which tests for the trailing 0/0 scroll for us.
        touchpad.touch_move_to(0, 40.0, 70.0, 40.0, 60.0, 10);
        touchpad.touch_move_to(1, 60.0, 70.0, 60.0, 60.0, 10);
        litest_assert_only_axis_events(&li, LibinputEventType::PointerScrollFinger);
        touchpad.touch_move_to(0, 40.0, 60.0, 40.0, 30.0, 10);
        touchpad.touch_move_to(1, 60.0, 60.0, 60.0, 30.0, 10);

        touchpad.touch_up(0);
        touchpad.touch_up(1);

        litest_dispatch(&li);

        litest_assert_scroll(
            &li,
            LibinputEventType::PointerScrollFinger,
            LibinputPointerAxis::ScrollVertical,
            -1,
        );

        litest_device_destroy(trackpoint);
    });
}

#[test]
fn touchpad_trackpoint_no_trackpoint() {
    litest_with_device(DeviceType::SynapticsTrackpointButtons, |touchpad| {
        let li = &touchpad.libinput;

        litest_drain_events(li);
        touchpad.button_click(BTN_0, true); // left
        touchpad.button_click(BTN_0, false);
        litest_assert_empty_queue(li);

        touchpad.button_click(BTN_1, true); // right
        touchpad.button_click(BTN_1, false);
        litest_assert_empty_queue(li);

        touchpad.button_click(BTN_2, true); // middle
        touchpad.button_click(BTN_2, false);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_initial_state() {
    let params = Parameters::new().named_i32(
        "axis",
        &[litest_named_i32!(ABS_X), litest_named_i32!(ABS_Y)],
    );
    litest_for_each_device_params(LITEST_TOUCHPAD, LITEST_ANY, &params, |dev, test_params| {
        let mut x = 40.0;
        let mut y = 60.0;
        let axis = test_params.get_i32("axis");

        let libinput1 = &dev.libinput;

        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        dev.touch_down(0, x, y);
        dev.touch_up(0);

        // device is now on some x/y value
        litest_drain_events(libinput1);

        let libinput2 = litest_create_context_in(&dev.env);
        litest_path_add_device(&libinput2, dev);
        litest_drain_events(&libinput2);

        if axis == i32::from(ABS_X) {
            x = 30.0;
        } else {
            y = 30.0;
        }

        dev.touch_down(0, x, y);
        litest_dispatch(libinput1);
        litest_dispatch(&libinput2);
        dev.touch_move_to(0, x, y, 70.0, 70.0, 10);
        litest_dispatch(libinput1);
        litest_dispatch(&libinput2);
        dev.touch_up(0);
        litest_dispatch(libinput1);
        litest_dispatch(&libinput2);

        litest_wait_for_event(libinput1);
        litest_wait_for_event(&libinput2);

        while libinput_next_event_type(libinput1) != LibinputEventType::None {
            let ev1 = libinput_get_event(libinput1).expect("event in the first context");
            let ev2 = libinput_get_event(&libinput2).expect("event in the second context");

            let p1 = litest_is_motion_event(&ev1);
            let p2 = litest_is_motion_event(&ev2);

            litest_assert_int_eq!(
                libinput_event_get_type(&ev1) as u32,
                libinput_event_get_type(&ev2) as u32
            );

            litest_assert_double_eq!(
                libinput_event_pointer_get_dx(p1),
                libinput_event_pointer_get_dx(p2)
            );
            litest_assert_double_eq!(
                libinput_event_pointer_get_dy(p1),
                libinput_event_pointer_get_dy(p2)
            );
        }

        litest_destroy_context(libinput2);
    });
}

#[test]
fn touchpad_fingers_down_before_init() {
    let params = Parameters::new().i32("fingers", &[1, 2, 3, 4, 5]);
    litest_for_each_device_params(LITEST_TOUCHPAD, LITEST_ANY, &params, |dev, test_params| {
        let finger_count = test_params.get_i32("fingers");
        let map = [
            0,
            BTN_TOOL_PEN,
            BTN_TOOL_DOUBLETAP,
            BTN_TOOL_TRIPLETAP,
            BTN_TOOL_QUADTAP,
            BTN_TOOL_QUINTTAP,
        ];
        let code = map[finger_count as usize];

        if !dev.evdev().has_event_code(EV_KEY, code) {
            litest_not_applicable!();
        }

        // Fingers down but before we have the real context
        for i in 0..finger_count {
            if litest_slot_count(dev) >= finger_count {
                dev.touch_down(i as u32, f64::from(20 + 10 * i), 30.0);
            } else {
                dev.event(EV_KEY, code, 1);
            }
        }

        litest_drain_events(&dev.libinput);

        // create anew context that already has the fingers down
        let li = litest_create_context_in(&dev.env);
        litest_path_add_device(&li, dev);
        litest_drain_events(&li);

        for x in 0..10 {
            for i in 0..finger_count {
                if litest_slot_count(dev) < finger_count {
                    break;
                }
                dev.touch_move(i as u32, f64::from(20 + 10 * i + x), 30.0);
                litest_dispatch(&li);
            }
            litest_dispatch(&li);
        }
        litest_dispatch(&li);
        litest_assert_empty_queue(&li);

        for i in 0..finger_count {
            if litest_slot_count(dev) >= finger_count {
                dev.touch_up(i as u32);
            } else {
                dev.event(EV_KEY, code, 0);
            }
            litest_dispatch(&li);
        }

        litest_assert_empty_queue(&li);

        litest_destroy_context(li);
    });
}

// This just tests that we don't completely screw up in one specific case. The test likely needs to be removed if it
// starts failing in the future.
//
// Where we get touch releases during SYN_DROPPED, libevdev < 1.9.0 gives us wrong event sequence during sync, see
// https://gitlab.freedesktop.org/libevdev/libevdev/merge_requests/19
//
// libinput 1.15.1 ended up dropping our slot count to 0, making the touchpad unusable, see #422. This test just checks
// that we can still move the pointer and scroll where we trigger such a sequence. This tests for the worst-case
// scenario - where we previously reset to a slot count of 0.
//
// However, the exact behavior depends on how many slots were stopped/restarted during SYN_DROPPED, a single test is
// barely useful. libinput will still do the wrong thing if you start with e.g. 3fg on the touchpad and release one or
// two of them. But since this needs to be fixed in libevdev, here is the most important test.
#[test]
fn touchpad_state_after_syn_dropped_2fg_change() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);
        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        dev.touch_down(0, 10.0, 10.0);
        litest_dispatch(li);

        // Force a SYN_DROPPED
        for i in 0..500 {
            dev.touch_move(0, 10.0 + 0.1 * f64::from(i), 10.0 + 0.1 * f64::from(i));
        }

        // still within SYN_DROPPED
        dev.touch_up(0);
        dev.touch_down(0, 50.0, 50.0);
        dev.touch_down(1, 70.0, 50.0);

        litest_dispatch(li);
        litest_drain_events(li);

        dev.touch_up(0);
        dev.touch_up(1);

        // 2fg scrolling still works?
        dev.touch_down(0, 50.0, 50.0);
        dev.touch_down(1, 70.0, 50.0);
        dev.touch_move_two_touches(50.0, 50.0, 70.0, 50.0, 0.0, -20.0, 10);
        dev.touch_up(0);
        dev.touch_up(1);
        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);

        // pointer motion still works?
        dev.touch_down(0, 50.0, 50.0);
        for i in 0..10 {
            dev.touch_move(0, 10.0 + 0.1 * f64::from(i), 10.0 + 0.1 * f64::from(i));
        }
        dev.touch_up(0);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn touchpad_dwt_single_key() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_dispatch(&li);
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);

        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        litest_timeout_dwt_long(&li);

        // after timeout  - motion events
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);

        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_ext_and_int_keyboard() {
    litest_with_device(DeviceType::SynapticsI2c, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());

        // Yubikey is initialized first
        let yubikey = litest_add_device(&li, DeviceType::Yubikey);
        litest_drain_events(&li);

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_dispatch(&li);
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);

        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        litest_timeout_dwt_short(&li);

        // after timeout  - motion events
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);

        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        litest_device_destroy(keyboard);
        litest_device_destroy(yubikey);
    });
}

#[test]
fn touchpad_dwt_enable_touch() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_dispatch(&li);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        // finger down after last key event, but we're still within timeout - no events
        msleep(10);
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        litest_assert_empty_queue(&li);

        litest_timeout_dwt_short(&li);

        // same touch after timeout  - motion events
        touchpad.touch_move_to(0, 70.0, 50.0, 50.0, 50.0, 10);
        touchpad.touch_up(0);

        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_touch_hold() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        msleep(1); // make sure touch starts after key press
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 5);

        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        // touch still down - no events
        keyboard.keyboard_key(KEY_A, false);
        litest_dispatch(&li);
        touchpad.touch_move_to(0, 70.0, 50.0, 30.0, 50.0, 5);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        // touch still down - no events
        litest_timeout_dwt_short(&li);
        touchpad.touch_move_to(0, 30.0, 50.0, 50.0, 50.0, 5);
        touchpad.touch_up(0);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_key_hold() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        litest_dispatch(&li);
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 5);
        touchpad.touch_up(0);

        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);
        keyboard.keyboard_key(KEY_A, false);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_key_hold_timeout() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        litest_dispatch(&li);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);
        litest_timeout_dwt_long(&li);
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 5);
        touchpad.touch_up(0);

        litest_assert_empty_queue(&li);

        keyboard.keyboard_key(KEY_A, false);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);
        // key is up, but still within timeout
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 5);
        touchpad.touch_up(0);
        litest_assert_empty_queue(&li);

        // expire timeout
        litest_timeout_dwt_long(&li);
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 5);
        touchpad.touch_up(0);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_key_hold_timeout_existing_touch_cornercase() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        // Note: this tests for the current behavior of a cornercase, and the behaviour is essentially a bug. If this
        // test fails it may be because the buggy behavior was fixed.

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        litest_dispatch(&li);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);
        litest_timeout_dwt_long(&li);

        // Touch starting after re-issuing the dwt timeout
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 5);

        litest_assert_empty_queue(&li);

        keyboard.keyboard_key(KEY_A, false);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);
        // key is up, but still within timeout
        touchpad.touch_move_to(0, 70.0, 50.0, 50.0, 50.0, 5);
        litest_assert_empty_queue(&li);

        // Expire dwt timeout. Because the touch started after re-issuing the last timeout, it looks like the touch
        // started after the last key press. Such touches are enabled for pointer motion by libinput when dwt expires.
        // This is buggy behavior and not what a user would typically expect. But it's hard to trigger in real life
        // too.
        litest_timeout_dwt_long(&li);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 5);
        touchpad.touch_up(0);
        // If the below check for motion event fails because no events are in the pipe, the buggy behavior was fixed
        // and this test case can be removed
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_key_hold_timeout_existing_touch() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        litest_dispatch(&li);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 5);
        litest_timeout_dwt_long(&li);

        litest_assert_empty_queue(&li);

        keyboard.keyboard_key(KEY_A, false);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);
        // key is up, but still within timeout
        touchpad.touch_move_to(0, 70.0, 50.0, 50.0, 50.0, 5);
        litest_assert_empty_queue(&li);

        // expire timeout, but touch started before release
        litest_timeout_dwt_long(&li);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 5);
        touchpad.touch_up(0);
        litest_assert_empty_queue(&li);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_type() {
    let params = Parameters::new().u32("timeout", &[0, 120, 300, 900]);
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_ANY,
        &params,
        |touchpad, test_params| {
            let li = touchpad.context();
            let timeout = test_params.get_u32("timeout");

            if !has_disable_while_typing(touchpad) {
                litest_not_applicable!();
            }

            let keyboard = dwt_init_paired_keyboard(&li, touchpad);
            litest_disable_tap(&touchpad.libinput_device());
            litest_disable_hold_gestures(&touchpad.libinput_device());
            litest_drain_events(&li);

            if timeout != 0 {
                let status =
                    libinput_device_config_dwt_set_timeout(&touchpad.libinput_device(), timeout);
                litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
            }

            for _ in 0..5 {
                keyboard.keyboard_key(KEY_A, true);
                keyboard.keyboard_key(KEY_A, false);
                litest_dispatch(&li);
            }

            litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

            touchpad.touch_down(0, 50.0, 50.0);
            touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 5);
            touchpad.touch_up(0);
            litest_assert_empty_queue(&li);

            if timeout != 0 {
                litest_timeout(&li, u64::from(timeout));
            } else {
                litest_timeout_dwt_long(&li);
            }

            touchpad.touch_down(0, 50.0, 50.0);
            touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 5);
            touchpad.touch_up(0);
            litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

            litest_device_destroy(keyboard);
        },
    );
}

#[test]
fn touchpad_dwt_type_short_timeout() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        for _ in 0..5 {
            keyboard.keyboard_key(KEY_A, true);
            keyboard.keyboard_key(KEY_A, false);
            litest_dispatch(&li);
        }

        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 5);
        touchpad.touch_up(0);
        litest_assert_empty_queue(&li);

        litest_timeout_dwt_short(&li);
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 5);
        touchpad.touch_up(0);
        litest_assert_empty_queue(&li);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_modifier_no_dwt() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();
        let modifiers = [
            KEY_LEFTCTRL,
            KEY_RIGHTCTRL,
            KEY_LEFTALT,
            KEY_RIGHTALT,
            KEY_LEFTSHIFT,
            KEY_RIGHTSHIFT,
            KEY_FN,
            KEY_CAPSLOCK,
            KEY_TAB,
            KEY_COMPOSE,
            KEY_RIGHTMETA,
            KEY_LEFTMETA,
            KEY_ESC,
            KEY_KPASTERISK,
            KEY_F1,
        ];

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        for key in modifiers {
            keyboard.keyboard_key(key, true);
            keyboard.keyboard_key(key, false);
            litest_dispatch(&li);

            litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

            touchpad.touch_down(0, 50.0, 50.0);
            touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 5);
            touchpad.touch_up(0);
            litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);
        }

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_shift_combo_triggers_dwt() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();
        let modifiers = [KEY_LEFTSHIFT, KEY_RIGHTSHIFT];

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        for key in modifiers {
            keyboard.keyboard_key(key, true);
            keyboard.keyboard_key(KEY_A, true);
            keyboard.keyboard_key(KEY_A, false);
            keyboard.keyboard_key(key, false);
            litest_dispatch(&li);

            litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

            touchpad.touch_down(0, 50.0, 50.0);
            touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 5);
            touchpad.touch_up(0);
            litest_assert_empty_queue(&li);
        }

        litest_timeout_dwt_long(&li);
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 5);
        touchpad.touch_up(0);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        litest_device_destroy(keyboard);
    });
}

/// The modifiers of the modifier-combo tests.
const COMBO_MODIFIERS: [u16; 10] = [
    KEY_LEFTCTRL,
    KEY_RIGHTCTRL,
    KEY_LEFTALT,
    KEY_RIGHTALT,
    KEY_FN,
    KEY_CAPSLOCK,
    KEY_TAB,
    KEY_COMPOSE,
    KEY_RIGHTMETA,
    KEY_LEFTMETA,
];

#[test]
fn touchpad_dwt_modifier_combo_no_dwt() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();
        let modifiers = COMBO_MODIFIERS;

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        for key in modifiers {
            keyboard.keyboard_key(key, true);
            keyboard.keyboard_key(KEY_A, true);
            keyboard.keyboard_key(KEY_A, false);
            keyboard.keyboard_key(KEY_B, true);
            keyboard.keyboard_key(KEY_B, false);
            keyboard.keyboard_key(key, false);
            litest_dispatch(&li);

            litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

            touchpad.touch_down(0, 50.0, 50.0);
            touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 5);
            touchpad.touch_up(0);
            litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);
        }

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_modifier_combo_dwt_after() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();
        let modifiers = COMBO_MODIFIERS;

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        for key in modifiers {
            keyboard.keyboard_key(key, true);
            keyboard.keyboard_key(KEY_A, true);
            keyboard.keyboard_key(KEY_A, false);
            keyboard.keyboard_key(key, false);
            litest_dispatch(&li);

            keyboard.keyboard_key(KEY_A, true);
            keyboard.keyboard_key(KEY_A, false);
            litest_dispatch(&li);
            litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

            touchpad.touch_down(0, 50.0, 50.0);
            touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 5);
            touchpad.touch_up(0);
            litest_assert_empty_queue(&li);

            litest_timeout_dwt_long(&li);
        }

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_modifier_combo_dwt_remains() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();
        let modifiers = COMBO_MODIFIERS;

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        for key in modifiers {
            keyboard.keyboard_key(KEY_A, true);
            keyboard.keyboard_key(KEY_A, false);
            litest_dispatch(&li);

            // this can't really be tested directly. The above key should enable dwt, the next key continues and
            // extends the timeout as usual (despite the modifier combo). but testing for timeout differences is
            // fickle, so all we can test though is that dwt is still on after the modifier combo and does not get
            // disabled immediately.
            keyboard.keyboard_key(key, true);
            keyboard.keyboard_key(KEY_A, true);
            keyboard.keyboard_key(KEY_A, false);
            keyboard.keyboard_key(key, false);
            litest_dispatch(&li);

            litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

            touchpad.touch_down(0, 50.0, 50.0);
            touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 5);
            touchpad.touch_up(0);
            litest_assert_empty_queue(&li);

            litest_timeout_dwt_long(&li);
        }

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_fkeys_no_dwt() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        for key in KEY_F1..KEY_CNT {
            if libinput_device_keyboard_has_key(&keyboard.libinput_device(), u32::from(key)) == 0 {
                continue;
            }

            keyboard.keyboard_key(key, true);
            keyboard.keyboard_key(key, false);
            litest_dispatch(&li);

            litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

            touchpad.touch_down(0, 50.0, 50.0);
            touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 5);
            touchpad.touch_up(0);
            litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);
        }

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_tap() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_enable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        litest_dispatch(&li);
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_up(0);

        keyboard.keyboard_key(KEY_A, false);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        litest_timeout_dwt_short(&li);
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_up(0);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerButton);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_tap_drag() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_enable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        litest_dispatch(&li);
        msleep(1); // make sure touch starts after key press
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_up(0);
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 5);

        keyboard.keyboard_key(KEY_A, false);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        litest_timeout_dwt_short(&li);
        touchpad.touch_move_to(0, 70.0, 50.0, 50.0, 50.0, 5);
        touchpad.touch_up(0);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_click() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.button_click(BTN_LEFT, true);
        touchpad.button_click(BTN_LEFT, false);
        litest_dispatch(&li);
        touchpad.touch_up(0);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerButton);

        keyboard.keyboard_key(KEY_A, false);

        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_edge_scroll() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_CLICKPAD, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        litest_enable_edge_scroll(touchpad);

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        touchpad.touch_down(0, 99.0, 20.0);
        litest_timeout_edgescroll(&li);
        litest_assert_empty_queue(&li);

        // edge scroll timeout is 300ms atm, make sure we don't accidentally exit the DWT timeout
        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_dispatch(&li);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        touchpad.touch_move_to(0, 99.0, 20.0, 99.0, 80.0, 60);
        litest_dispatch(&li);
        litest_assert_empty_queue(&li);

        touchpad.touch_move_to(0, 99.0, 80.0, 99.0, 20.0, 60);
        touchpad.touch_up(0);
        litest_dispatch(&li);
        litest_assert_empty_queue(&li);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_edge_scroll_interrupt() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_CLICKPAD, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        litest_enable_edge_scroll(touchpad);

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_drain_events(&li);

        touchpad.touch_down(0, 99.0, 20.0);
        litest_timeout_edgescroll(&li);
        touchpad.touch_move_to(0, 99.0, 20.0, 99.0, 30.0, 10);
        litest_dispatch(&li);
        litest_assert_only_axis_events(&li, LibinputEventType::PointerScrollFinger);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);

        // scroll stop events (low and high resolution)
        litest_wait_for_event(&li);
        litest_assert_axis_end_sequence(
            &li,
            LibinputEventType::PointerScrollFinger,
            LibinputPointerAxis::ScrollVertical,
            LibinputPointerAxisSource::Finger,
        );

        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        litest_timeout_dwt_long(&li);

        // Known bad behavior: a touch starting to edge-scroll before dwt kicks in will stop to scroll but be
        // recognized as normal pointer-moving touch once the timeout expires. We'll fix that when we need to.
        touchpad.touch_move_to(0, 99.0, 30.0, 99.0, 80.0, 10);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_config_default_timeout() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        if libinput_device_config_dwt_is_available(device) == 0 {
            litest_not_applicable!();
        }

        litest_assert_int_eq!(
            libinput_device_config_dwt_get_default_timeout(device),
            500u32
        );
    });
}

#[test]
fn touchpad_dwt_config_default_on() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        if dev.evdev().get_id_vendor() == VENDOR_ID_WACOM
            || dev.evdev().get_id_bustype() == i32::from(BUS_BLUETOOTH)
        {
            litest_assert!(libinput_device_config_dwt_is_available(device) == 0);
            litest_not_applicable!();
        }

        litest_assert!(libinput_device_config_dwt_is_available(device) != 0);
        let state = libinput_device_config_dwt_get_enabled(device);
        litest_assert_enum_eq!(state, LibinputConfigDwtState::Enabled);
        let state = libinput_device_config_dwt_get_default_enabled(device);
        litest_assert_enum_eq!(state, LibinputConfigDwtState::Enabled);

        let timeout = libinput_device_config_dwt_get_timeout(device);
        litest_assert_int_eq!(timeout, 500u32);

        let status =
            libinput_device_config_dwt_set_enabled(device, LibinputConfigDwtState::Enabled);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        let status =
            libinput_device_config_dwt_set_enabled(device, LibinputConfigDwtState::Disabled);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        let status = libinput_device_config_dwt_set_enabled(device, LibinputConfigDwtState(3));
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);

        // Configurable even if disabled
        let status = libinput_device_config_dwt_set_timeout(device, 600);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        let timeout = libinput_device_config_dwt_get_timeout(device);
        litest_assert_int_eq!(timeout, 600u32);

        // Too short, too long
        let status = libinput_device_config_dwt_set_timeout(device, 99);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
        let timeout = libinput_device_config_dwt_get_timeout(device);
        litest_assert_int_eq!(timeout, 600u32);
        let status = libinput_device_config_dwt_set_timeout(device, 5001);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
        let timeout = libinput_device_config_dwt_get_timeout(device);
        litest_assert_int_eq!(timeout, 600u32);
    });
}

#[test]
fn touchpad_dwtp_config_default_timeout() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        if libinput_device_config_dwtp_is_available(device) == 0 {
            litest_not_applicable!();
        }

        litest_assert_int_eq!(
            libinput_device_config_dwtp_get_default_timeout(device),
            300u32
        );
    });
}

#[test]
fn touchpad_dwtp_config_default_on() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        if litest_touchpad_is_external(dev) {
            litest_assert!(libinput_device_config_dwtp_is_available(device) == 0);
            litest_not_applicable!();
        }

        litest_assert!(libinput_device_config_dwtp_is_available(device) != 0);
        let state = libinput_device_config_dwtp_get_enabled(device);
        litest_assert_enum_eq!(state, LibinputConfigDwtpState::Enabled);
        let state = libinput_device_config_dwtp_get_default_enabled(device);
        litest_assert_enum_eq!(state, LibinputConfigDwtpState::Enabled);

        let status =
            libinput_device_config_dwtp_set_enabled(device, LibinputConfigDwtpState::Enabled);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        let status =
            libinput_device_config_dwtp_set_enabled(device, LibinputConfigDwtpState::Disabled);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        let status = libinput_device_config_dwtp_set_enabled(device, LibinputConfigDwtpState(3));
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
    });
}

#[test]
fn touchpad_dwt_config_default_off() {
    litest_for_each_device(LITEST_ANY, LITEST_TOUCHPAD, |dev| {
        let device = &dev.libinput_device();

        litest_assert!(libinput_device_config_dwt_is_available(device) == 0);
        let state = libinput_device_config_dwt_get_enabled(device);
        litest_assert_enum_eq!(state, LibinputConfigDwtState::Disabled);
        let state = libinput_device_config_dwt_get_default_enabled(device);
        litest_assert_enum_eq!(state, LibinputConfigDwtState::Disabled);

        let status =
            libinput_device_config_dwt_set_enabled(device, LibinputConfigDwtState::Enabled);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);
        let status =
            libinput_device_config_dwt_set_enabled(device, LibinputConfigDwtState::Disabled);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        let status = libinput_device_config_dwt_set_enabled(device, LibinputConfigDwtState(3));
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
    });
}

#[test]
fn touchpad_dwtp_config_default_off() {
    litest_for_each_device(LITEST_ANY, LITEST_TOUCHPAD, |dev| {
        let device = &dev.libinput_device();

        litest_assert!(libinput_device_config_dwtp_is_available(device) == 0);
        let state = libinput_device_config_dwtp_get_enabled(device);
        litest_assert_enum_eq!(state, LibinputConfigDwtpState::Disabled);
        let state = libinput_device_config_dwtp_get_default_enabled(device);
        litest_assert_enum_eq!(state, LibinputConfigDwtpState::Disabled);

        let status =
            libinput_device_config_dwtp_set_enabled(device, LibinputConfigDwtpState::Enabled);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);
        let status =
            libinput_device_config_dwtp_set_enabled(device, LibinputConfigDwtpState::Disabled);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        let status = libinput_device_config_dwtp_set_enabled(device, LibinputConfigDwtpState(3));
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
    });
}

fn disable_dwt(dev: &LitestDevice) {
    let expected = LibinputConfigStatus::Success;
    let status = libinput_device_config_dwt_set_enabled(
        &dev.libinput_device(),
        LibinputConfigDwtState::Disabled,
    );
    litest_assert_int_eq!(status as u32, expected as u32);
}

fn enable_dwt(dev: &LitestDevice) {
    let expected = LibinputConfigStatus::Success;
    let status = libinput_device_config_dwt_set_enabled(
        &dev.libinput_device(),
        LibinputConfigDwtState::Enabled,
    );
    litest_assert_int_eq!(status as u32, expected as u32);
}

#[test]
fn touchpad_dwt_disabled() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        disable_dwt(touchpad);

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);

        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_disable_during_touch() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        enable_dwt(touchpad);

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);

        touchpad.touch_down(0, 50.0, 50.0);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        litest_assert_empty_queue(&li);

        litest_timeout_dwt_long(&li);

        disable_dwt(touchpad);

        // touch already down -> keeps being ignored
        touchpad.touch_move_to(0, 70.0, 50.0, 50.0, 70.0, 10);
        touchpad.touch_up(0);

        litest_assert_empty_queue(&li);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_disable_before_touch() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        enable_dwt(touchpad);

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        disable_dwt(touchpad);
        litest_dispatch(&li);

        // touch down during timeout -> still discarded
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        litest_assert_empty_queue(&li);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_disable_during_key_release() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        enable_dwt(touchpad);

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        disable_dwt(touchpad);
        litest_dispatch(&li);
        keyboard.keyboard_key(KEY_A, false);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        // touch down during timeout, wait, should generate events
        touchpad.touch_down(0, 50.0, 50.0);
        litest_timeout_dwt_long(&li);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_disable_during_key_hold() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        enable_dwt(touchpad);

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        disable_dwt(touchpad);
        litest_dispatch(&li);

        // touch down during timeout, wait, should generate events
        touchpad.touch_down(0, 50.0, 50.0);
        litest_timeout_dwt_long(&li);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_enable_during_touch() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        disable_dwt(touchpad);

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        enable_dwt(touchpad);

        // touch already down -> still sends events
        touchpad.touch_move_to(0, 70.0, 50.0, 50.0, 70.0, 10);
        touchpad.touch_up(0);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_enable_before_touch() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        disable_dwt(touchpad);

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        enable_dwt(touchpad);
        litest_dispatch(&li);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_enable_during_tap() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        litest_enable_tap(&touchpad.libinput_device());
        disable_dwt(touchpad);
        litest_disable_hold_gestures(&touchpad.libinput_device());

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        touchpad.touch_down(0, 50.0, 50.0);
        litest_dispatch(&li);
        enable_dwt(touchpad);
        litest_dispatch(&li);
        touchpad.touch_up(0);
        litest_timeout_tap(&li);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerButton);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_dwt_remove_kbd_while_active() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();

        if !has_disable_while_typing(touchpad) {
            litest_not_applicable!();
        }

        litest_enable_tap(&touchpad.libinput_device());
        enable_dwt(touchpad);
        litest_disable_hold_gestures(&touchpad.libinput_device());

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_dispatch(&li);

        touchpad.touch_down(0, 50.0, 50.0);
        litest_dispatch(&li);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_drain_events(&li);

        litest_device_destroy(keyboard);
        litest_drain_events(&li);

        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_assert_empty_queue(&li);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn touchpad_dwt_apple() {
    litest_with_device(DeviceType::Bcm5974, |touchpad| {
        let li = touchpad.context();

        litest_assert!(has_disable_while_typing(touchpad));

        let apple_keyboard = litest_add_device(&li, DeviceType::AppleKeyboard);
        litest_drain_events(&li);

        apple_keyboard.keyboard_key(KEY_A, true);
        apple_keyboard.keyboard_key(KEY_A, false);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_dispatch(&li);
        litest_assert_empty_queue(&li);

        litest_device_destroy(apple_keyboard);
    });
}

#[test]
fn touchpad_dwt_acer_hawaii() {
    litest_with_device(DeviceType::AcerHawaiiTouchpad, |touchpad| {
        let li = touchpad.context();

        litest_assert!(has_disable_while_typing(touchpad));

        let hawaii_keyboard = litest_add_device(&li, DeviceType::AcerHawaiiKeyboard);
        litest_drain_events(&li);

        hawaii_keyboard.keyboard_key(KEY_A, true);
        hawaii_keyboard.keyboard_key(KEY_A, false);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_dispatch(&li);
        litest_assert_empty_queue(&li);

        litest_device_destroy(hawaii_keyboard);
    });
}

#[test]
fn touchpad_dwt_generic_usbcombo() {
    litest_with_device(DeviceType::GenericUsbcomboTouchpad, |touchpad| {
        let li = touchpad.context();

        litest_assert!(has_disable_while_typing(touchpad));

        // Only the generic keyboard can trigger DWT
        let keyboard = litest_add_device(&li, DeviceType::Keyboard);
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        let generic_keyboard = litest_add_device(&li, DeviceType::GenericUsbcomboKeyboard);
        litest_drain_events(&li);

        generic_keyboard.keyboard_key(KEY_A, true);
        generic_keyboard.keyboard_key(KEY_A, false);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_dispatch(&li);
        litest_assert_empty_queue(&li);

        litest_device_destroy(keyboard);
        litest_device_destroy(generic_keyboard);
    });
}

#[test]
fn touchpad_dwt_multiple_keyboards() {
    litest_with_device(DeviceType::SynapticsI2c, |touchpad| {
        let li = touchpad.context();

        litest_assert!(has_disable_while_typing(touchpad));

        enable_dwt(touchpad);

        let k1 = litest_add_device(&li, DeviceType::Keyboard);
        let k2 = litest_add_device(&li, DeviceType::Keyboard);

        k1.keyboard_key(KEY_A, true);
        k1.keyboard_key(KEY_A, false);
        litest_drain_events(&li);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_assert_empty_queue(&li);

        litest_timeout_dwt_short(&li);

        k2.keyboard_key(KEY_A, true);
        k2.keyboard_key(KEY_A, false);
        litest_drain_events(&li);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_assert_empty_queue(&li);

        litest_timeout_dwt_short(&li);

        litest_device_destroy(k1);
        litest_device_destroy(k2);
    });
}

#[test]
fn touchpad_dwt_remove_before_keyboard() {
    litest_with_device(DeviceType::Keyboard, |keyboard| {
        let li = keyboard.context();

        let touchpad = litest_add_device(&li, DeviceType::SynapticsRmi4);
        litest_assert!(has_disable_while_typing(&touchpad));

        litest_dispatch(&li);

        // remove the touchpad before the keyboard. this test can fail in valgrind only
        litest_device_destroy(touchpad);
    });
}

#[test]
fn touchpad_dwt_multiple_keyboards_bothkeys() {
    litest_with_device(DeviceType::SynapticsI2c, |touchpad| {
        let li = touchpad.context();

        litest_assert!(has_disable_while_typing(touchpad));

        enable_dwt(touchpad);

        let k1 = litest_add_device(&li, DeviceType::Keyboard);
        let k2 = litest_add_device(&li, DeviceType::Keyboard);

        k1.keyboard_key(KEY_A, true);
        k1.keyboard_key(KEY_A, false);
        k2.keyboard_key(KEY_B, true);
        k2.keyboard_key(KEY_B, false);
        litest_drain_events(&li);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_assert_empty_queue(&li);

        litest_device_destroy(k1);
        litest_device_destroy(k2);
    });
}

#[test]
fn touchpad_dwt_multiple_keyboards_bothkeys_modifier() {
    litest_with_device(DeviceType::SynapticsI2c, |touchpad| {
        let li = touchpad.context();

        litest_assert!(has_disable_while_typing(touchpad));

        enable_dwt(touchpad);

        let k1 = litest_add_device(&li, DeviceType::Keyboard);
        let k2 = litest_add_device(&li, DeviceType::Keyboard);

        k1.keyboard_key(KEY_RIGHTCTRL, true);
        k1.keyboard_key(KEY_RIGHTCTRL, false);
        k2.keyboard_key(KEY_B, true);
        k2.keyboard_key(KEY_B, false);
        litest_drain_events(&li);

        // If the keyboard is a single physical device, the above should trigger the modifier behavior for dwt. But
        // libinput views it as two separate devices and this is such a niche case that it doesn't matter. So we test
        // for the easy behavior: ctrl+B across two devices is *not* a dwt modifier combo
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_assert_empty_queue(&li);

        litest_device_destroy(k1);
        litest_device_destroy(k2);
    });
}

#[test]
fn touchpad_dwt_multiple_keyboards_remove() {
    let params = Parameters::new().named_i32(
        "which",
        &[
            litest_named_i32!(0, "first"),
            litest_named_i32!(1, "second"),
        ],
    );
    litest_with_device_params(
        DeviceType::SynapticsI2c,
        &params,
        |touchpad, test_params| {
            let li = touchpad.context();
            let which = test_params.get_i32("which");

            litest_assert_int_le!(which, 1);

            litest_assert!(has_disable_while_typing(touchpad));

            enable_dwt(touchpad);

            let mut keyboards = [
                Some(litest_add_device(&li, DeviceType::Keyboard)),
                Some(litest_add_device(&li, DeviceType::Keyboard)),
            ];

            let k0 = keyboards[0].as_ref().expect("keyboard");
            k0.keyboard_key(KEY_A, true);
            k0.keyboard_key(KEY_A, false);
            let k1 = keyboards[1].as_ref().expect("keyboard");
            k1.keyboard_key(KEY_B, true);
            k1.keyboard_key(KEY_B, false);
            litest_drain_events(&li);

            litest_timeout_dwt_short(&li);

            let removed = keyboards[(which % 2) as usize].take().expect("keyboard");
            let remained = keyboards[((which + 1) % 2) as usize]
                .take()
                .expect("keyboard");

            litest_device_destroy(removed);
            remained.keyboard_key(KEY_C, true);
            remained.keyboard_key(KEY_C, false);
            litest_drain_events(&li);

            touchpad.touch_down(0, 50.0, 50.0);
            touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
            touchpad.touch_up(0);
            litest_assert_empty_queue(&li);

            litest_device_destroy(remained);
        },
    );
}

fn has_thumb_detect(dev: &LitestDevice) -> bool {
    let Some((_w, h)) = libinput_device_get_size(&dev.libinput_device()) else {
        return false;
    };

    h >= 50.0
}

#[test]
fn touchpad_thumb_lower_area_movement() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !has_thumb_detect(dev) {
            litest_not_applicable!();
        }

        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        // Thumb below lower line - slow movement - no events
        dev.touch_down(0, 50.0, 99.0);
        dev.touch_move_to(0, 55.0, 99.0, 60.0, 99.0, 50);
        litest_assert_empty_queue(li);

        // Thumb below lower line - fast movement - events
        dev.touch_move_to(0, 60.0, 99.0, 90.0, 99.0, 30);
        dev.touch_up(0);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn touchpad_thumb_lower_area_movement_rethumb() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !has_thumb_detect(dev) {
            litest_not_applicable!();
        }

        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        // Thumb below lower line - fast movement - events
        dev.touch_down(0, 50.0, 99.0);
        dev.touch_move_to(0, 50.0, 99.0, 90.0, 99.0, 30);
        litest_drain_events(li);

        // slow movement after being a non-touch - still events
        dev.touch_move_to(0, 90.0, 99.0, 60.0, 99.0, 50);
        dev.touch_up(0);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn touchpad_thumb_speed_empty_slots() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        litest_disable_tap(&dev.libinput_device());
        litest_enable_2fg_scroll(dev);
        litest_disable_hold_gestures(&dev.libinput_device());

        if dev.evdev().get_num_slots() < 3 {
            litest_not_applicable!();
        }

        litest_drain_events(li);

        // exceed the speed movement threshold in slot 0, then lift the finger
        dev.touch_down(0, 50.0, 20.0);
        dev.touch_move_to(0, 50.0, 20.0, 70.0, 99.0, 15);
        dev.touch_up(0);

        litest_drain_events(li);

        // now scroll in slots 1 and 2, this should be a normal scroll event despite slot 0 exceeding the speed
        // threshold earlier
        dev.touch_down(1, 50.0, 50.0);
        dev.touch_down(2, 55.0, 50.0);
        litest_dispatch(li);
        // for (int i = 0, y = 50; i < 10; i++, y++)
        for y in 50..60 {
            dev.touch_move_to(1, 50.0, f64::from(y), 50.0, f64::from(y + 1), 1);
            dev.touch_move_to(2, 55.0, f64::from(y), 55.0, f64::from(y + 1), 1);
        }
        litest_dispatch(li);
        dev.touch_up(1);
        dev.touch_up(2);
        litest_dispatch(li);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollFinger,
            LibinputPointerAxis::ScrollVertical,
            2,
        );
    });
}

#[test]
fn touchpad_thumb_area_clickfinger() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !has_thumb_detect(dev) {
            litest_not_applicable!();
        }

        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        libinput_device_config_click_set_method(
            &dev.libinput_device(),
            LibinputConfigClickMethod::Clickfinger,
        );

        litest_drain_events(li);

        dev.touch_down(0, 50.0, 99.0); // thumb
        litest_dispatch(li);
        dev.touch_down(1, 60.0, 50.0);
        litest_dispatch(li);
        dev.button_click(BTN_LEFT, true);

        litest_dispatch(li);
        let event = libinput_get_event(li).expect("button event");
        litest_is_button_event(&event, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        drop(event);

        litest_assert_empty_queue(li);

        dev.button_click(BTN_LEFT, false);
        dev.touch_up(0);
        dev.touch_up(1);

        litest_drain_events(li);

        dev.touch_down(1, 60.0, 99.0); // thumb
        litest_dispatch(li);
        dev.touch_down(0, 50.0, 50.0);
        litest_dispatch(li);
        dev.button_click(BTN_LEFT, true);

        litest_dispatch(li);
        let event = libinput_get_event(li).expect("button event");
        litest_is_button_event(&event, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        drop(event);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_thumb_area_btnarea() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !has_thumb_detect(dev) {
            litest_not_applicable!();
        }

        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        libinput_device_config_click_set_method(
            &dev.libinput_device(),
            LibinputConfigClickMethod::ButtonAreas,
        );

        litest_drain_events(li);

        dev.touch_down(0, 90.0, 99.0); // thumb
        litest_dispatch(li);
        dev.button_click(BTN_LEFT, true);

        // button areas work as usual with a thumb

        litest_dispatch(li);
        let event = libinput_get_event(li).expect("button event");
        litest_is_button_event(&event, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);
        drop(event);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_thumb_no_doublethumb() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_disable_tap(&dev.libinput_device());
        litest_enable_clickfinger(dev);
        litest_disable_hold_gestures(&dev.libinput_device());

        if !has_thumb_detect(dev) {
            litest_not_applicable!();
        }

        litest_drain_events(li);

        // two touches in thumb area but we can't have two thumbs
        dev.touch_down(0, 50.0, 99.0);
        // random sleep interval. we don't have a thumb timer, but let's not put both touches down and move them
        // immediately because that should always be a scroll event anyway. Go with a delay in between to make it more
        // likely that this is really testing thumb detection.
        msleep(200);
        litest_dispatch(li);
        dev.touch_down(1, 70.0, 99.0);
        litest_dispatch(li);

        dev.touch_move_two_touches(50.0, 99.0, 70.0, 99.0, 0.0, -20.0, 10);
        dev.touch_up(0);
        dev.touch_up(1);

        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);
    });
}

#[test]
fn touchpad_tool_tripletap_touch_count() {
    litest_with_device(DeviceType::SynapticsTopbuttonpad, |dev| {
        let li = &dev.libinput;

        // Synaptics touchpads sometimes end one touch point while simultaneously setting BTN_TOOL_TRIPLETAP.
        // https://bugs.freedesktop.org/show_bug.cgi?id=91352
        litest_drain_events(li);
        litest_enable_clickfinger(dev);

        // touch 1 down
        dev.event(EV_ABS, ABS_MT_SLOT, 0);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, 1);
        dev.event(EV_ABS, ABS_MT_POSITION_X, 1200);
        dev.event(EV_ABS, ABS_MT_POSITION_Y, 3200);
        dev.event(EV_ABS, ABS_MT_PRESSURE, 78);
        dev.event(EV_ABS, ABS_X, 1200);
        dev.event(EV_ABS, ABS_Y, 3200);
        dev.event(EV_ABS, ABS_PRESSURE, 78);
        dev.event(EV_KEY, BTN_TOOL_FINGER, 1);
        dev.event(EV_KEY, BTN_TOUCH, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        msleep(2);

        // touch 2 down
        dev.event(EV_ABS, ABS_MT_SLOT, 1);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, 1);
        dev.event(EV_ABS, ABS_MT_POSITION_X, 3500);
        dev.event(EV_ABS, ABS_MT_POSITION_Y, 3500);
        dev.event(EV_ABS, ABS_MT_PRESSURE, 73);
        dev.event(EV_KEY, BTN_TOOL_FINGER, 0);
        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        msleep(2);

        // touch 3 down, coordinate jump + ends slot 1
        dev.event(EV_ABS, ABS_MT_SLOT, 0);
        dev.event(EV_ABS, ABS_MT_POSITION_X, 4000);
        dev.event(EV_ABS, ABS_MT_POSITION_Y, 4000);
        dev.event(EV_ABS, ABS_MT_PRESSURE, 78);
        dev.event(EV_ABS, ABS_MT_SLOT, 1);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
        dev.event(EV_ABS, ABS_X, 4000);
        dev.event(EV_ABS, ABS_Y, 4000);
        dev.event(EV_ABS, ABS_PRESSURE, 78);
        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
        dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        msleep(2);

        // slot 2 reactivated
        dev.event(EV_ABS, ABS_MT_SLOT, 0);
        dev.event(EV_ABS, ABS_MT_POSITION_X, 4000);
        dev.event(EV_ABS, ABS_MT_POSITION_Y, 4000);
        dev.event(EV_ABS, ABS_MT_PRESSURE, 78);
        dev.event(EV_ABS, ABS_MT_SLOT, 1);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, 3);
        dev.event(EV_ABS, ABS_MT_POSITION_X, 3500);
        dev.event(EV_ABS, ABS_MT_POSITION_Y, 3500);
        dev.event(EV_ABS, ABS_MT_PRESSURE, 73);
        dev.event(EV_ABS, ABS_X, 4000);
        dev.event(EV_ABS, ABS_Y, 4000);
        dev.event(EV_ABS, ABS_PRESSURE, 78);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        msleep(2);

        // now a click should trigger middle click
        dev.event(EV_KEY, BTN_LEFT, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        dev.event(EV_KEY, BTN_LEFT, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        litest_wait_for_event(li);
        let event = libinput_get_event(li).expect("button event");
        litest_is_button_event(&event, u32::from(BTN_MIDDLE), LibinputButtonState::Pressed);
        drop(event);
        let event = libinput_get_event(li).expect("button event");
        litest_is_button_event(&event, u32::from(BTN_MIDDLE), LibinputButtonState::Released);
        drop(event);

        // release everything
        dev.event(EV_ABS, ABS_MT_SLOT, 0);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
        dev.event(EV_ABS, ABS_MT_SLOT, 0);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
        dev.event(EV_KEY, BTN_TOOL_FINGER, 0);
        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
        dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 0);
        dev.event(EV_KEY, BTN_TOUCH, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
    });
}

#[test]
fn touchpad_tool_tripletap_touch_count_late() {
    litest_with_device(DeviceType::SynapticsTopbuttonpad, |dev| {
        let li = &dev.libinput;

        // Synaptics touchpads sometimes end one touch point after setting BTN_TOOL_TRIPLETAP.
        // https://gitlab.freedesktop.org/libinput/libinput/issues/99
        litest_drain_events(li);
        litest_enable_clickfinger(dev);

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
        msleep(10);

        // touch 2 and TRIPLETAP down
        dev.event(EV_ABS, ABS_MT_SLOT, 1);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, 1);
        dev.event(EV_ABS, ABS_MT_POSITION_X, 3500);
        dev.event(EV_ABS, ABS_MT_POSITION_Y, 3500);
        dev.event(EV_ABS, ABS_MT_PRESSURE, 73);
        dev.event(EV_KEY, BTN_TOOL_FINGER, 0);
        dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        msleep(10);

        // touch 2 up, coordinate jump + ends slot 1, TRIPLETAP stays
        litest_disable_log_handler(li);
        dev.event(EV_ABS, ABS_MT_SLOT, 0);
        dev.event(EV_ABS, ABS_MT_POSITION_X, 4000);
        dev.event(EV_ABS, ABS_MT_POSITION_Y, 4000);
        dev.event(EV_ABS, ABS_MT_PRESSURE, 78);
        dev.event(EV_ABS, ABS_MT_SLOT, 1);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
        dev.event(EV_ABS, ABS_X, 4000);
        dev.event(EV_ABS, ABS_Y, 4000);
        dev.event(EV_ABS, ABS_PRESSURE, 78);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        msleep(10);

        // slot 2 reactivated
        dev.event(EV_ABS, ABS_MT_SLOT, 0);
        dev.event(EV_ABS, ABS_MT_POSITION_X, 4000);
        dev.event(EV_ABS, ABS_MT_POSITION_Y, 4000);
        dev.event(EV_ABS, ABS_MT_PRESSURE, 78);
        dev.event(EV_ABS, ABS_MT_SLOT, 1);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, 3);
        dev.event(EV_ABS, ABS_MT_POSITION_X, 3500);
        dev.event(EV_ABS, ABS_MT_POSITION_Y, 3500);
        dev.event(EV_ABS, ABS_MT_PRESSURE, 73);
        dev.event(EV_ABS, ABS_X, 4000);
        dev.event(EV_ABS, ABS_Y, 4000);
        dev.event(EV_ABS, ABS_PRESSURE, 78);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        msleep(10);
        litest_restore_log_handler(li);

        // now a click should trigger middle click
        dev.event(EV_KEY, BTN_LEFT, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        dev.event(EV_KEY, BTN_LEFT, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        litest_wait_for_event(li);
        let event = libinput_get_event(li).expect("button event");
        litest_is_button_event(&event, u32::from(BTN_MIDDLE), LibinputButtonState::Pressed);
        drop(event);
        let event = libinput_get_event(li).expect("button event");
        litest_is_button_event(&event, u32::from(BTN_MIDDLE), LibinputButtonState::Released);
        drop(event);

        // release everything
        dev.event(EV_ABS, ABS_MT_SLOT, 0);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
        dev.event(EV_ABS, ABS_MT_SLOT, 0);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
        dev.event(EV_KEY, BTN_TOOL_FINGER, 0);
        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
        dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 0);
        dev.event(EV_KEY, BTN_TOUCH, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
    });
}

#[test]
fn touchpad_slot_swap() {
    litest_with_device(DeviceType::SynapticsTopbuttonpad, |dev| {
        let li = &dev.libinput;

        // Synaptics touchpads sometimes end the wrong touchpoint on finger up, causing the remaining slot to continue
        // with the other slot's coordinates.
        // https://bugs.freedesktop.org/show_bug.cgi?id=91352
        litest_drain_events(li);

        for first in 0..=1usize {
            let start: [[f64; 2]; 2] = [[50.0, 50.0], [60.0, 60.0]];
            let second = 1 - first;

            dev.touch_down(0, start[0][0], start[0][1]);
            litest_dispatch(li);
            dev.touch_down(1, start[1][0], start[1][1]);
            litest_dispatch(li);

            dev.touch_move_two_touches(
                start[first][0],
                start[first][1],
                start[second][0],
                start[second][1],
                30.0,
                30.0,
                10,
            );
            litest_drain_events(li);

            // release touch 0, continue other slot with 0's coords
            dev.push_event_frame();
            dev.touch_up(first as u32);
            dev.touch_move(
                second as u32,
                start[second][0] + 30.0,
                start[second][1] + 30.1,
            );
            dev.pop_event_frame();
            litest_dispatch(li);
            // If a gesture was detected, we need to go past the gesture timeout to trigger events. So let's move a
            // bit first to make sure it looks continuous, then wait, then move again to make sure we trigger events
            dev.touch_move_to(
                second as u32,
                start[first][0] + 30.0,
                start[first][1] + 30.0,
                50.0,
                21.0,
                10,
            );
            litest_dispatch(li);
            litest_timeout_gesture(li);
            litest_dispatch(li);
            // drain a potential scroll stop
            litest_drain_events(li);
            dev.touch_move_to(second as u32, 50.0, 21.0, 50.0, 11.0, 20);
            litest_dispatch(li);
            let mut event = libinput_get_event(li);
            loop {
                let ev = event.expect("motion event");
                let ptrev = litest_is_motion_event(&ev);
                litest_assert_double_eq!(libinput_event_pointer_get_dx(ptrev), 0.0);
                litest_assert_double_lt!(libinput_event_pointer_get_dy(ptrev), 1.0);

                drop(ev);
                event = libinput_get_event(li);
                if event.is_none() {
                    break;
                }
            }
            litest_assert_empty_queue(li);

            dev.touch_up(second as u32);
        }
    });
}

#[test]
fn touchpad_finger_always_down() {
    litest_with_device(DeviceType::SynapticsTopbuttonpad, |dev| {
        // Set BTN_TOOL_FINGER before a new context is initialized
        dev.event(EV_KEY, BTN_TOOL_FINGER, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);

        let li = litest_create_context_in(&dev.env);
        litest_path_add_device(&li, dev);
        litest_drain_events(&li);

        dev.touch_down(0, 50.0, 50.0);
        litest_dispatch(&li);
        dev.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);

        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        litest_destroy_context(li);
    });
}

#[test]
fn touchpad_time_usec() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 80.0, 50.0, 20);
        dev.touch_up(0);

        litest_dispatch(li);

        let mut event = libinput_get_event(li);
        litest_assert_notnull!(event.as_ref());

        while let Some(ev) = event {
            let ptrev = litest_is_motion_event(&ev);
            let utime = libinput_event_pointer_get_time_usec(ptrev);

            litest_assert_int_eq!(
                libinput_event_pointer_get_time(ptrev),
                (utime / 1000) as u32
            );
            drop(ev);
            event = libinput_get_event(li);
        }
    });
}

/// The do/while loop of the jump tests: every queued event is a small motion event, and there is at least one.
#[track_caller]
fn assert_no_big_jump(li: &Libinput) {
    let mut event = libinput_get_event(li);
    loop {
        let ev = event.expect("motion event");
        let ptrev = litest_is_motion_event(&ev);
        let dx = libinput_event_pointer_get_dx(ptrev);
        let dy = libinput_event_pointer_get_dy(ptrev);
        litest_assert_int_lt!((dx as i32).abs(), 20);
        litest_assert_int_lt!((dy as i32).abs(), 20);

        drop(ev);
        event = libinput_get_event(li);
        if event.is_none() {
            break;
        }
    }
}

#[test]
fn touchpad_jump_finger_motion() {
    litest_with_device(DeviceType::SynapticsClickpadX220, |dev| {
        let li = &dev.libinput;

        dev.touch_down(0, 20.0, 30.0);
        dev.touch_move_to(0, 20.0, 30.0, 90.0, 30.0, 10);
        litest_drain_events(li);

        // this test uses a specific test device to trigger a >20mm jump to test jumps. These numbers may not work on
        // any other device
        litest_disable_log_handler(li);
        dev.touch_move_to(0, 90.0, 30.0, 20.0, 80.0, 1);
        litest_assert_empty_queue(li);
        litest_restore_log_handler(li);

        dev.touch_move_to(0, 20.0, 80.0, 21.0, 81.0, 10);
        dev.touch_up(0);

        // expect lots of little events, no big jump
        litest_dispatch(li);
        assert_no_big_jump(li);
    });
}

#[test]
fn touchpad_jump_delta() {
    litest_with_device(DeviceType::SynapticsClickpadX220, |dev| {
        let li = &dev.libinput;

        dev.touch_down(0, 20.0, 30.0);
        dev.touch_move_to(0, 20.0, 30.0, 90.0, 30.0, 10);
        litest_drain_events(li);

        // this test uses a specific test device to trigger a >7mm but <20mm jump to test the delta jumps. These
        // numbers may not work on any other device
        litest_disable_log_handler(li);
        dev.touch_move(0, 90.0, 88.0);
        litest_assert_empty_queue(li);
        litest_restore_log_handler(li);

        dev.touch_move_to(0, 90.0, 88.0, 91.0, 89.0, 10);
        dev.touch_up(0);

        // expect lots of little events, no big jump
        litest_dispatch(li);
        assert_no_big_jump(li);
    });
}

#[test]
fn touchpad_disabled_on_mouse() {
    let params = Parameters::new().bool("suspend");
    litest_with_device_params(
        DeviceType::SynapticsClickpadX220,
        &params,
        |dev, test_params| {
            let li = dev.context();
            let suspend = test_params.get_bool("suspend");

            litest_drain_events(&li);
            litest_disable_hold_gestures(&dev.libinput_device());

            let status = libinput_device_config_send_events_set_mode(
                &dev.libinput_device(),
                LIBINPUT_CONFIG_SEND_EVENTS_DISABLED_ON_EXTERNAL_MOUSE,
            );
            litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

            dev.touch_down(0, 20.0, 30.0);
            dev.touch_move_to(0, 20.0, 30.0, 90.0, 30.0, 10);
            dev.touch_up(0);
            litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

            let mouse = litest_add_device(&li, DeviceType::Mouse);
            litest_assert_only_typed_events(&li, LibinputEventType::DeviceAdded);

            // Mouse hasn't sent events yet
            dev.touch_down(0, 20.0, 30.0);
            dev.touch_move_to(0, 20.0, 30.0, 90.0, 30.0, 10);
            dev.touch_up(0);
            litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

            // Now send the events
            mouse.event(EV_REL, REL_X, -1);
            mouse.event(EV_REL, REL_Y, 1);
            mouse.event(EV_SYN, SYN_REPORT, 0);
            litest_drain_events(&li);

            dev.touch_down(0, 20.0, 30.0);
            dev.touch_move_to(0, 20.0, 30.0, 90.0, 30.0, 10);
            dev.touch_up(0);
            litest_assert_empty_queue(&li);

            if suspend {
                // Disable external mouse -> expect touchpad events
                let status = libinput_device_config_send_events_set_mode(
                    &mouse.libinput_device(),
                    LIBINPUT_CONFIG_SEND_EVENTS_DISABLED,
                );
                litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

                dev.touch_down(0, 20.0, 30.0);
                dev.touch_move_to(0, 20.0, 30.0, 90.0, 30.0, 10);
                dev.touch_up(0);
                litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);
            }

            litest_device_destroy(mouse);
            litest_assert_only_typed_events(&li, LibinputEventType::DeviceRemoved);

            dev.touch_down(0, 20.0, 30.0);
            dev.touch_move_to(0, 20.0, 30.0, 90.0, 30.0, 10);
            dev.touch_up(0);
            litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);
        },
    );
}

#[test]
fn touchpad_disabled_double_mouse() {
    let params = Parameters::new().bool("suspend-nonsending").named_i32(
        "remove",
        &[
            litest_named_i32!(2, "sending-mouse"),
            litest_named_i32!(1, "nonsending-mouse"),
        ],
    );
    litest_with_device_params(
        DeviceType::SynapticsClickpadX220,
        &params,
        |dev, test_params| {
            let li = dev.context();
            let suspend_nonsending = test_params.get_bool("suspend-nonsending");
            let remove = test_params.get_i32("remove");

            litest_drain_events(&li);
            litest_disable_hold_gestures(&dev.libinput_device());

            let status = libinput_device_config_send_events_set_mode(
                &dev.libinput_device(),
                LIBINPUT_CONFIG_SEND_EVENTS_DISABLED_ON_EXTERNAL_MOUSE,
            );
            litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

            dev.touch_down(0, 20.0, 30.0);
            dev.touch_move_to(0, 20.0, 30.0, 90.0, 30.0, 10);
            dev.touch_up(0);
            litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

            let mut nonsending_mouse = Some(litest_add_device(&li, DeviceType::Mouse));
            let mut sending_mouse = Some(litest_add_device(&li, DeviceType::MouseLowDpi));
            litest_assert_only_typed_events(&li, LibinputEventType::DeviceAdded);

            // Mouse hasn't sent events yet
            dev.touch_down(0, 20.0, 30.0);
            dev.touch_move_to(0, 20.0, 30.0, 90.0, 30.0, 10);
            dev.touch_up(0);
            litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

            // Now send the events
            let sender = sending_mouse.as_ref().expect("sending mouse");
            sender.event(EV_REL, REL_X, -1);
            sender.event(EV_REL, REL_Y, 1);
            sender.event(EV_SYN, SYN_REPORT, 0);
            litest_drain_events(&li);

            if suspend_nonsending {
                // Disable one external mouse -> don't expect touchpad events
                let status = libinput_device_config_send_events_set_mode(
                    &nonsending_mouse
                        .as_ref()
                        .expect("nonsending mouse")
                        .libinput_device(),
                    LIBINPUT_CONFIG_SEND_EVENTS_DISABLED,
                );
                litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
            }

            dev.touch_down(0, 20.0, 30.0);
            dev.touch_move_to(0, 20.0, 30.0, 90.0, 30.0, 10);
            dev.touch_up(0);
            litest_assert_empty_queue(&li);

            match remove {
                1 => litest_device_destroy(nonsending_mouse.take().expect("nonsending mouse")),
                2 => litest_device_destroy(sending_mouse.take().expect("sending mouse")),
                _ => {}
            }
            litest_assert_only_typed_events(&li, LibinputEventType::DeviceRemoved);

            dev.touch_down(0, 20.0, 30.0);
            dev.touch_move_to(0, 20.0, 30.0, 90.0, 30.0, 10);
            dev.touch_up(0);

            // Removing the only mouse that sent events should resume our touchpad
            match remove {
                1 => litest_assert_empty_queue(&li),
                2 => litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion),
                _ => {}
            }

            if let Some(mouse) = sending_mouse.take() {
                litest_device_destroy(mouse);
            }
            if let Some(mouse) = nonsending_mouse.take() {
                litest_device_destroy(mouse);
            }
            litest_assert_only_typed_events(&li, LibinputEventType::DeviceRemoved);

            dev.touch_down(0, 20.0, 30.0);
            dev.touch_move_to(0, 20.0, 30.0, 90.0, 30.0, 10);
            dev.touch_up(0);
            litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);
        },
    );
}

fn touchpad_has_pressure(dev: &LitestDevice) -> bool {
    let evdev = dev.evdev();

    if dev.which == DeviceType::SynapticsPressurepad {
        return false;
    }

    if evdev.has_event_code(EV_ABS, ABS_MT_PRESSURE) {
        return evdev.get_abs_resolution(ABS_MT_PRESSURE) == 0;
    }

    if evdev.has_event_code(EV_ABS, ABS_PRESSURE) && !evdev.has_event_code(EV_ABS, ABS_MT_SLOT) {
        return true;
    }

    false
}

/// The `{ ABS_MT_PRESSURE, v }, { ABS_PRESSURE, v }` axis replacements of the pressure tests.
fn pressure_axes(value: f64) -> [AxisReplacement; 2] {
    [
        AxisReplacement {
            evcode: ABS_MT_PRESSURE,
            value,
        },
        AxisReplacement {
            evcode: ABS_PRESSURE,
            value,
        },
    ]
}

#[test]
fn touchpad_pressure() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut axes = pressure_axes(1.0);
        let threshold = 12.0;

        if !touchpad_has_pressure(dev) {
            litest_not_applicable!();
        }

        litest_drain_events(li);

        let mut pressure = 1.0; // in percent
        while pressure <= threshold + 1.0 {
            litest_axis_set_value(&mut axes, ABS_MT_PRESSURE, pressure);
            litest_axis_set_value(&mut axes, ABS_PRESSURE, pressure);
            dev.touch_down_extended(0, 50.0, 50.0, &axes);
            dev.touch_move_to_extended(0, 50.0, 50.0, 80.0, 80.0, Some(&axes), 10);
            dev.touch_up(0);
            if pressure < threshold {
                litest_assert_empty_queue(li);
            } else {
                litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
            }
            pressure += 1.0;
        }
    });
}

#[test]
fn touchpad_pressure_2fg() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;
        let axes = pressure_axes(5.0);

        if !touchpad_has_pressure(dev) {
            litest_not_applicable!();
        }

        litest_drain_events(li);

        dev.touch_down(0, 30.0, 50.0);
        dev.touch_down_extended(1, 50.0, 50.0, &axes);
        litest_dispatch(li);
        dev.touch_move_to(0, 30.0, 50.0, 80.0, 80.0, 10);
        litest_dispatch(li);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
        dev.touch_move_to_extended(1, 50.0, 50.0, 80.0, 80.0, Some(&axes), 10);
        litest_assert_empty_queue(li);
        dev.touch_move_to(0, 80.0, 80.0, 20.0, 50.0, 10);
        dev.touch_move_to_extended(1, 80.0, 80.0, 50.0, 50.0, Some(&axes), 10);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn touchpad_pressure_2fg_st() {
    litest_for_each_device(LITEST_TOUCHPAD | LITEST_SINGLE_TOUCH, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let axes = pressure_axes(5.0);

        if !touchpad_has_pressure(dev) {
            litest_not_applicable!();
        }

        // This is a bit of a weird test. We expect two fingers to be down as soon as doubletap is set, regardless of
        // pressure. But we don't have 2fg scrolling on st devices and 2 fingers down on a touchpad without 2fg
        // scrolling simply does not generate events. But that's the same result as if the fingers were ignored
        // because of pressure and we cannot know the difference.
        // So this test only keeps your CPU warm, not much else.
        litest_drain_events(li);

        dev.touch_down_extended(0, 50.0, 50.0, &axes);
        litest_dispatch(li);
        dev.event(EV_KEY, BTN_TOOL_FINGER, 0);
        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        dev.touch_move_to_extended(0, 50.0, 50.0, 80.0, 80.0, Some(&axes), 10);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_pressure_tap() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let axes = pressure_axes(5.0);

        if !touchpad_has_pressure(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down_extended(0, 50.0, 50.0, &axes);
        litest_dispatch(li);
        dev.touch_up(0);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_pressure_tap_2fg() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;
        let axes = pressure_axes(5.0);

        if !touchpad_has_pressure(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        // tap but too light
        dev.touch_down_extended(0, 40.0, 50.0, &axes);
        dev.touch_down_extended(1, 50.0, 50.0, &axes);
        litest_dispatch(li);
        dev.touch_up(0);
        dev.touch_up(1);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_pressure_tap_2fg_1fg_light() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;
        let axes = pressure_axes(5.0);

        if !touchpad_has_pressure(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        // double-tap with one finger too light
        dev.touch_down(0, 40.0, 50.0);
        dev.touch_down_extended(1, 50.0, 50.0, &axes);
        litest_dispatch(li);
        dev.touch_up(0);
        dev.touch_up(1);
        litest_dispatch(li);

        let event = libinput_get_event(li).expect("button event");
        litest_is_button_event(&event, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        drop(event);

        litest_timeout_tap(li);

        let event = libinput_get_event(li).expect("button event");
        litest_is_button_event(&event, u32::from(BTN_LEFT), LibinputButtonState::Released);
        drop(event);
    });
}

#[test]
fn touchpad_pressure_btntool() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;
        let axes = pressure_axes(5.0);

        // we only have tripletap, can't test 4 slots because nothing will happen
        if dev.evdev().get_num_slots() != 2 {
            litest_not_applicable!();
        }

        if !touchpad_has_pressure(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        // Two light touches down, doesn't count
        dev.touch_down_extended(0, 40.0, 50.0, &axes);
        dev.touch_down_extended(1, 45.0, 50.0, &axes);
        litest_dispatch(li);
        litest_assert_empty_queue(li);

        // Tripletap but since no finger is logically down, it doesn't count
        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
        dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_assert_empty_queue(li);

        // back to two fingers
        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 1);
        dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        // make one finger real
        dev.touch_move(0, 40.0, 50.0);
        litest_drain_events(li);

        // tripletap should now be 3 fingers tap
        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
        dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 1);
        dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_timeout_tap(li);

        litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Released);
    });
}

#[test]
fn touchpad_pressure_semi_mt_2fg_goes_light() {
    litest_for_each_device(LITEST_SEMI_MT, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let axes = [AxisReplacement {
            evcode: ABS_PRESSURE,
            value: 2.0,
        }];

        litest_enable_2fg_scroll(dev);
        litest_drain_events(li);

        dev.touch_down(0, 40.0, 50.0);
        dev.touch_down(1, 60.0, 50.0);
        dev.touch_move_two_touches(40.0, 50.0, 60.0, 50.0, 0.0, -20.0, 10);

        // This should trigger a scroll end event
        dev.push_event_frame();
        dev.touch_move_extended(0, 40.0, 31.0, &axes);
        dev.touch_move_extended(1, 60.0, 31.0, &axes);
        dev.pop_event_frame();
        litest_dispatch(li);

        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollFinger,
            LibinputPointerAxis::ScrollVertical,
            0,
        );

        dev.push_event_frame();
        dev.touch_move_extended(0, 40.0, 35.0, &axes);
        dev.touch_move_extended(1, 60.0, 35.0, &axes);
        dev.pop_event_frame();

        dev.push_event_frame();
        dev.touch_move_extended(0, 40.0, 40.0, &axes);
        dev.touch_move_extended(1, 60.0, 40.0, &axes);
        dev.pop_event_frame();
        litest_dispatch(li);
        litest_assert_empty_queue(li);
    });
}

/// The `{ ABS_MT_TOUCH_MAJOR, 0 }, { ABS_MT_TOUCH_MINOR, 0 }, { ABS_MT_ORIENTATION, 0 }` axes of the touch size tests.
fn touch_size_axes() -> [AxisReplacement; 3] {
    [
        AxisReplacement {
            evcode: ABS_MT_TOUCH_MAJOR,
            value: 0.0,
        },
        AxisReplacement {
            evcode: ABS_MT_TOUCH_MINOR,
            value: 0.0,
        },
        AxisReplacement {
            evcode: ABS_MT_ORIENTATION,
            value: 0.0,
        },
    ]
}

/// The `{ ABS_MT_TOUCH_MAJOR, 0 }, { ABS_MT_TOUCH_MINOR, 0 }` axes of the palm touch size tests.
fn palm_touch_size_axes() -> [AxisReplacement; 2] {
    [
        AxisReplacement {
            evcode: ABS_MT_TOUCH_MAJOR,
            value: 0.0,
        },
        AxisReplacement {
            evcode: ABS_MT_TOUCH_MINOR,
            value: 0.0,
        },
    ]
}

#[test]
fn touchpad_touch_size() {
    litest_for_each_device(LITEST_APPLE_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut axes = touch_size_axes();

        if !touchpad_has_touch_size(dev) {
            litest_not_applicable!();
        }

        litest_drain_events(li);

        litest_axis_set_value(&mut axes, ABS_MT_TOUCH_MAJOR, 1.0);
        litest_axis_set_value(&mut axes, ABS_MT_TOUCH_MINOR, 1.0);
        dev.touch_down_extended(0, 50.0, 50.0, &axes);
        dev.touch_move_to_extended(0, 50.0, 50.0, 80.0, 80.0, Some(&axes), 10);
        dev.touch_up(0);
        litest_assert_empty_queue(li);

        litest_axis_set_value(&mut axes, ABS_MT_TOUCH_MAJOR, 15.0);
        litest_axis_set_value(&mut axes, ABS_MT_TOUCH_MINOR, 15.0);
        dev.touch_down_extended(0, 50.0, 50.0, &axes);
        dev.touch_move_to_extended(0, 50.0, 50.0, 80.0, 80.0, Some(&axes), 10);
        dev.touch_up(0);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn touchpad_touch_size_2fg() {
    litest_for_each_device(LITEST_APPLE_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut axes = touch_size_axes();

        if !touchpad_has_touch_size(dev) {
            litest_not_applicable!();
        }

        litest_drain_events(li);
        litest_axis_set_value(&mut axes, ABS_MT_TOUCH_MAJOR, 15.0);
        litest_axis_set_value(&mut axes, ABS_MT_TOUCH_MINOR, 15.0);
        dev.touch_down_extended(0, 50.0, 50.0, &axes);
        dev.touch_move_to_extended(0, 50.0, 50.0, 80.0, 80.0, Some(&axes), 10);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        litest_axis_set_value(&mut axes, ABS_MT_TOUCH_MAJOR, 1.0);
        litest_axis_set_value(&mut axes, ABS_MT_TOUCH_MINOR, 1.0);
        dev.touch_down_extended(1, 70.0, 70.0, &axes);
        dev.touch_move_to_extended(1, 70.0, 70.0, 80.0, 90.0, Some(&axes), 10);
        litest_assert_empty_queue(li);

        litest_axis_set_value(&mut axes, ABS_MT_TOUCH_MAJOR, 15.0);
        litest_axis_set_value(&mut axes, ABS_MT_TOUCH_MINOR, 15.0);
        dev.touch_move_to_extended(0, 80.0, 80.0, 50.0, 50.0, Some(&axes), 10);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        dev.touch_up(1);
        dev.touch_up(0);
    });
}

#[test]
fn touchpad_palm_detect_touch_size() {
    litest_for_each_device(LITEST_APPLE_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut axes = palm_touch_size_axes();

        if !touchpad_has_touch_size(dev) || litest_touchpad_is_external(dev) {
            litest_not_applicable!();
        }

        litest_drain_events(li);

        // apply insufficient pressure
        litest_axis_set_value(&mut axes, ABS_MT_TOUCH_MAJOR, 30.0);
        litest_axis_set_value(&mut axes, ABS_MT_TOUCH_MINOR, 30.0);
        dev.touch_down_extended(0, 50.0, 50.0, &axes);
        dev.touch_move_to_extended(0, 50.0, 50.0, 80.0, 80.0, Some(&axes), 10);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        // apply sufficient pressure
        litest_axis_set_value_unchecked(&mut axes, ABS_MT_TOUCH_MAJOR, 90.0);
        litest_axis_set_value(&mut axes, ABS_MT_TOUCH_MINOR, 90.0);
        dev.touch_move_to_extended(0, 80.0, 80.0, 50.0, 50.0, Some(&axes), 10);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_palm_detect_touch_size_late() {
    litest_for_each_device(LITEST_APPLE_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut axes = palm_touch_size_axes();

        if !touchpad_has_touch_size(dev) || litest_touchpad_is_external(dev) {
            litest_not_applicable!();
        }

        litest_drain_events(li);

        // apply insufficient pressure
        litest_axis_set_value(&mut axes, ABS_MT_TOUCH_MAJOR, 30.0);
        litest_axis_set_value(&mut axes, ABS_MT_TOUCH_MINOR, 30.0);
        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 70.0, 80.0, 90.0, 10);
        litest_drain_events(li);
        litest_dispatch(li);
        dev.touch_move_to_extended(0, 80.0, 90.0, 50.0, 20.0, Some(&axes), 10);
        dev.touch_up(0);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        // apply sufficient pressure
        litest_axis_set_value_unchecked(&mut axes, ABS_MT_TOUCH_MAJOR, 90.0);
        litest_axis_set_value(&mut axes, ABS_MT_TOUCH_MINOR, 90.0);
        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 70.0, 80.0, 90.0, 10);
        litest_drain_events(li);
        litest_dispatch(li);
        dev.touch_move_to_extended(0, 80.0, 90.0, 50.0, 20.0, Some(&axes), 10);
        dev.touch_up(0);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_palm_detect_touch_size_keep_palm() {
    litest_for_each_device(LITEST_APPLE_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut axes = palm_touch_size_axes();

        if !touchpad_has_touch_size(dev) || litest_touchpad_is_external(dev) {
            litest_not_applicable!();
        }

        litest_drain_events(li);

        // apply insufficient pressure
        litest_axis_set_value(&mut axes, ABS_MT_TOUCH_MAJOR, 30.0);
        litest_axis_set_value(&mut axes, ABS_MT_TOUCH_MINOR, 30.0);
        dev.touch_down(0, 80.0, 90.0);
        dev.touch_move_to_extended(0, 80.0, 90.0, 50.0, 20.0, Some(&axes), 10);
        dev.touch_move_to(0, 50.0, 20.0, 80.0, 90.0, 10);
        dev.touch_up(0);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        // apply sufficient pressure
        litest_axis_set_value_unchecked(&mut axes, ABS_MT_TOUCH_MAJOR, 90.0);
        litest_axis_set_value(&mut axes, ABS_MT_TOUCH_MINOR, 90.0);
        dev.touch_down(0, 80.0, 90.0);
        dev.touch_move_to_extended(0, 80.0, 90.0, 50.0, 20.0, Some(&axes), 10);
        dev.touch_move_to(0, 50.0, 20.0, 80.0, 90.0, 10);
        dev.touch_up(0);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_palm_detect_touch_size_after_edge() {
    litest_for_each_device(LITEST_APPLE_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut axes = palm_touch_size_axes();

        if !touchpad_has_touch_size(dev)
            || litest_touchpad_is_external(dev)
            || !litest_has_palm_detect_size(dev)
            || !litest_has_2fg_scroll(dev)
        {
            litest_not_applicable!();
        }

        litest_enable_2fg_scroll(dev);
        litest_drain_events(li);

        // apply sufficient pressure
        litest_axis_set_value_unchecked(&mut axes, ABS_MT_TOUCH_MAJOR, 90.0);
        litest_axis_set_value(&mut axes, ABS_MT_TOUCH_MINOR, 90.0);
        dev.touch_down(0, 99.0, 50.0);
        dev.touch_move_to_extended(0, 99.0, 50.0, 20.0, 50.0, Some(&axes), 20);
        dev.touch_up(0);
        litest_dispatch(li);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn touchpad_palm_detect_touch_size_after_dwt() {
    litest_for_each_device(LITEST_APPLE_CLICKPAD, LITEST_ANY, |touchpad| {
        let li = touchpad.context();
        let mut axes = palm_touch_size_axes();

        if !touchpad_has_touch_size(touchpad) || litest_touchpad_is_external(touchpad) {
            litest_not_applicable!();
        }

        let keyboard = dwt_init_paired_keyboard(&li, touchpad);
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_drain_events(&li);

        // apply sufficient pressure
        litest_axis_set_value(&mut axes, ABS_MT_TOUCH_MAJOR, 90.0);
        litest_axis_set_value(&mut axes, ABS_MT_TOUCH_MINOR, 90.0);

        // within dwt timeout, dwt blocks events
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to_extended(0, 50.0, 50.0, 20.0, 50.0, Some(&axes), 20);
        litest_assert_empty_queue(&li);

        litest_timeout_dwt_short(&li);
        litest_dispatch(&li);
        litest_assert_empty_queue(&li);

        // after dwt timeout, pressure blocks events
        touchpad.touch_move_to_extended(0, 20.0, 50.0, 50.0, 50.0, Some(&axes), 20);
        touchpad.touch_up(0);

        litest_assert_empty_queue(&li);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_speed_ignore_finger() {
    litest_for_each_device(
        LITEST_CLICKPAD,
        LITEST_SINGLE_TOUCH | LITEST_SEMI_MT,
        |dev| {
            let li = &dev.libinput;

            if !has_thumb_detect(dev) {
                litest_not_applicable!();
            }

            if litest_has_clickfinger(dev) {
                litest_enable_clickfinger(dev);
            }

            litest_drain_events(li);

            dev.touch_down(0, 20.0, 20.0);
            dev.touch_move_to(0, 20.0, 20.0, 85.0, 80.0, 20);
            dev.touch_down(1, 20.0, 80.0);
            dev.touch_move_two_touches(85.0, 80.0, 20.0, 80.0, -20.0, -20.0, 10);
            litest_dispatch(li);

            dev.touch_up(0);
            dev.touch_up(1);

            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
        },
    );
}

#[test]
fn touchpad_speed_allow_nearby_finger() {
    litest_for_each_device(
        LITEST_CLICKPAD,
        LITEST_SINGLE_TOUCH | LITEST_SEMI_MT,
        |dev| {
            let li = &dev.libinput;

            if !has_thumb_detect(dev) {
                litest_not_applicable!();
            }

            if !litest_has_2fg_scroll(dev) {
                litest_not_applicable!();
            }

            if litest_has_clickfinger(dev) {
                litest_enable_clickfinger(dev);
            }

            litest_enable_2fg_scroll(dev);

            litest_drain_events(li);

            dev.touch_down(0, 20.0, 20.0);
            dev.touch_move_to(0, 20.0, 20.0, 80.0, 80.0, 20);
            litest_drain_events(li);
            dev.touch_down(1, 79.0, 80.0);
            dev.touch_move_two_touches(80.0, 80.0, 79.0, 80.0, -20.0, -20.0, 10);
            litest_dispatch(li);

            dev.touch_up(0);
            dev.touch_up(1);

            litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);
        },
    );
}

#[test]
fn touchpad_speed_ignore_finger_edgescroll() {
    litest_for_each_device(
        LITEST_CLICKPAD,
        LITEST_SINGLE_TOUCH | LITEST_SEMI_MT,
        |dev| {
            let li = &dev.libinput;

            if !has_thumb_detect(dev) {
                litest_not_applicable!();
            }

            litest_enable_edge_scroll(dev);
            if litest_has_clickfinger(dev) {
                litest_enable_clickfinger(dev);
            }

            litest_drain_events(li);

            dev.touch_down(0, 20.0, 20.0);
            dev.touch_move_to(0, 20.0, 20.0, 60.0, 80.0, 20);
            litest_drain_events(li);
            dev.touch_down(1, 59.0, 80.0);
            dev.touch_move_two_touches(60.0, 80.0, 59.0, 80.0, -20.0, -20.0, 10);
            litest_dispatch(li);

            dev.touch_up(0);
            litest_dispatch(li);
            dev.touch_up(1);

            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
        },
    );
}

#[test]
fn touchpad_speed_ignore_hovering_finger() {
    litest_with_device(DeviceType::Bcm5974, |dev| {
        let li = &dev.libinput;
        let axes = [
            AxisReplacement {
                evcode: ABS_MT_TOUCH_MAJOR,
                value: 1.0,
            },
            AxisReplacement {
                evcode: ABS_MT_TOUCH_MINOR,
                value: 1.0,
            },
        ];

        if !has_thumb_detect(dev) {
            litest_not_applicable!();
        }

        litest_drain_events(li);

        // first finger down but below touch size. we use slot 2 because it's easier this way for litest
        dev.touch_down_extended(2, 20.0, 20.0, &axes);
        dev.touch_move_to_extended(2, 20.0, 20.0, 60.0, 80.0, Some(&axes), 20);
        litest_drain_events(li);

        // second, third finger down withn same frame
        dev.push_event_frame();
        dev.touch_down(0, 59.0, 70.0);
        dev.touch_down(1, 65.0, 70.0);
        dev.pop_event_frame();

        dev.touch_move_two_touches(59.0, 70.0, 65.0, 70.0, 0.0, 30.0, 10);
        litest_dispatch(li);

        dev.touch_up(2);
        litest_dispatch(li);
        dev.touch_up(1);
        dev.touch_up(0);

        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);
    });
}

// enum suspend
const SUSPEND_EXT_MOUSE: i32 = 1;
const SUSPEND_SENDEVENTS: i32 = 2;
const SUSPEND_LID: i32 = 3;
const SUSPEND_TABLETMODE: i32 = 4;
const SUSPEND_COUNT: i32 = 5;

fn suspend_params() -> Parameters {
    Parameters::new().named_i32(
        "mode",
        &[
            litest_named_i32!(SUSPEND_EXT_MOUSE, "external_mouse"),
            litest_named_i32!(SUSPEND_SENDEVENTS, "sendevents"),
            litest_named_i32!(SUSPEND_LID, "lid"),
            litest_named_i32!(SUSPEND_TABLETMODE, "tabletmode"),
        ],
    )
}

#[track_caller]
fn assert_touchpad_moves(tp: &LitestDevice) {
    let li = &tp.libinput;

    tp.touch_down(0, 50.0, 50.0);
    tp.touch_move_to(0, 50.0, 50.0, 60.0, 80.0, 20);
    tp.touch_up(0);
    litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
}

#[track_caller]
fn assert_touchpad_does_not_move(tp: &LitestDevice) {
    let li = &tp.libinput;

    tp.touch_down(0, 20.0, 20.0);
    tp.touch_move_to(0, 20.0, 20.0, 60.0, 80.0, 20);
    tp.touch_up(0);
    litest_assert_empty_queue(li);
}

/// `switch (first)` / `switch (other)` of the suspend tests for the first reason (`on` true: on, false: off).
fn suspend_first_reason(
    mode: i32,
    on: bool,
    tp: &LitestDevice,
    lid: &LitestDevice,
    tabletmode: &LitestDevice,
) {
    let state = if on {
        LibinputSwitchState::On
    } else {
        LibinputSwitchState::Off
    };
    match mode {
        SUSPEND_EXT_MOUSE => {
            if on {
                litest_sendevents_ext_mouse(tp);
            } else {
                litest_sendevents_on(tp);
            }
        }
        SUSPEND_TABLETMODE => tabletmode.switch_action(LibinputSwitch::TabletMode, state),
        SUSPEND_LID => lid.switch_action(LibinputSwitch::Lid, state),
        SUSPEND_SENDEVENTS => {
            if on {
                litest_sendevents_off(tp);
            } else {
                litest_sendevents_on(tp);
            }
        }
        _ => litest_abort_msg!("Unexpected suspend option"),
    }
}

/// `switch (other)` of the suspend tests: the second reason goes on (`on` true) or off, with the drains of the switch
/// cases.
fn suspend_second_reason(
    mode: i32,
    on: bool,
    tp: &LitestDevice,
    lid: &LitestDevice,
    tabletmode: &LitestDevice,
) {
    let li = &tp.libinput;
    let state = if on {
        LibinputSwitchState::On
    } else {
        LibinputSwitchState::Off
    };
    match mode {
        SUSPEND_EXT_MOUSE => {
            if on {
                litest_sendevents_ext_mouse(tp);
            } else {
                litest_sendevents_on(tp);
            }
        }
        SUSPEND_LID => {
            lid.switch_action(LibinputSwitch::Lid, state);
            litest_drain_events(li);
        }
        SUSPEND_TABLETMODE => {
            tabletmode.switch_action(LibinputSwitch::TabletMode, state);
            litest_drain_events(li);
        }
        SUSPEND_SENDEVENTS => {
            if on {
                litest_sendevents_off(tp);
            } else {
                litest_sendevents_on(tp);
            }
        }
        _ => litest_abort_msg!("Unexpected suspend option"),
    }
}

#[test]
fn touchpad_suspend_abba() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_ANY,
        &suspend_params(),
        |tp, test_params| {
            let li = tp.context();
            let first = test_params.get_i32("mode");

            if first == SUSPEND_EXT_MOUSE && litest_touchpad_is_external(tp) {
                litest_not_applicable!();
            }

            let lid = litest_add_device(&li, DeviceType::LidSwitch);
            let tabletmode = litest_add_device(&li, DeviceType::ThinkpadExtrabuttons);
            let extmouse = litest_add_device(&li, DeviceType::Mouse);

            litest_grab_device(&lid);
            litest_grab_device(&tabletmode);

            litest_disable_tap(&tp.libinput_device());
            litest_disable_hold_gestures(&tp.libinput_device());

            // ABBA test for touchpad internal suspend:
            //  reason A on
            //  reason B on
            //  reason B off
            //  reason A off
            for other in SUSPEND_EXT_MOUSE..SUSPEND_COUNT {
                if other == first {
                    continue;
                }

                if other == SUSPEND_EXT_MOUSE && litest_touchpad_is_external(tp) {
                    break; // goto out
                }

                // That transition is tested elsewhere and has a different behavior
                if (other == SUSPEND_SENDEVENTS && first == SUSPEND_EXT_MOUSE)
                    || (first == SUSPEND_SENDEVENTS && other == SUSPEND_EXT_MOUSE)
                {
                    continue;
                }

                litest_drain_events(&li);
                assert_touchpad_moves(tp);

                // First reason for suspend: on
                suspend_first_reason(first, true, tp, &lid, &tabletmode);

                litest_drain_events(&li);

                assert_touchpad_does_not_move(tp);

                // Second reason to suspend: on/off while first reason remains
                match other {
                    SUSPEND_EXT_MOUSE => {
                        litest_sendevents_ext_mouse(tp);
                        litest_sendevents_on(tp);
                    }
                    SUSPEND_LID => {
                        lid.switch_action(LibinputSwitch::Lid, LibinputSwitchState::On);
                        litest_drain_events(&li);
                        lid.switch_action(LibinputSwitch::Lid, LibinputSwitchState::Off);
                        litest_drain_events(&li);
                    }
                    SUSPEND_TABLETMODE => {
                        tabletmode
                            .switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::On);
                        litest_drain_events(&li);
                        tabletmode
                            .switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::Off);
                        litest_drain_events(&li);
                    }
                    SUSPEND_SENDEVENTS => {
                        litest_sendevents_off(tp);
                        litest_sendevents_on(tp);
                    }
                    _ => litest_abort_msg!("Unexpected suspend option"),
                }

                assert_touchpad_does_not_move(tp);

                // First reason for suspend: off
                suspend_first_reason(first, false, tp, &lid, &tabletmode);

                litest_drain_events(&li);
                assert_touchpad_moves(tp);
            }

            // out:
            litest_ungrab_device(&lid);
            litest_ungrab_device(&tabletmode);
            litest_device_destroy(lid);
            litest_device_destroy(tabletmode);
            litest_device_destroy(extmouse);
        },
    );
}

#[test]
fn touchpad_suspend_abab() {
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_ANY,
        &suspend_params(),
        |tp, test_params| {
            let li = tp.context();
            let first = test_params.get_i32("mode");

            if first == SUSPEND_EXT_MOUSE && litest_touchpad_is_external(tp) {
                litest_not_applicable!();
            }

            let lid = litest_add_device(&li, DeviceType::LidSwitch);
            let tabletmode = litest_add_device(&li, DeviceType::ThinkpadExtrabuttons);
            let extmouse = litest_add_device(&li, DeviceType::Mouse);
            litest_grab_device(&lid);
            litest_grab_device(&tabletmode);

            litest_disable_tap(&tp.libinput_device());
            litest_disable_hold_gestures(&tp.libinput_device());

            // ABAB test for touchpad internal suspend:
            //  reason A on
            //  reason B on
            //  reason A off
            //  reason B off
            for other in SUSPEND_EXT_MOUSE..SUSPEND_COUNT {
                if other == first {
                    continue;
                }

                if other == SUSPEND_EXT_MOUSE && litest_touchpad_is_external(tp) {
                    break; // goto out
                }

                // That transition is tested elsewhere and has a different behavior
                if (other == SUSPEND_SENDEVENTS && first == SUSPEND_EXT_MOUSE)
                    || (first == SUSPEND_SENDEVENTS && other == SUSPEND_EXT_MOUSE)
                {
                    continue;
                }

                litest_drain_events(&li);
                assert_touchpad_moves(tp);

                // First reason for suspend: on
                suspend_first_reason(first, true, tp, &lid, &tabletmode);

                litest_drain_events(&li);

                assert_touchpad_does_not_move(tp);

                // Second reason to suspend: on
                suspend_second_reason(other, true, tp, &lid, &tabletmode);

                assert_touchpad_does_not_move(tp);

                // First reason for suspend: off
                suspend_first_reason(first, false, tp, &lid, &tabletmode);

                litest_drain_events(&li);
                assert_touchpad_does_not_move(tp);

                // Second reason to suspend: off
                suspend_second_reason(other, false, tp, &lid, &tabletmode);

                litest_drain_events(&li);
                assert_touchpad_moves(tp);
            }

            // out:
            litest_ungrab_device(&lid);
            litest_ungrab_device(&tabletmode);
            litest_device_destroy(lid);
            litest_device_destroy(tabletmode);
            litest_device_destroy(extmouse);
        },
    );
}

#[test]
fn touchpad_end_start_touch() {
    // Happens on the "Wacom Intuos Pro M Finger" but our test device has the same properties
    litest_with_device(DeviceType::WacomIntuos5Finger, |dev| {
        let li = &dev.libinput;

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move(0, 50.1, 50.1);
        litest_dispatch(li);

        dev.push_event_frame();
        dev.touch_up(0);
        dev.touch_down(0, 50.2, 50.2);
        dev.pop_event_frame();

        litest_disable_log_handler(li);
        litest_dispatch(li);
        litest_restore_log_handler(li);

        litest_assert_empty_queue(li);

        litest_timeout_tap(li);

        dev.touch_move_to(0, 50.2, 50.2, 50.0, 70.0, 10);
        dev.touch_up(0);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn touchpad_fuzz() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let evdev = dev.evdev();

        // We expect our udev callout to always set this to 0
        litest_assert_int_eq!(evdev.get_abs_fuzz(ABS_X), 0);
        litest_assert_int_eq!(evdev.get_abs_fuzz(ABS_Y), 0);

        if evdev.has_event_code(EV_ABS, ABS_MT_POSITION_X) {
            litest_assert_int_eq!(evdev.get_abs_fuzz(ABS_MT_POSITION_X), 0);
        }
        if evdev.has_event_code(EV_ABS, ABS_MT_POSITION_Y) {
            litest_assert_int_eq!(evdev.get_abs_fuzz(ABS_MT_POSITION_Y), 0);
        }
    });
}
