// Ported from libinput 1.31.3 (MIT):
//   test/test-touchpad.c, from the start of the file up to and including touchpad_trackpoint_mb_scroll
// See LICENSES/libinput-MIT.txt.
//
// PORT: `litest_add(func, required, excluded)` is `litest_for_each_device(required, excluded, ...)` and
// PORT: `litest_add_for_device(func, which)` is `litest_with_device(which, ...)`; `LITEST_NOT_APPLICABLE` returns
// PORT: from the closure, which skips that device as upstream does.

#[allow(unused_imports)]
use super::support::*;
use hypertk_evdev::*;
use hypertk_libinput::libinput::*;

// libinput-util.h
const VENDOR_ID_CHICONY: i32 = 0x4f2;
const VENDOR_ID_GENERIC: i32 = 0x1209;
const PRODUCT_ID_APPLE_APPLETOUCH: i32 = 0x21a;

fn vendor_of(dev: &LitestDevice) -> i32 {
    dev.evdev().get_id_vendor()
}

// PORT: upstream's has_disable_while_typing() is used only by tests in part_b, which has its own copy.

fn dwt_init_paired_keyboard(li: &Ctx, touchpad: &LitestDevice) -> LitestDevice {
    let mut which = DeviceType::Keyboard;

    if vendor_of(touchpad) == VENDOR_ID_APPLE as i32 {
        which = DeviceType::AppleKeyboard;
    }

    if vendor_of(touchpad) == VENDOR_ID_CHICONY {
        which = DeviceType::AcerHawaiiKeyboard;
    }

    if vendor_of(touchpad) == VENDOR_ID_GENERIC {
        which = DeviceType::GenericUsbcomboKeyboard;
    }

    litest_add_device(li, which)
}

#[test]
fn touchpad_1fg_motion() {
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
            litest_assert_double_ge!(libinput_event_pointer_get_dx(ptrev), 0);
            litest_assert_double_eq!(libinput_event_pointer_get_dy(ptrev), 0);
            drop(ev);
            event = libinput_get_event(li);
        }
    });
}

#[test]
fn touchpad_2fg_no_motion() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        libinput_device_config_tap_set_enabled(
            &dev.libinput_device(),
            LibinputConfigTapState::Disabled,
        );

        litest_drain_events(li);

        dev.touch_down(0, 20.0, 20.0);
        dev.touch_down(1, 70.0, 20.0);
        dev.touch_move_two_touches(20.0, 20.0, 70.0, 20.0, 20.0, 30.0, 20);
        dev.touch_up(1);
        dev.touch_up(0);

        litest_dispatch(li);

        let mut event = libinput_get_event(li);
        while let Some(ev) = event {
            litest_assert_enum_ne!(
                libinput_event_get_type(&ev),
                LibinputEventType::PointerMotion
            );
            drop(ev);
            event = libinput_get_event(li);
        }
    });
}

fn test_2fg_scroll(dev: &LitestDevice, dx: f64, dy: f64, want_sleep: bool) {
    let li = &dev.libinput;

    dev.touch_down(0, 49.0, 50.0);
    dev.touch_down(1, 51.0, 50.0);

    dev.touch_move_two_touches(49.0, 50.0, 51.0, 50.0, dx, dy, 10);

    // Avoid a small scroll being seen as a tap
    if want_sleep {
        litest_timeout_tap(li);
    }

    dev.touch_up(1);
    dev.touch_up(0);

    litest_dispatch(li);
}

#[test]
fn touchpad_2fg_scroll() {
    litest_for_each_device(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH | LITEST_SEMI_MT,
        |dev| {
            let li = &dev.libinput;

            if !litest_has_2fg_scroll(dev) {
                litest_not_applicable!();
            }

            litest_enable_2fg_scroll(dev);
            litest_disable_hold_gestures(&dev.libinput_device());
            litest_drain_events(li);

            test_2fg_scroll(dev, 0.1, 40.0, false);
            litest_assert_scroll(
                li,
                LibinputEventType::PointerScrollFinger,
                LibinputPointerAxis::ScrollVertical,
                9,
            );
            test_2fg_scroll(dev, 0.1, -40.0, false);
            litest_assert_scroll(
                li,
                LibinputEventType::PointerScrollFinger,
                LibinputPointerAxis::ScrollVertical,
                -9,
            );
            test_2fg_scroll(dev, 40.0, 0.1, false);
            litest_assert_scroll(
                li,
                LibinputEventType::PointerScrollFinger,
                LibinputPointerAxis::ScrollHorizontal,
                9,
            );
            test_2fg_scroll(dev, -40.0, 0.1, false);
            litest_assert_scroll(
                li,
                LibinputEventType::PointerScrollFinger,
                LibinputPointerAxis::ScrollHorizontal,
                -9,
            );

            // 2fg scroll smaller than the threshold should not generate events
            test_2fg_scroll(dev, 0.1, 0.1, true);
            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn touchpad_2fg_scroll_initially_diagonal() {
    litest_for_each_device(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH | LITEST_SEMI_MT,
        |dev| {
            let li = &dev.libinput;

            if !litest_has_2fg_scroll(dev) {
                litest_not_applicable!();
            }

            // libinput_device_get_size() == 0
            let (w, h) = litest_assert_notnull!(libinput_device_get_size(&dev.libinput_device()));
            let ratio = w / h;
            litest_enable_2fg_scroll(dev);
            litest_drain_events(li);

            dev.touch_down(0, 45.0, 30.0);
            dev.touch_down(1, 55.0, 30.0);

            // start diagonally
            let ydelta = 15.0 * ratio;
            dev.touch_move_two_touches(45.0, 30.0, 55.0, 30.0, 15.0, ydelta, 10);
            litest_dispatch(li);
            litest_wait_for_event_of_type(li, &[LibinputEventType::PointerAxis]);
            litest_drain_events(li);

            // get rid of any touch history still adding x deltas sideways
            for i in 0..5 {
                dev.touch_move(0, 60.0, 30.0 + ydelta + (f64::from(i) * ratio));
            }
            litest_drain_events(li);

            // scroll vertical only and make sure the horiz axis is never set
            let mut expected_nevents = 0;
            for i in 6..15 {
                dev.touch_move(0, 60.0, 30.0 + ydelta + f64::from(i) * ratio);
                expected_nevents += 1;
            }

            // both high-resolution and low-resolution events are generated
            expected_nevents *= 2;

            litest_dispatch(li);
            let mut event = libinput_get_event(li);

            loop {
                let ev = litest_assert_notnull!(event);
                let ptrev = litest_is_axis_event(
                    &ev,
                    LibinputEventType::PointerScrollFinger,
                    LibinputPointerAxis::ScrollVertical,
                    Some(LibinputPointerAxisSource::Finger),
                );
                litest_assert!(
                    libinput_event_pointer_has_axis(ptrev, LibinputPointerAxis::ScrollHorizontal)
                        == 0
                );
                drop(ev);
                event = libinput_get_event(li);
                expected_nevents -= 1;
                if event.is_none() {
                    break;
                }
            }

            litest_assert_int_eq!(expected_nevents, 0);

            dev.touch_up(1);
            dev.touch_up(0);
            litest_dispatch(li);
        },
    );
}

fn is_single_axis_2fg_scroll(dev: &LitestDevice, axis: LibinputPointerAxis) -> bool {
    let li = &dev.libinput;
    let on_axis = axis;
    let off_axis = if axis == LibinputPointerAxis::ScrollVertical {
        LibinputPointerAxis::ScrollHorizontal
    } else {
        LibinputPointerAxis::ScrollVertical
    };
    let mut val = true;

    let mut event = libinput_get_event(li);
    while let Some(ev) = event {
        let ptrev = litest_is_axis_event(
            &ev,
            LibinputEventType::PointerScrollFinger,
            on_axis,
            Some(LibinputPointerAxisSource::Finger),
        );

        let has_on_axis = libinput_event_pointer_has_axis(ptrev, on_axis) != 0;
        let has_off_axis = libinput_event_pointer_has_axis(ptrev, off_axis) != 0;

        if has_on_axis && has_off_axis {
            val = litest_event_pointer_get_value(ptrev, off_axis) == 0.0;

            // There must be an extra low/high-resolution event with the same axis value (0.0).
            drop(ev);
            let ev = litest_assert_notnull!(libinput_get_event(li));
            let ptrev = litest_is_axis_event(
                &ev,
                LibinputEventType::PointerScrollFinger,
                on_axis,
                Some(LibinputPointerAxisSource::Finger),
            );
            litest_assert!(val == (litest_event_pointer_get_value(ptrev, off_axis) == 0.0));
            break;
        }

        litest_assert!(has_on_axis);
        litest_assert!(!has_off_axis);

        drop(ev);
        event = libinput_get_event(li);
    }

    val
}

#[test]
fn touchpad_2fg_scroll_axis_lock() {
    litest_for_each_device(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH | LITEST_SEMI_MT,
        |dev| {
            let li = &dev.libinput;
            let delta: [[f64; 2]; 4] = [[7.0, 40.0], [7.0, -40.0], [-7.0, 40.0], [-7.0, -40.0]];
            // 10 degrees off from horiz/vert should count as straight

            if !litest_has_2fg_scroll(dev) {
                litest_not_applicable!();
            }

            litest_enable_2fg_scroll(dev);
            litest_drain_events(li);

            let axis = LibinputPointerAxis::ScrollVertical;
            for d in &delta {
                test_2fg_scroll(dev, d[0], d[1], false);
                litest_assert!(is_single_axis_2fg_scroll(dev, axis));
                litest_assert_empty_queue(li);
            }

            let axis = LibinputPointerAxis::ScrollHorizontal;
            for d in &delta {
                test_2fg_scroll(dev, d[1], d[0], false);
                litest_assert!(is_single_axis_2fg_scroll(dev, axis));
                litest_assert_empty_queue(li);
            }
        },
    );
}

#[test]
fn touchpad_2fg_scroll_axis_lock_switch() {
    litest_for_each_device(
        LITEST_TOUCHPAD,
        LITEST_SINGLE_TOUCH | LITEST_SEMI_MT,
        |dev| {
            let li = &dev.libinput;

            if !litest_has_2fg_scroll(dev) {
                litest_not_applicable!();
            }

            litest_enable_2fg_scroll(dev);
            litest_drain_events(li);

            dev.touch_down(0, 20.0, 20.0);
            dev.touch_down(1, 25.0, 20.0);

            // Move roughly straight horizontally for >100ms to set axis lock
            dev.touch_move_two_touches(20.0, 20.0, 25.0, 20.0, 55.0, 10.0, 15);
            litest_dispatch(li);
            litest_wait_for_event_of_type(li, &[LibinputEventType::PointerAxis]);

            let axis = LibinputPointerAxis::ScrollHorizontal;
            litest_assert!(is_single_axis_2fg_scroll(dev, axis));
            litest_drain_events(li);

            msleep(200);
            litest_dispatch(li);

            // Move roughly vertically for >100ms to switch axis lock. This will contain some horizontal movement
            // while the lock changes; don't check for single-axis yet
            dev.touch_move_two_touches(75.0, 30.0, 80.0, 30.0, 2.0, 20.0, 15);
            litest_dispatch(li);
            litest_wait_for_event_of_type(li, &[LibinputEventType::PointerAxis]);
            litest_drain_events(li);

            // Move some more, roughly vertically, and check new axis lock
            dev.touch_move_two_touches(77.0, 50.0, 82.0, 50.0, 1.0, 40.0, 15);
            litest_dispatch(li);
            litest_wait_for_event_of_type(li, &[LibinputEventType::PointerAxis]);

            let axis = LibinputPointerAxis::ScrollVertical;
            litest_assert!(is_single_axis_2fg_scroll(dev, axis));
            litest_drain_events(li);

            // Move in a clear diagonal direction to ensure the lock releases
            dev.touch_move_two_touches(78.0, 90.0, 83.0, 90.0, -60.0, -60.0, 20);
            litest_dispatch(li);
            litest_wait_for_event_of_type(li, &[LibinputEventType::PointerAxis]);

            let axis = LibinputPointerAxis::ScrollVertical;
            litest_assert!(!is_single_axis_2fg_scroll(dev, axis));

            dev.touch_up(1);
            dev.touch_up(0);
            litest_dispatch(li);
            litest_drain_events(li);
        },
    );
}

#[test]
fn touchpad_2fg_scroll_slow_distance() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        if !litest_has_2fg_scroll(dev) {
            litest_not_applicable!();
        }

        let mut last_hi_res_event_found = false;
        let mut last_low_res_event_found = false;

        // We want to move > 5 mm.
        // libinput_device_get_size() == 0
        let (_width, height) =
            litest_assert_notnull!(libinput_device_get_size(&dev.libinput_device()));
        let y_move = 100.0 / height * 7.0;

        litest_enable_2fg_scroll(dev);
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down(0, 49.0, 50.0);
        dev.touch_down(1, 51.0, 50.0);
        dev.touch_move_two_touches(49.0, 50.0, 51.0, 50.0, 0.0, y_move, 100);
        dev.touch_up(1);
        dev.touch_up(0);
        litest_dispatch(li);

        let mut event = libinput_get_event(li);
        litest_assert_notnull!(event.as_ref());

        while let Some(ev) = event {
            let ptrev = litest_is_axis_event(
                &ev,
                LibinputEventType::PointerScrollFinger,
                LibinputPointerAxis::ScrollVertical,
                None,
            );
            let axisval =
                litest_event_pointer_get_value(ptrev, LibinputPointerAxis::ScrollVertical);

            if litest_is_high_res_axis_event(&ev) {
                litest_assert!(!last_hi_res_event_found);
                if axisval == 0.0 {
                    last_hi_res_event_found = true;
                }
            } else {
                litest_assert!(!last_low_res_event_found);
                if axisval == 0.0 {
                    last_low_res_event_found = true;
                }
            }

            litest_assert!(axisval >= 0.0);

            // this is to verify we test the right thing, if the value is greater than scroll.threshold we
            // triggered the wrong condition
            litest_assert!(axisval < 5.0);

            drop(ev);
            event = libinput_get_event(li);
        }

        litest_assert!(last_low_res_event_found);
        litest_assert!(last_hi_res_event_found);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_2fg_scroll_source() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        if !litest_has_2fg_scroll(dev) {
            litest_not_applicable!();
        }

        litest_enable_2fg_scroll(dev);
        litest_drain_events(li);

        test_2fg_scroll(dev, 0.0, 30.0, false);
        litest_wait_for_event_of_type(li, &[LibinputEventType::PointerAxis]);

        while let Some(event) = libinput_get_event(li) {
            litest_is_axis_event(
                &event,
                LibinputEventType::PointerScrollFinger,
                LibinputPointerAxis::ScrollVertical,
                Some(LibinputPointerAxisSource::Finger),
            );
        }
    });
}

#[test]
fn touchpad_2fg_scroll_semi_mt() {
    litest_for_each_device(LITEST_SEMI_MT, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        if !litest_has_2fg_scroll(dev) {
            litest_not_applicable!();
        }

        litest_enable_2fg_scroll(dev);
        litest_drain_events(li);

        dev.touch_down(0, 20.0, 20.0);
        dev.touch_down(1, 30.0, 20.0);
        litest_dispatch(li);
        dev.touch_move_two_touches(20.0, 20.0, 30.0, 20.0, 30.0, 40.0, 10);

        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);
    });
}

#[test]
fn touchpad_2fg_scroll_return_to_motion() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        if !litest_has_2fg_scroll(dev) {
            litest_not_applicable!();
        }

        litest_enable_2fg_scroll(dev);
        litest_drain_events(li);

        // start with motion
        dev.touch_down(0, 70.0, 70.0);
        dev.touch_move_to(0, 70.0, 70.0, 49.0, 50.0, 10);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        // 2fg scroll
        dev.touch_down(1, 51.0, 50.0);
        dev.touch_move_two_touches(49.0, 50.0, 51.0, 50.0, 0.0, 20.0, 5);
        dev.touch_up(1);
        litest_dispatch(li);
        litest_timeout_finger_switch(li);
        litest_dispatch(li);
        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);

        dev.touch_move_to(0, 49.0, 70.0, 49.0, 50.0, 10);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        // back to 2fg scroll, lifting the other finger
        dev.touch_down(1, 51.0, 50.0);
        dev.touch_move_two_touches(49.0, 50.0, 51.0, 50.0, 0.0, 20.0, 5);
        dev.touch_up(0);
        litest_dispatch(li);
        litest_timeout_finger_switch(li);
        litest_dispatch(li);
        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);

        // move with second finger
        dev.touch_move_to(1, 51.0, 70.0, 51.0, 50.0, 10);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        dev.touch_up(1);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_2fg_scroll_from_btnareas() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        if !litest_has_2fg_scroll(dev) || !litest_has_btnareas(dev) {
            litest_not_applicable!();
        }

        litest_enable_2fg_scroll(dev);
        litest_enable_buttonareas(dev);
        litest_drain_events(li);

        dev.touch_down(0, 30.0, 95.0);
        dev.touch_down(1, 50.0, 95.0);
        litest_dispatch(li);

        // First finger moves out of the area first but it's a scroll motion, should not trigger POINTER_MOTION
        for i in 0..5 {
            dev.touch_move(0, 30.0, 95.0 - f64::from(i));
        }
        litest_dispatch(li);

        for i in 0..20 {
            dev.touch_move(0, 30.0, 90.0 - f64::from(i));
            dev.touch_move(1, 50.0, 95.0 - f64::from(i));
        }
        litest_dispatch(li);

        dev.touch_up(0);
        dev.touch_up(1);

        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);
    });
}

#[test]
fn touchpad_scroll_natural_defaults() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let enabled = i32::from(vendor_of(dev) == VENDOR_ID_APPLE as i32);

        litest_assert_int_ge!(
            libinput_device_config_scroll_has_natural_scroll(&dev.libinput_device()),
            1
        );
        litest_assert_int_eq!(
            libinput_device_config_scroll_get_natural_scroll_enabled(&dev.libinput_device()),
            enabled
        );
        litest_assert_int_eq!(
            libinput_device_config_scroll_get_default_natural_scroll_enabled(
                &dev.libinput_device()
            ),
            enabled
        );
    });
}

#[test]
fn touchpad_scroll_natural_enable_config() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let status =
            libinput_device_config_scroll_set_natural_scroll_enabled(&dev.libinput_device(), 1);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        litest_assert_int_eq!(
            libinput_device_config_scroll_get_natural_scroll_enabled(&dev.libinput_device()),
            1
        );

        let status =
            libinput_device_config_scroll_set_natural_scroll_enabled(&dev.libinput_device(), 0);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        litest_assert_int_eq!(
            libinput_device_config_scroll_get_natural_scroll_enabled(&dev.libinput_device()),
            0
        );
    });
}

#[test]
fn touchpad_scroll_natural_2fg() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        if !litest_has_2fg_scroll(dev) {
            litest_not_applicable!();
        }

        litest_enable_2fg_scroll(dev);
        litest_drain_events(li);

        libinput_device_config_scroll_set_natural_scroll_enabled(&dev.libinput_device(), 1);

        test_2fg_scroll(dev, 0.1, 40.0, false);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollFinger,
            LibinputPointerAxis::ScrollVertical,
            -9,
        );
        test_2fg_scroll(dev, 0.1, -40.0, false);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollFinger,
            LibinputPointerAxis::ScrollVertical,
            9,
        );
        test_2fg_scroll(dev, 40.0, 0.1, false);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollFinger,
            LibinputPointerAxis::ScrollHorizontal,
            -9,
        );
        test_2fg_scroll(dev, -40.0, 0.1, false);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollFinger,
            LibinputPointerAxis::ScrollHorizontal,
            9,
        );
    });
}

#[test]
fn touchpad_scroll_natural_edge() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        litest_enable_edge_scroll(dev);
        litest_drain_events(li);

        libinput_device_config_scroll_set_natural_scroll_enabled(&dev.libinput_device(), 1);

        dev.touch_down(0, 99.0, 20.0);
        dev.touch_move_to(0, 99.0, 20.0, 99.0, 80.0, 10);
        dev.touch_up(0);

        litest_dispatch(li);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollFinger,
            LibinputPointerAxis::ScrollVertical,
            -4,
        );
        litest_assert_empty_queue(li);

        dev.touch_down(0, 99.0, 80.0);
        dev.touch_move_to(0, 99.0, 80.0, 99.0, 20.0, 10);
        dev.touch_up(0);

        litest_dispatch(li);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollFinger,
            LibinputPointerAxis::ScrollVertical,
            4,
        );
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_edge_scroll_vert() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        dev.touch_down(0, 99.0, 20.0);
        dev.touch_move_to(0, 99.0, 20.0, 99.0, 80.0, 10);
        dev.touch_up(0);

        litest_drain_events(li);
        litest_enable_edge_scroll(dev);

        dev.touch_down(0, 99.0, 20.0);
        dev.touch_move_to(0, 99.0, 20.0, 99.0, 80.0, 10);
        dev.touch_up(0);

        litest_dispatch(li);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollFinger,
            LibinputPointerAxis::ScrollVertical,
            4,
        );
        litest_assert_empty_queue(li);

        dev.touch_down(0, 99.0, 80.0);
        dev.touch_move_to(0, 99.0, 80.0, 99.0, 20.0, 10);
        dev.touch_up(0);

        litest_dispatch(li);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollFinger,
            LibinputPointerAxis::ScrollVertical,
            -4,
        );
        litest_assert_empty_queue(li);
    });
}

fn touchpad_has_horiz_edge_scroll_size(dev: &LitestDevice) -> bool {
    match libinput_device_get_size(&dev.libinput_device()) {
        Some((_width, height)) => height >= 40.0,
        None => false,
    }
}

#[test]
fn touchpad_edge_scroll_horiz() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_CLICKPAD, |dev| {
        let li = &dev.libinput;

        dev.touch_down(0, 99.0, 20.0);
        dev.touch_move_to(0, 99.0, 20.0, 99.0, 80.0, 10);
        dev.touch_up(0);

        if !touchpad_has_horiz_edge_scroll_size(dev) {
            litest_not_applicable!();
        }

        litest_drain_events(li);
        litest_enable_edge_scroll(dev);

        dev.touch_down(0, 20.0, 99.0);
        dev.touch_move_to(0, 20.0, 99.0, 70.0, 99.0, 10);
        dev.touch_up(0);

        litest_dispatch(li);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollFinger,
            LibinputPointerAxis::ScrollHorizontal,
            4,
        );
        litest_assert_empty_queue(li);

        dev.touch_down(0, 70.0, 99.0);
        dev.touch_move_to(0, 70.0, 99.0, 20.0, 99.0, 10);
        dev.touch_up(0);

        litest_dispatch(li);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollFinger,
            LibinputPointerAxis::ScrollHorizontal,
            -4,
        );
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_edge_scroll_horiz_clickpad() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);
        litest_enable_edge_scroll(dev);

        dev.touch_down(0, 20.0, 99.0);
        dev.touch_move_to(0, 20.0, 99.0, 70.0, 99.0, 15);
        dev.touch_up(0);

        litest_dispatch(li);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollFinger,
            LibinputPointerAxis::ScrollHorizontal,
            4,
        );
        litest_assert_empty_queue(li);

        dev.touch_down(0, 70.0, 99.0);
        dev.touch_move_to(0, 70.0, 99.0, 20.0, 99.0, 15);
        dev.touch_up(0);

        litest_dispatch(li);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollFinger,
            LibinputPointerAxis::ScrollHorizontal,
            -4,
        );
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_edge_scroll_no_horiz() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_CLICKPAD, |dev| {
        let li = &dev.libinput;

        if touchpad_has_horiz_edge_scroll_size(dev) {
            litest_not_applicable!();
        }

        litest_drain_events(li);
        litest_enable_edge_scroll(dev);

        dev.touch_down(0, 20.0, 99.0);
        dev.touch_move_to(0, 20.0, 99.0, 70.0, 99.0, 10);
        dev.touch_up(0);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        dev.touch_down(0, 70.0, 99.0);
        dev.touch_move_to(0, 70.0, 99.0, 20.0, 99.0, 10);
        dev.touch_up(0);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn touchpad_scroll_defaults() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();
        let mut should_have_2fg = false;

        {
            let evdev = dev.evdev();
            if evdev.get_num_slots() > 1
                || (evdev.get_id_vendor() == VENDOR_ID_APPLE as i32
                    && evdev.get_id_product() == PRODUCT_ID_APPLE_APPLETOUCH)
            {
                should_have_2fg = true;
            }
        }

        let method = libinput_device_config_scroll_get_methods(device);
        litest_assert!(method & LibinputConfigScrollMethod::Edge as u32 != 0);
        if should_have_2fg {
            litest_assert!(method & LibinputConfigScrollMethod::TwoFg as u32 != 0);
        } else {
            litest_assert!((method & LibinputConfigScrollMethod::TwoFg as u32) == 0);
        }

        let expected = if should_have_2fg {
            LibinputConfigScrollMethod::TwoFg
        } else {
            LibinputConfigScrollMethod::Edge
        };

        let method = libinput_device_config_scroll_get_method(device);
        litest_assert_int_eq!(method as u32, expected as u32);
        let method = libinput_device_config_scroll_get_default_method(device);
        litest_assert_int_eq!(method as u32, expected as u32);

        let status =
            libinput_device_config_scroll_set_method(device, LibinputConfigScrollMethod::Edge);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        let status =
            libinput_device_config_scroll_set_method(device, LibinputConfigScrollMethod::TwoFg);

        if should_have_2fg {
            litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        } else {
            litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);
        }
    });
}

#[test]
fn touchpad_edge_scroll_timeout() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut nevents = 0;

        // libinput_device_get_size() == 0
        let (_width, height) =
            litest_assert_notnull!(libinput_device_get_size(&dev.libinput_device()));
        let mm = 100.0 / height; // one mm in percent of the device

        // timeout-based scrolling is disabled when software buttons are active, so switch to clickfinger. Not
        // all test devices support that, hence the extra check.
        if libinput_device_config_click_get_methods(&dev.libinput_device())
            & LibinputConfigClickMethod::Clickfinger as u32
            != 0
        {
            litest_enable_clickfinger(dev);
        }

        litest_drain_events(li);
        litest_enable_edge_scroll(dev);

        // move 0.5mm, enough to load up the motion history, but less than the scroll threshold of 2mm
        dev.touch_down(0, 99.0, 20.0);
        litest_dispatch(li);
        litest_timeout_hysteresis(li);
        litest_dispatch(li);

        dev.touch_move_to(0, 99.0, 20.0, 99.0, 20.0 + mm / 2.0, 8);
        litest_dispatch(li);
        litest_assert_empty_queue(li);

        litest_timeout_edgescroll(li);
        litest_dispatch(li);

        litest_assert_empty_queue(li);

        // now move slowly up to the 2mm scroll threshold. we expect events
        dev.touch_move_to(0, 99.0, 20.0 + mm / 2.0, 99.0, 20.0 + mm * 2.0, 20);
        dev.touch_up(0);
        litest_dispatch(li);

        litest_wait_for_event_of_type(li, &[LibinputEventType::PointerAxis]);

        while let Some(event) = libinput_get_event(li) {
            let ptrev = litest_is_axis_event(
                &event,
                LibinputEventType::PointerScrollFinger,
                LibinputPointerAxis::ScrollVertical,
                None,
            );
            let value = litest_event_pointer_get_value(ptrev, LibinputPointerAxis::ScrollVertical);
            litest_assert_double_lt!(value, 5.0);
            nevents += 1;
        }

        // we sent 20 events but allow for some to be swallowed by rounding errors, the hysteresis, etc.
        litest_assert_int_ge!(nevents, 10);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_edge_scroll_no_motion() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);
        litest_enable_edge_scroll(dev);

        dev.touch_down(0, 99.0, 10.0);
        dev.touch_move_to(0, 99.0, 10.0, 99.0, 70.0, 12);
        // moving outside -> no motion event
        dev.touch_move_to(0, 99.0, 70.0, 20.0, 70.0, 12);
        // moving down outside edge once scrolling had started -> scroll
        dev.touch_move_to(0, 20.0, 70.0, 40.0, 99.0, 12);
        dev.touch_up(0);
        litest_dispatch(li);

        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollFinger,
            LibinputPointerAxis::ScrollVertical,
            4,
        );
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_edge_scroll_no_edge_after_motion() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);
        litest_enable_edge_scroll(dev);

        // moving into the edge zone must not trigger scroll events
        dev.touch_down(0, 20.0, 20.0);
        dev.touch_move_to(0, 20.0, 20.0, 99.0, 20.0, 22);
        dev.touch_move_to(0, 99.0, 20.0, 99.0, 80.0, 22);
        dev.touch_up(0);
        litest_dispatch(li);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_edge_scroll_source() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);
        litest_enable_edge_scroll(dev);

        dev.touch_down(0, 99.0, 20.0);
        dev.touch_move_to(0, 99.0, 20.0, 99.0, 80.0, 10);
        dev.touch_up(0);

        litest_wait_for_event_of_type(li, &[LibinputEventType::PointerAxis]);

        while let Some(event) = libinput_get_event(li) {
            let ptrev = litest_is_axis_event(
                &event,
                LibinputEventType::PointerScrollFinger,
                LibinputPointerAxis::ScrollVertical,
                Some(LibinputPointerAxisSource::Finger),
            );
            litest_assert_enum_eq!(
                litest_event_pointer_get_axis_source(ptrev),
                LibinputPointerAxisSource::Finger
            );
        }
    });
}

#[test]
fn touchpad_edge_scroll_no_2fg() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);
        litest_enable_edge_scroll(dev);

        dev.touch_down(0, 49.0, 50.0);
        dev.touch_down(1, 51.0, 50.0);
        dev.touch_move_two_touches(49.0, 50.0, 51.0, 50.0, 20.0, 30.0, 10);
        litest_dispatch(li);
        dev.touch_up(0);
        dev.touch_up(1);
        litest_dispatch(li);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_edge_scroll_into_buttonareas() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_enable_buttonareas(dev);
        litest_enable_edge_scroll(dev);
        litest_drain_events(li);

        dev.touch_down(0, 99.0, 40.0);
        dev.touch_move_to(0, 99.0, 40.0, 99.0, 95.0, 10);
        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);
        // in the button zone now, make sure we still get events
        dev.touch_move_to(0, 99.0, 95.0, 99.0, 100.0, 10);
        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);

        // and out of the zone again
        dev.touch_move_to(0, 99.0, 100.0, 99.0, 70.0, 10);
        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);

        // still out of the zone
        dev.touch_move_to(0, 99.0, 70.0, 99.0, 50.0, 10);
        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);
    });
}

#[test]
fn touchpad_edge_scroll_within_buttonareas() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !touchpad_has_horiz_edge_scroll_size(dev) {
            litest_not_applicable!();
        }

        litest_enable_buttonareas(dev);
        litest_enable_edge_scroll(dev);
        litest_drain_events(li);

        dev.touch_down(0, 20.0, 99.0);

        // within left button
        dev.touch_move_to(0, 20.0, 99.0, 40.0, 99.0, 10);
        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);

        // over to right button
        dev.touch_move_to(0, 40.0, 99.0, 60.0, 99.0, 10);
        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);

        // within right button
        dev.touch_move_to(0, 60.0, 99.0, 80.0, 99.0, 10);
        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);
    });
}

#[test]
fn touchpad_edge_scroll_buttonareas_click_stops_scroll() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !touchpad_has_horiz_edge_scroll_size(dev) {
            litest_not_applicable!();
        }

        litest_enable_buttonareas(dev);
        litest_enable_edge_scroll(dev);
        litest_drain_events(li);

        dev.touch_down(0, 20.0, 95.0);
        dev.touch_move_to(0, 20.0, 95.0, 70.0, 95.0, 15);
        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);

        dev.button_click(BTN_LEFT, true);
        litest_dispatch(li);

        litest_assert_axis_end_sequence(
            li,
            LibinputEventType::PointerScrollFinger,
            LibinputPointerAxis::ScrollHorizontal,
            LibinputPointerAxisSource::Finger,
        );

        let event = litest_assert_notnull!(libinput_get_event(li));
        litest_is_button_event(&event, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);

        drop(event);

        // move within button areas but we cancelled the scroll so now we get pointer motion events when moving.
        //
        // This is not ideal behavior, but the use-case of horizontal edge scrolling, click, then scrolling
        // without lifting the finger is so small we'll let it pass.
        dev.touch_move_to(0, 70.0, 95.0, 90.0, 95.0, 15);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        dev.button_click(BTN_LEFT, false);

        litest_assert_only_typed_events(li, LibinputEventType::PointerButton);

        dev.touch_up(0);
    });
}

#[test]
fn touchpad_edge_scroll_clickfinger_click_stops_scroll() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !touchpad_has_horiz_edge_scroll_size(dev) {
            litest_not_applicable!();
        }

        litest_enable_clickfinger(dev);
        litest_enable_edge_scroll(dev);
        litest_drain_events(li);

        dev.touch_down(0, 20.0, 95.0);
        dev.touch_move_to(0, 20.0, 95.0, 70.0, 95.0, 15);
        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);

        dev.button_click(BTN_LEFT, true);
        litest_dispatch(li);

        litest_assert_axis_end_sequence(
            li,
            LibinputEventType::PointerScrollFinger,
            LibinputPointerAxis::ScrollHorizontal,
            LibinputPointerAxisSource::Finger,
        );

        let event = litest_assert_notnull!(libinput_get_event(li));
        litest_is_button_event(&event, u32::from(BTN_LEFT), LibinputButtonState::Pressed);

        drop(event);

        // clickfinger releases pointer -> expect movement
        dev.touch_move_to(0, 70.0, 95.0, 90.0, 95.0, 15);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
        litest_assert_empty_queue(li);

        dev.button_click(BTN_LEFT, false);

        litest_assert_only_typed_events(li, LibinputEventType::PointerButton);

        dev.touch_up(0);
    });
}

#[test]
fn touchpad_edge_scroll_into_area() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_enable_edge_scroll(dev);
        litest_drain_events(li);

        // move into area, move vertically, move back to edge

        dev.touch_down(0, 99.0, 20.0);
        dev.touch_move_to(0, 99.0, 20.0, 99.0, 50.0, 15);
        dev.touch_move_to(0, 99.0, 50.0, 20.0, 50.0, 15);
        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);

        dev.touch_move_to(0, 20.0, 50.0, 20.0, 20.0, 15);
        dev.touch_move_to(0, 20.0, 20.0, 99.0, 20.0, 15);
        litest_assert_empty_queue(li);

        dev.touch_move_to(0, 99.0, 20.0, 99.0, 50.0, 15);
        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);
    });
}

fn touchpad_has_top_palm_detect_size(dev: &LitestDevice) -> bool {
    if !litest_has_palm_detect_size(dev) {
        return false;
    }

    match libinput_device_get_size(&dev.libinput_device()) {
        Some((_width, height)) => height > 55.0,
        None => false,
    }
}

#[test]
fn touchpad_palm_detect_at_edge() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !litest_has_palm_detect_size(dev) || !litest_has_2fg_scroll(dev) {
            litest_not_applicable!();
        }

        litest_enable_2fg_scroll(dev);

        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down(0, 99.0, 50.0);
        dev.touch_move_to(0, 99.0, 50.0, 99.0, 70.0, 5);
        dev.touch_up(0);

        litest_assert_empty_queue(li);

        dev.touch_down(0, 5.0, 50.0);
        dev.touch_move_to(0, 5.0, 50.0, 5.0, 70.0, 5);
        dev.touch_up(0);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_palm_detect_at_top() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_TOPBUTTONPAD, |dev| {
        let li = &dev.libinput;

        if !touchpad_has_top_palm_detect_size(dev) {
            litest_not_applicable!();
        }

        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down(0, 20.0, 1.0);
        dev.touch_move_to(0, 20.0, 1.0, 70.0, 1.0, 15);
        dev.touch_up(0);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_no_palm_detect_at_edge_for_edge_scrolling() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_CLICKPAD, |dev| {
        let li = &dev.libinput;

        if !litest_has_palm_detect_size(dev) {
            litest_not_applicable!();
        }

        litest_enable_edge_scroll(dev);

        litest_drain_events(li);

        dev.touch_down(0, 99.0, 50.0);
        dev.touch_move_to(0, 99.0, 50.0, 99.0, 70.0, 5);
        dev.touch_up(0);

        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);
    });
}

#[test]
fn touchpad_palm_detect_at_bottom_corners() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_CLICKPAD, |dev| {
        let li = &dev.libinput;

        if !litest_has_palm_detect_size(dev) || !litest_has_2fg_scroll(dev) {
            litest_not_applicable!();
        }

        litest_enable_2fg_scroll(dev);

        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        // Run for non-clickpads only: make sure the bottom corners trigger palm detection too
        litest_drain_events(li);

        dev.touch_down(0, 99.0, 95.0);
        dev.touch_move_to(0, 99.0, 95.0, 99.0, 99.0, 10);
        dev.touch_up(0);

        litest_assert_empty_queue(li);

        dev.touch_down(0, 5.0, 95.0);
        dev.touch_move_to(0, 5.0, 95.0, 5.0, 99.0, 5);
        dev.touch_up(0);
    });
}

#[test]
fn touchpad_palm_detect_at_top_corners() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_TOPBUTTONPAD, |dev| {
        let li = &dev.libinput;

        if !litest_has_palm_detect_size(dev) || !litest_has_2fg_scroll(dev) {
            litest_not_applicable!();
        }

        litest_enable_2fg_scroll(dev);

        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        // Run for non-clickpads only: make sure the bottom corners trigger palm detection too
        litest_drain_events(li);

        dev.touch_down(0, 99.0, 5.0);
        dev.touch_move_to(0, 99.0, 5.0, 99.0, 9.0, 10);
        dev.touch_up(0);

        litest_assert_empty_queue(li);

        dev.touch_down(0, 5.0, 5.0);
        dev.touch_move_to(0, 5.0, 5.0, 5.0, 9.0, 5);
        dev.touch_up(0);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_palm_detect_palm_stays_palm() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !litest_has_palm_detect_size(dev) || !litest_has_2fg_scroll(dev) {
            litest_not_applicable!();
        }

        litest_enable_2fg_scroll(dev);

        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down(0, 99.0, 20.0);
        dev.touch_move_to(0, 99.0, 20.0, 75.0, 99.0, 20);
        dev.touch_up(0);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_palm_detect_top_palm_stays_palm() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_TOPBUTTONPAD, |dev| {
        let li = &dev.libinput;

        if !touchpad_has_top_palm_detect_size(dev) {
            litest_not_applicable!();
        }

        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down(0, 20.0, 1.0);
        dev.touch_move_to(0, 20.0, 1.0, 50.0, 30.0, 20);
        dev.touch_up(0);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_palm_detect_palm_becomes_pointer() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !litest_has_palm_detect_size(dev) || !litest_has_2fg_scroll(dev) {
            litest_not_applicable!();
        }

        litest_enable_2fg_scroll(dev);

        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down(0, 99.0, 50.0);
        dev.touch_move_to(0, 99.0, 50.0, 0.0, 70.0, 25);
        dev.touch_up(0);

        litest_dispatch(li);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_palm_detect_top_palm_becomes_pointer() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_TOPBUTTONPAD, |dev| {
        let li = &dev.libinput;

        if !touchpad_has_top_palm_detect_size(dev) {
            litest_not_applicable!();
        }

        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down(0, 50.0, 1.0);
        dev.touch_move_to(0, 50.0, 1.0, 50.0, 60.0, 20);
        dev.touch_up(0);

        litest_dispatch(li);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_palm_detect_no_palm_moving_into_edges() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !litest_has_palm_detect_size(dev) {
            litest_not_applicable!();
        }

        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        // moving non-palm into the edge does not label it as palm
        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 99.0, 50.0, 15);

        litest_drain_events(li);

        dev.touch_move_to(0, 99.0, 50.0, 99.0, 90.0, 15);
        litest_dispatch(li);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        dev.touch_up(0);
        litest_dispatch(li);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_palm_detect_no_palm_moving_into_top() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_TOPBUTTONPAD, |dev| {
        let li = &dev.libinput;

        if !touchpad_has_top_palm_detect_size(dev) {
            litest_not_applicable!();
        }

        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        // moving non-palm into the edge does not label it as palm
        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 0.0, 2.0, 15);

        litest_drain_events(li);

        dev.touch_move_to(0, 0.0, 2.0, 50.0, 50.0, 15);
        litest_dispatch(li);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        dev.touch_up(0);
        litest_dispatch(li);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_palm_detect_no_tap_top_edge() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_TOPBUTTONPAD, |dev| {
        let li = &dev.libinput;

        if !touchpad_has_top_palm_detect_size(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down(0, 50.0, 1.0);
        dev.touch_up(0);
        litest_timeout_tap(li);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_palm_detect_tap_hardbuttons() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_CLICKPAD, |dev| {
        let li = &dev.libinput;

        if !litest_has_palm_detect_size(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        for (x, y) in [(95.0, 5.0), (5.0, 5.0), (5.0, 99.0), (95.0, 99.0)] {
            dev.touch_down(0, x, y);
            dev.touch_up(0);
            litest_timeout_tap(li);
            litest_assert_empty_queue(li);
        }
    });
}

#[test]
fn touchpad_palm_detect_tap_softbuttons() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !litest_has_palm_detect_size(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_enable_buttonareas(dev);
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        // Two touches in the software button area, but inside the palm detection edge zone -> expect palm
        // detection
        dev.touch_down(0, 99.0, 99.0);
        dev.touch_up(0);
        litest_timeout_tap(li);
        litest_assert_empty_queue(li);

        dev.touch_down(0, 1.0, 99.0);
        dev.touch_up(0);
        litest_timeout_tap(li);
        litest_assert_empty_queue(li);

        // Two touches in the software button area, but not in the palm detection edge zone -> expect taps
        dev.touch_down(0, 10.0, 99.0);
        dev.touch_up(0);
        litest_timeout_tap(li);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
        litest_assert_empty_queue(li);

        dev.touch_down(0, 90.0, 99.0);
        dev.touch_up(0);
        litest_timeout_tap(li);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_palm_detect_tap_clickfinger() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !litest_has_palm_detect_size(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_enable_clickfinger(dev);
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        // Taps in each of the 4 corners of the touchpad, all inside the palm detection edge zone
        for (x, y) in [(95.0, 5.0), (5.0, 5.0), (5.0, 99.0), (95.0, 99.0)] {
            dev.touch_down(0, x, y);
            dev.touch_up(0);
            litest_timeout_tap(li);
            litest_assert_empty_queue(li);
        }
    });
}

#[test]
fn touchpad_no_palm_detect_2fg_scroll() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        if !litest_has_palm_detect_size(dev) || !litest_has_2fg_scroll(dev) {
            litest_not_applicable!();
        }

        litest_enable_2fg_scroll(dev);

        litest_drain_events(li);

        // first finger is palm, second finger isn't so we trigger 2fg scrolling
        dev.touch_down(0, 99.0, 50.0);
        dev.touch_move_to(0, 99.0, 50.0, 99.0, 40.0, 45);
        dev.touch_move_to(0, 99.0, 40.0, 99.0, 50.0, 45);
        litest_assert_empty_queue(li);
        dev.touch_down(1, 50.0, 50.0);
        litest_assert_empty_queue(li);

        dev.touch_move_two_touches(99.0, 50.0, 50.0, 50.0, 0.0, -20.0, 10);
        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollFinger);
    });
}

#[test]
fn touchpad_palm_detect_both_edges() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        if !litest_has_palm_detect_size(dev) || !litest_has_2fg_scroll(dev) {
            litest_not_applicable!();
        }

        litest_enable_2fg_scroll(dev);

        litest_drain_events(li);

        // two fingers moving up/down in the left/right palm zone must not generate events
        dev.touch_down(0, 99.0, 50.0);
        dev.touch_move_to(0, 99.0, 50.0, 99.0, 40.0, 10);
        dev.touch_move_to(0, 99.0, 40.0, 99.0, 50.0, 10);
        litest_assert_empty_queue(li);
        // This set generates events
        dev.touch_down(1, 1.0, 50.0);
        dev.touch_move_to(1, 1.0, 50.0, 1.0, 40.0, 10);
        dev.touch_move_to(1, 1.0, 40.0, 1.0, 50.0, 10);
        litest_assert_empty_queue(li);

        dev.touch_move_two_touches(99.0, 50.0, 1.0, 50.0, 0.0, -20.0, 10);
        litest_assert_empty_queue(li);
    });
}

fn touchpad_has_tool_palm(dev: &LitestDevice) -> bool {
    dev.evdev().has_event_code(EV_ABS, ABS_MT_TOOL_TYPE)
}

#[test]
fn touchpad_palm_detect_tool_palm() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        if !touchpad_has_tool_palm(dev) {
            litest_not_applicable!();
        }

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 70.0, 70.0, 10);
        litest_drain_events(li);

        dev.event(EV_ABS, ABS_MT_TOOL_TYPE, MT_TOOL_PALM);
        dev.event(EV_SYN, SYN_REPORT, 0);
        dev.touch_move_to(0, 70.0, 70.0, 50.0, 40.0, 10);
        dev.touch_up(0);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_palm_detect_tool_palm_on_off() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        if !touchpad_has_tool_palm(dev) {
            litest_not_applicable!();
        }

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 70.0, 70.0, 10);
        litest_drain_events(li);

        dev.event(EV_ABS, ABS_MT_TOOL_TYPE, MT_TOOL_PALM);
        dev.event(EV_SYN, SYN_REPORT, 0);
        dev.touch_move_to(0, 70.0, 70.0, 50.0, 40.0, 10);

        litest_assert_empty_queue(li);

        dev.event(EV_ABS, ABS_MT_TOOL_TYPE, MT_TOOL_FINGER);
        dev.event(EV_SYN, SYN_REPORT, 0);
        dev.touch_move_to(0, 50.0, 40.0, 70.0, 70.0, 10);
        dev.touch_up(0);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn touchpad_palm_detect_tool_palm_tap_after() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        if !touchpad_has_tool_palm(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.push_event_frame();
        dev.event(EV_ABS, ABS_MT_TOOL_TYPE, MT_TOOL_PALM);
        dev.touch_down(0, 50.0, 50.0);
        dev.pop_event_frame();
        litest_dispatch(li);

        dev.touch_move_to(0, 50.0, 50.0, 50.0, 80.0, 10);
        litest_dispatch(li);

        litest_assert_empty_queue(li);

        dev.push_event_frame();
        dev.event(EV_ABS, ABS_MT_TOOL_TYPE, MT_TOOL_FINGER);
        dev.touch_up(0);
        dev.pop_event_frame();
        litest_timeout_tap(li);
        litest_assert_empty_queue(li);

        dev.touch_down(0, 50.0, 50.0);
        litest_dispatch(li);
        dev.touch_up(0);
        litest_timeout_tap(li);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_palm_detect_tool_palm_tap() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        if !touchpad_has_tool_palm(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.push_event_frame();
        dev.event(EV_ABS, ABS_MT_TOOL_TYPE, MT_TOOL_PALM);
        dev.touch_down(0, 50.0, 50.0);
        dev.pop_event_frame();
        litest_dispatch(li);
        litest_assert_empty_queue(li);

        dev.touch_up(0);
        litest_timeout_tap(li);

        litest_assert_empty_queue(li);
    });
}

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

const PALM_PRESSURE_AXES: [AxisReplacement; 1] = [AxisReplacement {
    evcode: ABS_MT_PRESSURE,
    value: 75.0,
}];

#[test]
fn touchpad_palm_detect_pressure() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;
        let axes = PALM_PRESSURE_AXES;

        if !touchpad_has_palm_pressure(dev) {
            litest_not_applicable!();
        }

        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down_extended(0, 50.0, 99.0, &axes);
        dev.touch_move_to(0, 50.0, 50.0, 80.0, 99.0, 10);
        dev.touch_up(0);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_palm_detect_pressure_late_tap() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let axes = PALM_PRESSURE_AXES;

        if !touchpad_has_palm_pressure(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_enable_clickfinger(dev);
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        // event after touch down is palm
        dev.touch_down(0, 50.0, 80.0);
        dev.touch_move_extended(0, 51.0, 99.0, &axes);
        dev.touch_up(0);
        litest_timeout_tap(li);
        litest_assert_empty_queue(li);

        // make sure normal tap still works
        dev.touch_down(0, 50.0, 99.0);
        dev.touch_up(0);
        litest_timeout_tap(li);
        litest_assert_only_typed_events(li, LibinputEventType::PointerButton);
    });
}

#[test]
fn touchpad_palm_detect_pressure_tap_hold() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let axes = PALM_PRESSURE_AXES;

        if !touchpad_has_palm_pressure(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_enable_clickfinger(dev);
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        // event in state HOLD is thumb
        dev.touch_down(0, 50.0, 99.0);
        litest_timeout_tap(li);
        dev.touch_move_extended(0, 51.0, 99.0, &axes);
        dev.touch_up(0);
        litest_assert_empty_queue(li);

        // make sure normal tap still works
        dev.touch_down(0, 50.0, 99.0);
        dev.touch_up(0);
        litest_timeout_tap(li);
        litest_assert_only_typed_events(li, LibinputEventType::PointerButton);
    });
}

#[test]
fn touchpad_palm_detect_pressure_tap_hold_2ndfg() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;
        let axes = PALM_PRESSURE_AXES;

        if !touchpad_has_palm_pressure(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_enable_clickfinger(dev);
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        // event in state HOLD is thumb
        dev.touch_down(0, 50.0, 99.0);
        litest_timeout_tap(li);
        dev.touch_move_extended(0, 51.0, 99.0, &axes);

        litest_assert_empty_queue(li);

        // one finger is a thumb, now get second finger down
        dev.touch_down(1, 60.0, 50.0);
        litest_assert_empty_queue(li);
        // release thumb
        dev.touch_up(0);
        litest_assert_empty_queue(li);

        // timeout -> into HOLD, no event on release
        litest_timeout_tap(li);
        dev.touch_up(1);
        litest_assert_empty_queue(li);

        // make sure normal tap still works
        dev.touch_down(0, 50.0, 99.0);
        dev.touch_up(0);
        litest_timeout_tap(li);
        litest_assert_only_typed_events(li, LibinputEventType::PointerButton);
    });
}

#[test]
fn touchpad_palm_detect_move_and_tap() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let axes = PALM_PRESSURE_AXES;

        if !touchpad_has_palm_pressure(dev) {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        // trigger thumb detection by pressure after a slight movement
        dev.touch_down(0, 50.0, 99.0);
        dev.touch_move(0, 51.0, 99.0);
        dev.touch_move_extended(0, 55.0, 99.0, &axes);
        litest_dispatch(li);

        litest_assert_empty_queue(li);

        // thumb is resting, check if tapping still works
        dev.touch_down(1, 50.0, 50.0);
        dev.touch_up(1);
        litest_timeout_tap(li);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_palm_detect_pressure_late() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;
        let axes = PALM_PRESSURE_AXES;

        if !touchpad_has_palm_pressure(dev) {
            litest_not_applicable!();
        }

        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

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
fn touchpad_palm_detect_pressure_keep_palm() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;
        let axes = PALM_PRESSURE_AXES;

        if !touchpad_has_palm_pressure(dev) {
            litest_not_applicable!();
        }

        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down(0, 80.0, 90.0);
        dev.touch_move_to_extended(0, 80.0, 90.0, 50.0, 20.0, Some(&axes), 10);
        dev.touch_move_to(0, 50.0, 20.0, 80.0, 90.0, 10);
        dev.touch_up(0);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_palm_detect_pressure_after_edge() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;
        let axes = PALM_PRESSURE_AXES;

        if !touchpad_has_palm_pressure(dev)
            || !litest_has_palm_detect_size(dev)
            || !litest_has_2fg_scroll(dev)
        {
            litest_not_applicable!();
        }

        litest_enable_2fg_scroll(dev);
        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down(0, 99.0, 50.0);
        dev.touch_move_to_extended(0, 99.0, 50.0, 20.0, 50.0, Some(&axes), 20);
        dev.touch_up(0);
        litest_dispatch(li);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_palm_detect_pressure_after_dwt() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |touchpad| {
        let li = &touchpad.libinput;
        let axes = PALM_PRESSURE_AXES;

        if !touchpad_has_palm_pressure(touchpad) {
            litest_not_applicable!();
        }

        let keyboard = dwt_init_paired_keyboard(&touchpad.context(), touchpad);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(li);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_drain_events(li);

        // within dwt timeout, dwt blocks events
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to_extended(0, 50.0, 50.0, 20.0, 50.0, Some(&axes), 20);
        litest_assert_empty_queue(li);

        litest_timeout_dwt_short(li);
        litest_assert_empty_queue(li);

        // after dwt timeout, pressure blocks events
        touchpad.touch_move_to_extended(0, 20.0, 50.0, 50.0, 50.0, Some(&axes), 20);
        touchpad.touch_up(0);

        litest_assert_empty_queue(li);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn touchpad_palm_ignore_threshold_zero() {
    litest_with_device(DeviceType::TouchpadPalmpressureZero, |dev| {
        let li = &dev.libinput;
        let axes = PALM_PRESSURE_AXES;

        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down_extended(0, 50.0, 99.0, &axes);
        dev.touch_move_to(0, 50.0, 50.0, 80.0, 99.0, 10);
        dev.touch_up(0);

        litest_dispatch(li);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn touchpad_palm_clickfinger_pressure() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let axes = PALM_PRESSURE_AXES;

        if !touchpad_has_palm_pressure(dev) {
            litest_not_applicable!();
        }

        litest_enable_clickfinger(dev);
        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down_extended(0, 50.0, 95.0, &axes);
        dev.touch_down(1, 50.0, 50.0);
        dev.button_click(BTN_LEFT, true);
        dev.button_click(BTN_LEFT, false);

        dev.touch_up(1);
        dev.touch_up(0);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_palm_clickfinger_pressure_2fg() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let axes = PALM_PRESSURE_AXES;

        if !touchpad_has_palm_pressure(dev) {
            litest_not_applicable!();
        }

        if dev.evdev().get_num_slots() < 3 {
            litest_not_applicable!();
        }

        litest_enable_clickfinger(dev);
        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down_extended(0, 50.0, 95.0, &axes);
        dev.touch_down(1, 50.0, 50.0);
        dev.touch_down(2, 50.0, 60.0);
        dev.button_click(BTN_LEFT, true);
        dev.button_click(BTN_LEFT, false);

        dev.touch_up(1);
        dev.touch_up(2);
        dev.touch_up(0);

        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Released);
        litest_assert_empty_queue(li);
    });
}

fn touchpad_has_touch_size(dev: &LitestDevice) -> bool {
    let evdev = dev.evdev();

    if !evdev.has_event_code(EV_ABS, ABS_MT_TOUCH_MAJOR) {
        return false;
    }

    if evdev.get_id_vendor() == VENDOR_ID_APPLE as i32 {
        return true;
    }

    false
}

const TOUCH_SIZE_ZERO_AXES: [AxisReplacement; 3] = [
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
];

#[test]
fn touchpad_palm_clickfinger_size() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let axes = TOUCH_SIZE_ZERO_AXES;

        if !touchpad_has_touch_size(dev) {
            litest_not_applicable!();
        }

        litest_enable_clickfinger(dev);
        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down_extended(0, 50.0, 95.0, &axes);
        dev.touch_down(1, 50.0, 50.0);
        dev.button_click(BTN_LEFT, true);
        dev.button_click(BTN_LEFT, false);

        dev.touch_up(1);
        dev.touch_up(0);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_palm_clickfinger_size_2fg() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let axes = TOUCH_SIZE_ZERO_AXES;

        if !touchpad_has_touch_size(dev) {
            litest_not_applicable!();
        }

        if dev.evdev().get_num_slots() < 3 {
            litest_not_applicable!();
        }

        litest_enable_clickfinger(dev);
        litest_disable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down_extended(0, 50.0, 95.0, &axes);
        dev.touch_down(1, 50.0, 50.0);
        dev.touch_down(2, 50.0, 60.0);
        dev.button_click(BTN_LEFT, true);
        dev.button_click(BTN_LEFT, false);

        dev.touch_up(1);
        dev.touch_up(2);
        dev.touch_up(0);

        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Released);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_left_handed() {
    litest_for_each_device(LITEST_TOUCHPAD | LITEST_BUTTON, LITEST_CLICKPAD, |dev| {
        let d = &dev.libinput_device();
        let li = &dev.libinput;

        {
            let evdev = dev.evdev();
            if evdev.get_id_vendor() == VENDOR_ID_APPLE as i32
                && evdev.get_id_product() == PRODUCT_ID_APPLE_APPLETOUCH
            {
                drop(evdev);
                litest_not_applicable!();
            }
        }

        let status = libinput_device_config_left_handed_set(d, 1);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        litest_drain_events(li);
        dev.button_click(BTN_LEFT, true);
        dev.button_click(BTN_LEFT, false);

        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Released);

        dev.button_click(BTN_RIGHT, true);
        dev.button_click(BTN_RIGHT, false);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);

        let has_middle = dev.evdev().has_event_code(EV_KEY, BTN_MIDDLE);
        if has_middle {
            dev.button_click(BTN_MIDDLE, true);
            dev.button_click(BTN_MIDDLE, false);
            litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Pressed);
            litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Released);
        }
    });
}

#[test]
fn touchpad_left_handed_appletouch() {
    litest_with_device(DeviceType::Appletouch, |dev| {
        let d = &dev.libinput_device();

        litest_assert_int_eq!(libinput_device_config_left_handed_is_available(d), 0);
        let status = libinput_device_config_left_handed_set(d, 1);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);
        litest_assert_int_eq!(libinput_device_config_left_handed_get(d), 0);
    });
}

#[test]
fn touchpad_left_handed_clickpad() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_APPLE_CLICKPAD, |dev| {
        let d = &dev.libinput_device();
        let li = &dev.libinput;

        if libinput_device_config_left_handed_is_available(d) == 0 {
            litest_not_applicable!();
        }

        let status = libinput_device_config_left_handed_set(d, 1);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        litest_drain_events(li);
        dev.touch_down(0, 10.0, 90.0);
        dev.button_click(BTN_LEFT, true);
        dev.button_click(BTN_LEFT, false);
        dev.touch_up(0);

        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Released);

        litest_drain_events(li);
        dev.touch_down(0, 90.0, 90.0);
        dev.button_click(BTN_LEFT, true);
        dev.button_click(BTN_LEFT, false);
        dev.touch_up(0);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);

        litest_drain_events(li);
        dev.touch_down(0, 50.0, 50.0);
        dev.button_click(BTN_LEFT, true);
        dev.button_click(BTN_LEFT, false);
        dev.touch_up(0);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
    });
}

#[test]
fn touchpad_left_handed_clickfinger() {
    litest_for_each_device(LITEST_APPLE_CLICKPAD, LITEST_ANY, |dev| {
        let d = &dev.libinput_device();
        let li = &dev.libinput;

        if libinput_device_config_left_handed_is_available(d) == 0 {
            litest_not_applicable!();
        }

        let status = libinput_device_config_left_handed_set(d, 1);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        litest_drain_events(li);
        dev.touch_down(0, 10.0, 90.0);
        dev.button_click(BTN_LEFT, true);
        dev.button_click(BTN_LEFT, false);
        dev.touch_up(0);

        // Clickfinger is unaffected by left-handed setting
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);

        litest_drain_events(li);
        dev.touch_down(0, 10.0, 90.0);
        dev.touch_down(1, 30.0, 90.0);
        dev.button_click(BTN_LEFT, true);
        dev.button_click(BTN_LEFT, false);
        dev.touch_up(0);
        dev.touch_up(1);

        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Released);
    });
}

#[test]
fn touchpad_left_handed_tapping() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let d = &dev.libinput_device();
        let li = &dev.libinput;

        if libinput_device_config_left_handed_is_available(d) == 0 {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        let status = libinput_device_config_left_handed_set(d, 1);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_up(0);
        litest_timeout_tap(li);

        // Tapping is unaffected by left-handed setting
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
    });
}

#[test]
fn touchpad_left_handed_tapping_2fg() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_SINGLE_TOUCH, |dev| {
        let d = &dev.libinput_device();
        let li = &dev.libinput;

        if libinput_device_config_left_handed_is_available(d) == 0 {
            litest_not_applicable!();
        }

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());

        let status = libinput_device_config_left_handed_set(d, 1);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_down(1, 70.0, 50.0);
        dev.touch_up(1);
        dev.touch_up(0);
        litest_timeout_tap(li);

        // Tapping is unaffected by left-handed setting
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Released);
    });
}

#[test]
fn touchpad_left_handed_delayed() {
    litest_for_each_device(LITEST_TOUCHPAD | LITEST_BUTTON, LITEST_CLICKPAD, |dev| {
        let d = &dev.libinput_device();
        let li = &dev.libinput;

        if libinput_device_config_left_handed_is_available(d) == 0 {
            litest_not_applicable!();
        }

        litest_drain_events(li);
        dev.button_click(BTN_LEFT, true);
        litest_dispatch(li);

        let status = libinput_device_config_left_handed_set(d, 1);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        dev.button_click(BTN_LEFT, false);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);

        // left-handed takes effect now
        dev.button_click(BTN_RIGHT, true);
        litest_timeout_middlebutton(li);
        dev.button_click(BTN_LEFT, true);
        litest_dispatch(li);

        let status = libinput_device_config_left_handed_set(d, 0);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        dev.button_click(BTN_RIGHT, false);
        dev.button_click(BTN_LEFT, false);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Released);
    });
}

#[test]
fn touchpad_left_handed_clickpad_delayed() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_APPLE_CLICKPAD, |dev| {
        let d = &dev.libinput_device();
        let li = &dev.libinput;

        if libinput_device_config_left_handed_is_available(d) == 0 {
            litest_not_applicable!();
        }

        litest_drain_events(li);
        dev.touch_down(0, 10.0, 90.0);
        dev.button_click(BTN_LEFT, true);
        litest_dispatch(li);

        let status = libinput_device_config_left_handed_set(d, 1);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        dev.button_click(BTN_LEFT, false);
        dev.touch_up(0);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);

        // left-handed takes effect now
        litest_drain_events(li);
        dev.touch_down(0, 90.0, 90.0);
        dev.button_click(BTN_LEFT, true);
        litest_dispatch(li);

        let status = libinput_device_config_left_handed_set(d, 0);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        dev.button_click(BTN_LEFT, false);
        dev.touch_up(0);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
    });
}

// PORT: upstream guards this helper and the body of touchpad_left_handed_rotation with HAVE_LIBWACOM; libwacom
// PORT: is not ported, so the test is ignored (an allowed exclusion) and keeps the libwacom body.
fn touchpad_has_rotation(dev: &LitestDevice) -> bool {
    dev.evdev().get_id_vendor() == VENDOR_ID_WACOM as i32
}

#[test]
#[ignore = "the test body only exists with HAVE_LIBWACOM (touchpad rotation of reversible Wacom tablets); libwacom is not ported"]
fn touchpad_left_handed_rotation() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let d = &dev.libinput_device();
        let li = &dev.libinput;
        let rotate = touchpad_has_rotation(dev);

        if libinput_device_config_left_handed_is_available(d) == 0 {
            litest_not_applicable!();
        }

        let status = libinput_device_config_left_handed_set(d, 1);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        litest_drain_events(li);

        dev.touch_down(0, 20.0, 80.0);
        dev.touch_move_to(0, 20.0, 80.0, 80.0, 20.0, 20);
        dev.touch_up(0);
        litest_dispatch(li);

        let mut event = libinput_get_event(li);
        litest_assert_notnull!(event.as_ref());
        while let Some(ev) = event {
            let p = litest_is_motion_event(&ev);

            let x = libinput_event_pointer_get_dx(p);
            let y = libinput_event_pointer_get_dy(p);
            let ux = libinput_event_pointer_get_dx_unaccelerated(p);
            let uy = libinput_event_pointer_get_dy_unaccelerated(p);

            if rotate {
                litest_assert_double_lt!(x, 0);
                litest_assert_double_gt!(y, 0);
                litest_assert_double_lt!(ux, 0);
                litest_assert_double_gt!(uy, 0);
            } else {
                litest_assert_double_gt!(x, 0);
                litest_assert_double_lt!(y, 0);
                litest_assert_double_gt!(ux, 0);
                litest_assert_double_lt!(uy, 0);
            }

            drop(ev);
            event = libinput_get_event(li);
        }
    });
}

fn hover_continue(dev: &LitestDevice, slot: u32, x: i32, y: i32) {
    dev.event(EV_ABS, ABS_MT_SLOT, slot as i32);
    dev.event(EV_ABS, ABS_MT_POSITION_X, x);
    dev.event(EV_ABS, ABS_MT_POSITION_Y, y);
    dev.event(EV_ABS, ABS_X, x);
    dev.event(EV_ABS, ABS_Y, y);
    dev.event(EV_ABS, ABS_PRESSURE, 10);
    dev.event(EV_ABS, ABS_TOOL_WIDTH, 6);
    // WARNING: no SYN_REPORT!
}

thread_local! {
    /// The `static unsigned int tracking_id` of `hover_start`.
    static HOVER_TRACKING_ID: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

fn hover_start(dev: &LitestDevice, slot: u32, x: i32, y: i32) {
    let tracking_id = HOVER_TRACKING_ID.with(|t| {
        t.set(t.get() + 1);
        t.get()
    });

    dev.event(EV_ABS, ABS_MT_SLOT, slot as i32);
    dev.event(EV_ABS, ABS_MT_TRACKING_ID, tracking_id);
    hover_continue(dev, slot, x, y);
    // WARNING: no SYN_REPORT!
}

/// The loop of the semi-mt hover tests: moves the single touch by `(dx, dy)` `n` times.
fn semi_mt_move(dev: &LitestDevice, x: &mut i32, y: &mut i32, dx: i32, dy: i32, n: i32) {
    for _ in 0..n {
        *x += dx;
        *y += dy;
        dev.event(EV_ABS, ABS_MT_POSITION_X, *x);
        dev.event(EV_ABS, ABS_MT_POSITION_Y, *y);
        dev.event(EV_ABS, ABS_X, *x);
        dev.event(EV_ABS, ABS_Y, *y);
        dev.event(EV_SYN, SYN_REPORT, 0);
    }
}

#[test]
fn touchpad_semi_mt_hover_noevent() {
    litest_with_device(DeviceType::SynapticsHoverSemiMt, |dev| {
        let li = &dev.libinput;
        let (mut x, mut y) = (2400, 2400);

        litest_drain_events(li);

        hover_start(dev, 0, x, y);
        dev.event(EV_KEY, BTN_TOOL_FINGER, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);

        semi_mt_move(dev, &mut x, &mut y, 200, -200, 10);

        dev.event(EV_KEY, BTN_TOOL_FINGER, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_semi_mt_hover_down() {
    litest_with_device(DeviceType::SynapticsHoverSemiMt, |dev| {
        let li = &dev.libinput;
        let (mut x, mut y) = (2400, 2400);

        litest_drain_events(li);

        hover_start(dev, 0, x, y);
        dev.event(EV_KEY, BTN_TOOL_FINGER, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);

        semi_mt_move(dev, &mut x, &mut y, 200, -200, 10);

        litest_assert_empty_queue(li);

        dev.event(EV_ABS, ABS_X, x + 100);
        dev.event(EV_ABS, ABS_Y, y + 100);
        dev.event(EV_ABS, ABS_PRESSURE, 50);
        dev.event(EV_KEY, BTN_TOUCH, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        semi_mt_move(dev, &mut x, &mut y, -200, 200, 10);

        litest_dispatch(li);

        litest_wait_for_event(li);
        while let Some(event) = libinput_get_event(li) {
            litest_assert_event_type(&event, LibinputEventType::PointerMotion);
            drop(event);
            litest_dispatch(li);
        }

        // go back to hover
        hover_continue(dev, 0, x, y);
        dev.event(EV_ABS, ABS_PRESSURE, 0);
        dev.event(EV_KEY, BTN_TOUCH, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);

        semi_mt_move(dev, &mut x, &mut y, 200, -200, 10);

        dev.event(EV_KEY, BTN_TOOL_FINGER, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_semi_mt_hover_down_hover_down() {
    litest_with_device(DeviceType::SynapticsHoverSemiMt, |dev| {
        let li = &dev.libinput;
        let (mut x, mut y) = (1400, 1400);

        litest_drain_events(li);

        // hover
        hover_start(dev, 0, x, y);
        dev.event(EV_KEY, BTN_TOOL_FINGER, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_assert_empty_queue(li);

        for _ in 0..3 {
            // touch
            dev.event(EV_ABS, ABS_X, x + 100);
            dev.event(EV_ABS, ABS_Y, y + 100);
            dev.event(EV_ABS, ABS_PRESSURE, 50);
            dev.event(EV_KEY, BTN_TOUCH, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);

            semi_mt_move(dev, &mut x, &mut y, 200, 200, 5);

            litest_dispatch(li);

            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            // go back to hover
            hover_continue(dev, 0, x, y);
            dev.event(EV_ABS, ABS_PRESSURE, 0);
            dev.event(EV_KEY, BTN_TOUCH, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);

            semi_mt_move(dev, &mut x, &mut y, -200, -200, 5);

            litest_assert_empty_queue(li);
        }

        // touch
        dev.event(EV_KEY, BTN_TOOL_FINGER, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_assert_empty_queue(li);

        // start a new touch to be sure
        dev.push_event_frame();
        dev.touch_down(0, 50.0, 50.0);
        dev.event(EV_ABS, ABS_PRESSURE, 50);
        dev.pop_event_frame();
        dev.touch_move_to(0, 50.0, 50.0, 70.0, 70.0, 10);
        dev.touch_up(0);

        litest_dispatch(li);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn touchpad_semi_mt_hover_down_up() {
    litest_with_device(DeviceType::SynapticsHoverSemiMt, |dev| {
        let li = &dev.libinput;
        let (mut x, mut y) = (1400, 1400);

        litest_drain_events(li);

        // hover two fingers, then touch
        hover_start(dev, 0, x, y);
        dev.event(EV_KEY, BTN_TOOL_FINGER, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_assert_empty_queue(li);

        hover_start(dev, 1, x, y);
        dev.event(EV_KEY, BTN_TOOL_FINGER, 0);
        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_assert_empty_queue(li);

        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
        dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 1);
        dev.event(EV_KEY, BTN_TOUCH, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_assert_empty_queue(li);

        // hover first finger, end second in same frame
        dev.event(EV_ABS, ABS_MT_SLOT, 1);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
        dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 0);
        dev.event(EV_KEY, BTN_TOOL_FINGER, 1);
        dev.event(EV_KEY, BTN_TOUCH, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_assert_empty_queue(li);

        dev.event(EV_ABS, ABS_PRESSURE, 50);
        dev.event(EV_KEY, BTN_TOUCH, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        // now move the finger
        for _ in 0..10 {
            dev.event(EV_ABS, ABS_MT_SLOT, 0);
            dev.event(EV_ABS, ABS_MT_POSITION_X, x);
            dev.event(EV_ABS, ABS_MT_POSITION_Y, y);
            dev.event(EV_ABS, ABS_X, x);
            dev.event(EV_ABS, ABS_Y, y);
            dev.event(EV_SYN, SYN_REPORT, 0);
            x -= 100;
            y -= 100;
        }

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        dev.event(EV_ABS, ABS_MT_SLOT, 0);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
        dev.event(EV_KEY, BTN_TOOL_FINGER, 0);
        dev.event(EV_KEY, BTN_TOUCH, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
    });
}

/// The loop of the two-finger semi-mt hover tests: moves both touches by `(200, -200)` ten times.
fn semi_mt_move_two(dev: &LitestDevice, x: &mut i32, y: &mut i32) {
    for _ in 0..10 {
        *x += 200;
        *y -= 200;
        dev.event(EV_ABS, ABS_MT_SLOT, 0);
        dev.event(EV_ABS, ABS_MT_POSITION_X, *x);
        dev.event(EV_ABS, ABS_MT_POSITION_Y, *y);
        dev.event(EV_ABS, ABS_MT_SLOT, 1);
        dev.event(EV_ABS, ABS_MT_POSITION_X, *x + 500);
        dev.event(EV_ABS, ABS_MT_POSITION_Y, *y + 500);
        dev.event(EV_ABS, ABS_X, *x);
        dev.event(EV_ABS, ABS_Y, *y);
        dev.event(EV_SYN, SYN_REPORT, 0);
    }
}

#[test]
fn touchpad_semi_mt_hover_2fg_noevent() {
    litest_with_device(DeviceType::SynapticsHoverSemiMt, |dev| {
        let li = &dev.libinput;
        let (mut x, mut y) = (2400, 2400);

        litest_drain_events(li);

        hover_start(dev, 0, x, y);
        dev.event(EV_KEY, BTN_TOOL_FINGER, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);

        hover_start(dev, 1, x + 500, y + 500);
        dev.event(EV_KEY, BTN_TOOL_FINGER, 0);
        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);

        semi_mt_move_two(dev, &mut x, &mut y);

        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_assert_empty_queue(li);

        dev.event(EV_KEY, BTN_TOOL_FINGER, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_semi_mt_hover_2fg_1fg_down() {
    litest_with_device(DeviceType::SynapticsHoverSemiMt, |dev| {
        let li = &dev.libinput;
        let (mut x, mut y) = (2400, 2400);

        litest_drain_events(li);

        // two slots active, but BTN_TOOL_FINGER only
        hover_start(dev, 0, x, y);
        hover_start(dev, 1, x + 500, y + 500);
        dev.event(EV_ABS, ABS_PRESSURE, 50);
        dev.event(EV_KEY, BTN_TOUCH, 1);
        dev.event(EV_KEY, BTN_TOOL_FINGER, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);

        semi_mt_move_two(dev, &mut x, &mut y);

        dev.event(EV_ABS, ABS_PRESSURE, 0);
        dev.event(EV_KEY, BTN_TOUCH, 0);
        dev.event(EV_KEY, BTN_TOOL_FINGER, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_dispatch(li);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn touchpad_semi_mt_hover_2fg_up() {
    litest_with_device(DeviceType::SynapticsHoverSemiMt, |dev| {
        let li = &dev.libinput;

        dev.touch_down(0, 70.0, 50.0);
        dev.touch_down(1, 50.0, 50.0);

        dev.push_event_frame();
        dev.touch_move(0, 72.0, 50.0);
        dev.touch_move(1, 52.0, 50.0);
        dev.event(EV_ABS, ABS_PRESSURE, 0);
        dev.event(EV_KEY, BTN_TOUCH, 0);
        dev.pop_event_frame();

        dev.event(EV_ABS, ABS_MT_SLOT, 0);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
        dev.event(EV_ABS, ABS_MT_SLOT, 1);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_drain_events(li);
    });
}

#[test]
fn touchpad_hover_noevent() {
    litest_for_each_device(LITEST_TOUCHPAD | LITEST_HOVER, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        dev.hover_start(0, 50.0, 50.0);
        dev.hover_move_to(0, 50.0, 50.0, 70.0, 70.0, 10);
        dev.hover_end(0);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_hover_down() {
    litest_for_each_device(LITEST_TOUCHPAD | LITEST_HOVER, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        // hover the finger
        dev.hover_start(0, 50.0, 50.0);

        dev.hover_move_to(0, 50.0, 50.0, 70.0, 70.0, 10);

        litest_assert_empty_queue(li);

        // touch the finger on the sensor
        dev.touch_move_to(0, 70.0, 70.0, 50.0, 50.0, 10);

        litest_dispatch(li);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        // go back to hover
        dev.hover_move_to(0, 50.0, 50.0, 70.0, 70.0, 10);
        dev.hover_end(0);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_hover_down_hover_down() {
    litest_for_each_device(LITEST_TOUCHPAD | LITEST_HOVER, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        dev.hover_start(0, 50.0, 50.0);

        for _ in 0..3 {
            // hover the finger
            dev.hover_move_to(0, 50.0, 50.0, 70.0, 70.0, 10);

            litest_assert_empty_queue(li);

            // touch the finger
            dev.touch_move_to(0, 70.0, 70.0, 50.0, 50.0, 10);

            litest_dispatch(li);

            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
        }

        dev.hover_end(0);

        // start a new touch to be sure
        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 70.0, 70.0, 10);
        dev.touch_up(0);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn touchpad_hover_down_up() {
    litest_for_each_device(LITEST_TOUCHPAD | LITEST_HOVER, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        // hover two fingers, and a touch
        dev.push_event_frame();
        dev.hover_start(0, 50.0, 50.0);
        dev.hover_start(1, 50.0, 50.0);
        dev.touch_down(2, 50.0, 50.0);
        dev.pop_event_frame();

        litest_assert_empty_queue(li);

        // hover first finger, end second and third in same frame
        dev.push_event_frame();
        dev.hover_move(0, 55.0, 55.0);
        dev.hover_end(1);
        dev.touch_up(2);
        dev.pop_event_frame();

        litest_assert_empty_queue(li);

        // now move the finger
        dev.touch_move_to(0, 50.0, 50.0, 70.0, 70.0, 10);

        dev.touch_up(0);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn touchpad_hover_2fg_noevent() {
    litest_for_each_device(LITEST_TOUCHPAD | LITEST_HOVER, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        // hover two fingers
        dev.push_event_frame();
        dev.hover_start(0, 25.0, 25.0);
        dev.hover_start(1, 50.0, 50.0);
        dev.pop_event_frame();

        dev.hover_move_two_touches(25.0, 25.0, 50.0, 50.0, 50.0, 50.0, 10);

        dev.push_event_frame();
        dev.hover_end(0);
        dev.hover_end(1);
        dev.pop_event_frame();

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_hover_2fg_1fg_down() {
    litest_for_each_device(LITEST_TOUCHPAD | LITEST_HOVER, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        // hover two fingers
        dev.push_event_frame();
        dev.hover_start(0, 25.0, 25.0);
        dev.touch_down(1, 50.0, 50.0);
        dev.pop_event_frame();

        for i in 0..10 {
            let i = f64::from(i);
            dev.push_event_frame();
            dev.hover_move(0, 25.0 + 5.0 * i, 25.0 + 5.0 * i);
            dev.touch_move(1, 50.0 + 5.0 * i, 50.0 - 5.0 * i);
            dev.pop_event_frame();
        }

        dev.push_event_frame();
        dev.hover_end(0);
        dev.touch_up(1);
        dev.pop_event_frame();

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn touchpad_hover_1fg_tap() {
    litest_for_each_device(LITEST_TOUCHPAD | LITEST_HOVER, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_enable_tap(&dev.libinput_device());
        litest_disable_hold_gestures(&dev.libinput_device());
        litest_drain_events(li);

        dev.hover_start(0, 50.0, 50.0);
        dev.hover_end(0);

        litest_dispatch(li);
        litest_assert_empty_queue(li);
    });
}

fn assert_btnevent_from_device(device: &LitestDevice, button: u32, state: LibinputButtonState) {
    let li = &device.libinput;

    litest_dispatch(li);
    let e = litest_assert_notnull!(libinput_get_event(li));
    litest_is_button_event(&e, button, state);

    litest_assert_ptr_eq!(libinput_event_get_device(&e), device.libinput_device());
}

#[test]
fn touchpad_trackpoint_buttons() {
    litest_with_device(DeviceType::SynapticsTrackpointButtons, |touchpad| {
        let li = &touchpad.libinput;

        struct Buttons {
            device_value: u16,
            real_value: u16,
        }
        let buttons = [
            Buttons {
                device_value: BTN_0,
                real_value: BTN_LEFT,
            },
            Buttons {
                device_value: BTN_1,
                real_value: BTN_RIGHT,
            },
            Buttons {
                device_value: BTN_2,
                real_value: BTN_MIDDLE,
            },
        ];

        let trackpoint = litest_add_device(&touchpad.context(), DeviceType::Trackpoint);
        libinput_device_config_scroll_set_method(
            &trackpoint.libinput_device(),
            LibinputConfigScrollMethod::NoScroll,
        );

        litest_drain_events(li);

        for b in &buttons {
            touchpad.button_click_debounced(li, b.device_value, true);
            assert_btnevent_from_device(
                &trackpoint,
                u32::from(b.real_value),
                LibinputButtonState::Pressed,
            );

            touchpad.button_click_debounced(li, b.device_value, false);

            assert_btnevent_from_device(
                &trackpoint,
                u32::from(b.real_value),
                LibinputButtonState::Released,
            );
        }

        litest_device_destroy(trackpoint);
    });
}

#[test]
fn touchpad_trackpoint_mb_scroll() {
    litest_with_device(DeviceType::SynapticsTrackpointButtons, |touchpad| {
        let li = &touchpad.libinput;

        let trackpoint = litest_add_device(&touchpad.context(), DeviceType::Trackpoint);

        litest_drain_events(li);
        touchpad.button_click(BTN_2, true); // middle
        litest_timeout_buttonscroll(li);
        for _ in 0..4 {
            trackpoint.event(EV_REL, REL_Y, -2);
            trackpoint.event(EV_SYN, SYN_REPORT, 0);
        }
        touchpad.button_click(BTN_2, false);

        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollContinuous);

        litest_device_destroy(trackpoint);
    });
}
