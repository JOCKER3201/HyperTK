// Ported from libinput 1.31.3 (MIT):
//   test/test-pointer.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `litest_add(func, required, excluded)` is `litest_for_each_device(required, excluded, ...)`,
// PORT: `litest_add_for_device(func, which)` is `litest_with_device(which, ...)`, and `litest_with_parameters` plus
// PORT: `litest_add_parametrized` is `litest_for_each_device_params` with a `Parameters` value; the device matrix, the
// PORT: ranges and the parameter permutations are loops inside the one #[test] of the upstream test. A test that is
// PORT: registered twice with different device requirements (pointer_scroll_button_noscroll,
// PORT: pointer_accel_profile_defaults) calls its body from two loops.
// PORT: `LITEST_NOT_APPLICABLE` is an early return from the closure of one device.
// PORT: tests run on simulated devices (see support/); `litest_current_device()` is the closure argument.
// PORT: pointer_absolute_initial_state is defined upstream and registered at the end of the collection; it runs.
// PORT: pointer_scroll_has_axis_invalid, pointer_scroll_button_lock_config, pointer_accel_profile_invalid,
// PORT: pointer_accel_profile_noaccel, middlebutton_default_enabled and middlebutton_default_clickpad also pass values
// PORT: that are not one of the enum variants (an axis of -1, an accel profile of ADAPTIVE + 1, a middle emulation state
// PORT: of 3, ...) and expect a failure status. A Rust enum cannot hold such a value, so those calls go through the
// PORT: `*_raw` raw-integer entry points of the libinput API.

mod support;

use hypertk_evdev::*;
use hypertk_libinput::libinput::*;
use hypertk_libinput::libinput_private::Libinput;
use hypertk_libinput::util_prop_parsers::{
    parse_mouse_dpi_property, parse_mouse_wheel_click_angle_property,
    parse_mouse_wheel_click_count_property,
};
use support::*;

// src/libinput-util.h
const PRODUCT_ID_APPLE_APPLETOUCH: u32 = 0x21a;

fn test_relative_event(dev: &LitestDevice, mut dx: f64, mut dy: f64) {
    let li = &dev.libinput;

    dev.event(EV_REL, REL_X, dx as i32);
    dev.event(EV_REL, REL_Y, dy as i32);
    dev.event(EV_SYN, SYN_REPORT, 0);

    litest_dispatch(li);

    let event = libinput_get_event(li).expect("event");
    let ptrev = litest_is_motion_event(&event);

    // low-dpi devices scale up, not down, especially for slow motion. so a 1 unit movement in a 200dpi mouse
    // still sends a 1 pixel movement. Work aorund this here by checking for the MOUSE_DPI property.
    let ud = libinput_device_get_udev_device(&dev.libinput_device()).expect("udev device");
    if let Some(prop) = ud.property_value("MOUSE_DPI") {
        let dpi = parse_mouse_dpi_property(Some(prop));
        assert_ne!(dpi, 0);

        dx *= 1000.0 / f64::from(dpi);
        dy *= 1000.0 / f64::from(dpi);
    }

    let expected_length = (4.0 * dx * dx + 4.0 * dy * dy).sqrt();
    let expected_dir = dx.atan2(dy);

    let ev_dx = libinput_event_pointer_get_dx(ptrev);
    let ev_dy = libinput_event_pointer_get_dy(ptrev);
    let actual_length = (ev_dx * ev_dx + ev_dy * ev_dy).sqrt();
    let actual_dir = ev_dx.atan2(ev_dy);

    // Check the length of the motion vector (tolerate 1.0 indifference).
    assert!(
        expected_length.abs() >= actual_length,
        "{expected_length} < {actual_length}"
    );

    // Check the direction of the motion vector (tolerate 2π/4 radians indifference).
    assert!((expected_dir - actual_dir).abs() < std::f64::consts::FRAC_PI_2);

    drop(event);

    litest_drain_events(li);
}

fn disable_button_scrolling(device: &LitestDevice) {
    let status = libinput_device_config_scroll_set_method(
        &device.libinput_device(),
        LibinputConfigScrollMethod::NoScroll,
    );
    assert_eq!(status, LibinputConfigStatus::Success);
}

#[test]
fn pointer_motion_relative() {
    litest_for_each_device(LITEST_RELATIVE, LITEST_POINTINGSTICK, |dev| {
        // send a single event, the first movement is always decelerated by 0.3
        dev.event(EV_REL, REL_X, 1);
        dev.event(EV_REL, REL_Y, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(&dev.libinput);

        litest_drain_events(&dev.libinput);

        test_relative_event(dev, 1.0, 0.0);
        test_relative_event(dev, 1.0, 1.0);
        test_relative_event(dev, 1.0, -1.0);
        test_relative_event(dev, 0.0, 1.0);

        test_relative_event(dev, -1.0, 0.0);
        test_relative_event(dev, -1.0, 1.0);
        test_relative_event(dev, -1.0, -1.0);
        test_relative_event(dev, 0.0, -1.0);
    });
}

#[test]
fn pointer_motion_relative_zero() {
    litest_with_device(DeviceType::Mouse, |dev| {
        let li = &dev.libinput;

        // NOTE: this test does virtually nothing. The kernel should not allow 0/0 events to be passed to
        // userspace. If it ever happens, let's hope this test fails if we do the wrong thing.
        litest_drain_events(li);

        for _ in 0..5 {
            dev.event(EV_REL, REL_X, 0);
            dev.event(EV_REL, REL_Y, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
        }
        litest_assert_empty_queue(li);

        // send a single event, the first movement is always decelerated by 0.3
        dev.event(EV_REL, REL_X, 1);
        dev.event(EV_REL, REL_Y, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        drop(libinput_get_event(li));
        litest_assert_empty_queue(li);

        for _ in 0..5 {
            dev.event(EV_REL, REL_X, 0);
            dev.event(EV_REL, REL_Y, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(&dev.libinput);
        }
        litest_assert_empty_queue(li);
    });
}

// enum cardinal { N, NE, E, SE, S, SW, W, NW }
const N: i32 = 0;
const NE: i32 = 1;
const E: i32 = 2;
const SE: i32 = 3;
const S: i32 = 4;
const SW: i32 = 5;
const W: i32 = 6;
const NW: i32 = 7;

#[test]
fn pointer_motion_relative_min_decel() {
    let params = Parameters::new().named_i32(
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
    );
    litest_for_each_device_params(
        LITEST_RELATIVE,
        LITEST_POINTINGSTICK,
        &params,
        |dev, params| {
            let li = &dev.libinput;
            let direction = params.get_i32("direction");

            let (dx, dy) = match direction {
                N => (0, 1),
                NE => (1, 1),
                E => (1, 0),
                SE => (1, -1),
                S => (0, -1),
                SW => (-1, -1),
                W => (-1, 0),
                NW => (-1, 1),
                _ => litest_abort_msg!("Invalid direction {}", direction),
            };

            litest_drain_events(li);

            dev.event(EV_REL, REL_X, dx);
            dev.event(EV_REL, REL_Y, dy);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);

            let event = libinput_get_event(li).expect("event");
            let ptrev = litest_is_motion_event(&event);
            let evx = libinput_event_pointer_get_dx(ptrev);
            let evy = libinput_event_pointer_get_dy(ptrev);

            litest_assert!((evx == 0.0) == (dx == 0));
            litest_assert!((evy == 0.0) == (dy == 0));

            let len = evx.hypot(evy);
            litest_assert_double_ge!(len.abs(), 0.3);
        },
    );
}

fn test_absolute_event(dev: &LitestDevice, x: f64, y: f64) {
    let li = &dev.libinput;

    dev.touch_down(0, x, y);
    litest_dispatch(li);

    let event = libinput_get_event(li).expect("event");
    assert_eq!(
        libinput_event_get_type(&event),
        LibinputEventType::PointerMotionAbsolute
    );

    let ptrev = libinput_event_get_pointer_event(&event).expect("pointer event");

    let ex = libinput_event_pointer_get_absolute_x_transformed(ptrev, 100);
    let ey = libinput_event_pointer_get_absolute_y_transformed(ptrev, 100);
    assert_eq!((ex + 0.5) as i32, x as i32);
    assert_eq!((ey + 0.5) as i32, y as i32);
}

#[test]
fn pointer_motion_absolute() {
    litest_for_each_device(LITEST_ABSOLUTE, LITEST_ANY, |dev| {
        litest_drain_events(&dev.libinput);

        test_absolute_event(dev, 0.0, 100.0);
        test_absolute_event(dev, 100.0, 0.0);
        test_absolute_event(dev, 50.0, 50.0);
    });
}

#[test]
fn pointer_absolute_initial_state() {
    let params = Parameters::new().named_i32(
        "axis",
        &[litest_named_i32!(ABS_X), litest_named_i32!(ABS_Y)],
    );
    litest_for_each_device_params(LITEST_ABSOLUTE, LITEST_ANY, &params, |dev, params| {
        let axis = params.get_i32("axis") as u16;
        let libinput1 = &dev.libinput;
        dev.touch_down(0, 40.0, 60.0);
        dev.touch_up(0);

        // device is now on some x/y value
        litest_drain_events(libinput1);

        let libinput2 =
            litest_create_context_sharing(dev.owned_ctx.borrow().as_ref().expect("owned context"));
        litest_path_add_device(&libinput2, dev);
        litest_drain_events(&libinput2);

        if axis == ABS_X {
            dev.touch_down(0, 40.0, 70.0);
        } else {
            dev.touch_down(0, 70.0, 60.0);
        }
        dev.touch_up(0);

        litest_wait_for_event(libinput1);
        litest_wait_for_event(&libinput2);

        while libinput_next_event_type(libinput1) != LibinputEventType::None {
            let ev1 = libinput_get_event(libinput1).expect("event");
            let ev2 = libinput_get_event(&libinput2).expect("event");

            assert_eq!(
                libinput_event_get_type(&ev1),
                LibinputEventType::PointerMotionAbsolute
            );
            assert_eq!(libinput_event_get_type(&ev1), libinput_event_get_type(&ev2));

            let p1 = libinput_event_get_pointer_event(&ev1).expect("pointer event");
            let p2 = libinput_event_get_pointer_event(&ev2).expect("pointer event");

            assert_eq!(
                libinput_event_pointer_get_absolute_x(p1),
                libinput_event_pointer_get_absolute_x(p2)
            );
            assert_eq!(
                libinput_event_pointer_get_absolute_y(p1),
                libinput_event_pointer_get_absolute_y(p2)
            );
        }
    });
}

fn test_unaccel_event(dev: &LitestDevice, dx: i32, dy: i32) {
    let li = &dev.libinput;

    dev.event(EV_REL, REL_X, dx);
    dev.event(EV_REL, REL_Y, dy);
    dev.event(EV_SYN, SYN_REPORT, 0);

    litest_dispatch(li);

    let event = libinput_get_event(li).expect("event");
    let ptrev = litest_is_motion_event(&event);

    let ev_dx = libinput_event_pointer_get_dx_unaccelerated(ptrev);
    let ev_dy = libinput_event_pointer_get_dy_unaccelerated(ptrev);

    assert_eq!(dx, ev_dx as i32);
    assert_eq!(dy, ev_dy as i32);

    drop(event);

    litest_drain_events(&dev.libinput);
}

#[test]
fn pointer_motion_unaccel() {
    litest_for_each_device(LITEST_RELATIVE, LITEST_ANY, |dev| {
        litest_drain_events(&dev.libinput);

        test_unaccel_event(dev, 10, 0);
        test_unaccel_event(dev, 10, 10);
        test_unaccel_event(dev, 10, -10);
        test_unaccel_event(dev, 0, 10);

        test_unaccel_event(dev, -10, 0);
        test_unaccel_event(dev, -10, 10);
        test_unaccel_event(dev, -10, -10);
        test_unaccel_event(dev, 0, -10);
    });
}

fn test_button_event(dev: &LitestDevice, button: u16, state: bool) {
    let li = &dev.libinput;

    dev.button_click_debounced(li, button, state);
    dev.event(EV_SYN, SYN_REPORT, 0);

    litest_assert_button_event(
        li,
        u32::from(button),
        if state {
            LibinputButtonState::Pressed
        } else {
            LibinputButtonState::Released
        },
    );
}

#[test]
fn pointer_button() {
    litest_for_each_device(LITEST_BUTTON, LITEST_CLICKPAD, |dev| {
        disable_button_scrolling(dev);

        litest_drain_events(&dev.libinput);

        test_button_event(dev, BTN_LEFT, true);
        test_button_event(dev, BTN_LEFT, false);

        // press it twice for good measure
        test_button_event(dev, BTN_LEFT, true);
        test_button_event(dev, BTN_LEFT, false);

        if libinput_device_pointer_has_button(&dev.libinput_device(), u32::from(BTN_RIGHT)) != 0 {
            test_button_event(dev, BTN_RIGHT, true);
            test_button_event(dev, BTN_RIGHT, false);
        }

        // Skip middle button test on trackpoints (used for scrolling)
        if libinput_device_pointer_has_button(&dev.libinput_device(), u32::from(BTN_MIDDLE)) != 0 {
            test_button_event(dev, BTN_MIDDLE, true);
            test_button_event(dev, BTN_MIDDLE, false);
        }
    });
}

#[test]
fn pointer_button_auto_release() {
    struct Button {
        code: u16,
        released: bool,
    }
    let mut buttons: Vec<Button> = [
        BTN_LEFT,
        BTN_MIDDLE,
        BTN_EXTRA,
        BTN_SIDE,
        BTN_BACK,
        BTN_FORWARD,
        BTN_4,
    ]
    .into_iter()
    .map(|code| Button {
        code,
        released: false,
    })
    .collect();

    // Enable all tested buttons on the device
    let events: Vec<(u16, u16)> = buttons.iter().map(|b| (EV_KEY, b.code)).collect();

    let libinput = litest_create_context();
    let dev = litest_add_device_with_overrides(
        &libinput,
        DeviceType::Mouse,
        Some("Generic mouse"),
        None,
        &[],
        &events,
    );

    litest_drain_events(&libinput);

    // Send pressed events, without releasing
    for b in &buttons {
        test_button_event(&dev, b.code, true);
    }

    litest_drain_events(&libinput);

    // "Disconnect" device
    drop(dev);

    // Mark all released buttons until device is removed
    loop {
        let event = libinput_get_event(&libinput).expect("event");
        let type_ = libinput_event_get_type(&event);

        if type_ == LibinputEventType::DeviceRemoved {
            break;
        }

        litest_assert_event_type(&event, LibinputEventType::PointerButton);
        let pevent = libinput_event_get_pointer_event(&event).expect("pointer event");
        assert_eq!(
            libinput_event_pointer_get_button_state(pevent),
            LibinputButtonState::Released
        );
        let button = libinput_event_pointer_get_button(pevent);

        let mut valid_code = false;
        for b in &mut buttons {
            if u32::from(b.code) == button {
                assert!(!b.released);
                b.released = true;
                valid_code = true;
            }
        }
        assert!(valid_code);
    }

    // Check that all pressed buttons has been released.
    for b in &buttons {
        assert!(b.released);
    }
}

#[test]
fn pointer_button_has_no_button() {
    litest_with_device(DeviceType::Keyboard, |dev| {
        let device = &dev.libinput_device();

        assert!(libinput_device_has_capability(device, LibinputDeviceCapability::Pointer) == 0);

        for code in BTN_LEFT..KEY_OK {
            assert_eq!(
                -1,
                libinput_device_pointer_has_button(device, u32::from(code))
            );
        }
    });
}

#[test]
fn pointer_recover_from_lost_button_count() {
    litest_for_each_device(LITEST_BUTTON, LITEST_CLICKPAD, |dev| {
        let li = &dev.libinput;
        let mut evdev = dev.sim.new_evdev().expect("second client of the device");

        disable_button_scrolling(dev);

        litest_drain_events(li);

        dev.button_click_debounced(li, BTN_LEFT, true);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);

        // Grab for the release to make libinput lose count
        evdev.grab(GrabMode::Grab).expect("grab");
        dev.button_click_debounced(li, BTN_LEFT, false);
        evdev.grab(GrabMode::Ungrab).expect("ungrab");

        litest_assert_empty_queue(li);

        dev.button_click_debounced(li, BTN_LEFT, true);
        litest_assert_empty_queue(li);

        dev.button_click_debounced(li, BTN_LEFT, false);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn pointer_seat_button_count() {
    let libinput = litest_create_context();
    let devices: Vec<LitestDevice> = (0..4)
        .map(|i| {
            litest_add_device_with_overrides(
                &libinput,
                DeviceType::Mouse,
                Some(&format!("litest Generic mouse ({i})")),
                None,
                &[],
                &[],
            )
        })
        .collect();
    let num_devices = devices.len() as u32;

    for d in &devices {
        d.button_click_debounced(&libinput, BTN_LEFT, true);
    }

    let mut seat_button_count = 0;
    let mut expected_seat_button_count = 0;

    litest_dispatch(&libinput);
    while let Some(ev) = libinput_get_event(&libinput) {
        if libinput_event_get_type(&ev) != LibinputEventType::PointerButton {
            drop(ev);
            litest_dispatch(&libinput);
            continue;
        }

        let tev = libinput_event_get_pointer_event(&ev).expect("pointer event");
        assert_eq!(libinput_event_pointer_get_button(tev), u32::from(BTN_LEFT));
        assert_eq!(
            libinput_event_pointer_get_button_state(tev),
            LibinputButtonState::Pressed
        );

        expected_seat_button_count += 1;
        seat_button_count = libinput_event_pointer_get_seat_button_count(tev);
        assert_eq!(expected_seat_button_count, seat_button_count);

        drop(ev);
        litest_dispatch(&libinput);
    }

    assert_eq!(seat_button_count, num_devices);

    for d in &devices {
        d.button_click_debounced(&libinput, BTN_LEFT, false);
    }

    litest_dispatch(&libinput);
    while let Some(ev) = libinput_get_event(&libinput) {
        if libinput_event_get_type(&ev) != LibinputEventType::PointerButton {
            drop(ev);
            litest_dispatch(&libinput);
            continue;
        }

        let tev = libinput_event_get_pointer_event(&ev).expect("pointer event");
        assert_eq!(libinput_event_pointer_get_button(tev), u32::from(BTN_LEFT));
        assert_eq!(
            libinput_event_pointer_get_button_state(tev),
            LibinputButtonState::Released
        );

        expected_seat_button_count -= 1;
        seat_button_count = libinput_event_pointer_get_seat_button_count(tev);
        assert_eq!(expected_seat_button_count, seat_button_count);

        drop(ev);
        litest_dispatch(&libinput);
    }

    assert_eq!(seat_button_count, 0);
}

fn wheel_click_count(dev: &LitestDevice, which: u16) -> f64 {
    let mut angle = 0.0;

    let d = libinput_device_get_udev_device(&dev.libinput_device()).expect("udev device");
    let mut prop = None;
    if which == REL_HWHEEL {
        prop = d.property_value("MOUSE_WHEEL_CLICK_COUNT_HORIZONTAL");
    }
    if prop.is_none() {
        prop = d.property_value("MOUSE_WHEEL_CLICK_COUNT");
    }
    if let Some(prop) = prop {
        let count = parse_mouse_wheel_click_count_property(Some(prop));
        assert_ne!(count, 0);
        angle = 360.0 / f64::from(count);
    }

    angle
}

fn wheel_click_angle(dev: &LitestDevice, which: u16) -> f64 {
    const DEFAULT_ANGLE: f64 = 15.0;

    let angle = wheel_click_count(dev, which);
    if angle != 0.0 {
        return angle;
    }

    let mut angle = DEFAULT_ANGLE;
    let d = libinput_device_get_udev_device(&dev.libinput_device()).expect("udev device");
    let mut prop = None;
    if which == REL_HWHEEL {
        prop = d.property_value("MOUSE_WHEEL_CLICK_ANGLE_HORIZONTAL");
    }
    if prop.is_none() {
        prop = d.property_value("MOUSE_WHEEL_CLICK_ANGLE");
    }
    if let Some(prop) = prop {
        angle = f64::from(parse_mouse_wheel_click_angle_property(Some(prop)));
        if angle == 0.0 {
            angle = DEFAULT_ANGLE;
        }
    }

    angle
}

fn test_high_and_low_wheel_events_value(dev: &LitestDevice, which: u16, v120_amount: i32) {
    let li = &dev.libinput;

    let scroll_step = wheel_click_angle(dev, which);
    let source = LibinputPointerAxisSource::Wheel;
    let mut expected = scroll_step * f64::from(v120_amount / 120);
    let mut discrete = f64::from(v120_amount / 120);
    let mut v120 = f64::from(v120_amount);

    if libinput_device_config_scroll_get_natural_scroll_enabled(&dev.libinput_device()) != 0 {
        expected *= -1.0;
        discrete *= -1.0;
        v120 *= -1.0;
    }

    let angle = libinput_device_config_rotation_get_angle(&dev.libinput_device());
    if (160..=220).contains(&angle) {
        expected *= -1.0;
        discrete *= -1.0;
        v120 *= -1.0;
    }

    let axis = if which == REL_WHEEL || which == REL_WHEEL_HI_RES {
        LibinputPointerAxis::ScrollVertical
    } else {
        LibinputPointerAxis::ScrollHorizontal
    };

    let mut event = libinput_get_event(li);
    assert!(event.is_some());

    let mut have_lores = false;
    let mut have_hires = false;

    while let Some(ev) = event {
        let ptrev = litest_is_axis_event(
            &ev,
            LibinputEventType::PointerScrollWheel,
            axis,
            Some(source),
        );

        if litest_is_high_res_axis_event(&ev) {
            have_hires = true;
            assert_eq!(
                libinput_event_pointer_get_scroll_value_v120(ptrev, axis),
                v120
            );
        } else {
            have_lores = true;
            assert_eq!(libinput_event_pointer_get_axis_value(ptrev, axis), expected);
            assert_eq!(
                libinput_event_pointer_get_axis_value_discrete(ptrev, axis),
                discrete
            );
        }
        drop(ev);
        event = libinput_get_event(li);
    }

    if have_lores {
        assert!(have_hires, "Missing high-res wheels events");
    }
}

fn test_wheel_event(dev: &LitestDevice, which: u16, amount: i32) {
    let li = &dev.libinput;
    let mut event_amount = amount;

    assert!(
        which == REL_WHEEL || which == REL_HWHEEL,
        "Invalid axis for test_wheel_event"
    );

    // mouse scroll wheels are 'upside down'
    if which == REL_WHEEL {
        event_amount *= -1;
    }
    dev.event(EV_REL, which, event_amount);
    dev.event(EV_SYN, SYN_REPORT, 0);

    litest_dispatch(li);

    test_high_and_low_wheel_events_value(dev, which, amount * 120);
}

#[test]
fn pointer_scroll_wheel() {
    litest_for_each_device(LITEST_WHEEL, LITEST_TABLET, |dev| {
        litest_drain_events(&dev.libinput);

        // make sure we hit at least one of the below two conditions
        assert!(
            dev.desc.borrow().has_event_code(EV_REL, REL_WHEEL)
                || dev.desc.borrow().has_event_code(EV_REL, REL_HWHEEL)
        );

        if dev.desc.borrow().has_event_code(EV_REL, REL_WHEEL) {
            test_wheel_event(dev, REL_WHEEL, -1);
            test_wheel_event(dev, REL_WHEEL, 1);

            test_wheel_event(dev, REL_WHEEL, -5);
            test_wheel_event(dev, REL_WHEEL, 6);
        }

        if dev.desc.borrow().has_event_code(EV_REL, REL_HWHEEL) {
            test_wheel_event(dev, REL_HWHEEL, -1);
            test_wheel_event(dev, REL_HWHEEL, 1);

            test_wheel_event(dev, REL_HWHEEL, -5);
            test_wheel_event(dev, REL_HWHEEL, 6);
        }
    });
}

fn test_hi_res_wheel_event(dev: &LitestDevice, which: u16, v120_amount: i32) {
    let li = &dev.libinput;

    match which {
        REL_WHEEL_HI_RES => {
            // mouse scroll wheels are 'upside down'
            dev.event(EV_REL, REL_WHEEL_HI_RES, -v120_amount);
            dev.event(EV_REL, REL_WHEEL, -v120_amount / 120);
            dev.event(EV_SYN, SYN_REPORT, 0);
        }
        REL_HWHEEL_HI_RES => {
            dev.event(EV_REL, REL_HWHEEL_HI_RES, v120_amount);
            dev.event(EV_REL, REL_HWHEEL, v120_amount / 120);
            dev.event(EV_SYN, SYN_REPORT, 0);
        }
        _ => unreachable!(),
    }

    litest_dispatch(li);

    test_high_and_low_wheel_events_value(dev, which, v120_amount);
}

#[test]
fn pointer_scroll_wheel_hires() {
    let params = Parameters::new().named_i32(
        "axis",
        &[
            litest_named_i32!(REL_WHEEL_HI_RES, "vertical"),
            litest_named_i32!(REL_HWHEEL_HI_RES, "horizontal"),
        ],
    );
    litest_for_each_device_params(LITEST_WHEEL, LITEST_TABLET, &params, |dev, params| {
        let axis = params.get_i32("axis") as u16;

        if !dev.desc.borrow().has_event_code(EV_REL, axis) {
            return; // LITEST_NOT_APPLICABLE
        }

        litest_drain_events(&dev.libinput);

        test_hi_res_wheel_event(dev, axis, -120);
        test_hi_res_wheel_event(dev, axis, 120);

        test_hi_res_wheel_event(dev, axis, -5 * 120);
        test_hi_res_wheel_event(dev, axis, 6 * 120);

        if dev.which == DeviceType::MouseWheelHiresDisabled {
            return; // LITEST_NOT_APPLICABLE
        }

        test_hi_res_wheel_event(dev, axis, 30);
        test_hi_res_wheel_event(dev, axis, -60);
        test_hi_res_wheel_event(dev, axis, -40);
        test_hi_res_wheel_event(dev, axis, 180);
    });
}

/// The `switch (axis)` that `pointer_scroll_wheel_hires_send_only_lores` and `pointer_scroll_wheel_hires_disabled` share:
/// the low-res and the high-res code of the axis and the direction of a wheel click.
fn wheel_axis_codes(axis: LibinputPointerAxis) -> (u16, u16, i32) {
    match axis {
        LibinputPointerAxis::ScrollVertical => (REL_WHEEL, REL_WHEEL_HI_RES, -1),
        LibinputPointerAxis::ScrollHorizontal => (REL_HWHEEL, REL_HWHEEL_HI_RES, 1),
    }
}

fn wheel_axis_params() -> Parameters {
    Parameters::new().named_i32(
        "axis",
        &[
            litest_named_i32!(LibinputPointerAxis::ScrollVertical, "vertical"),
            litest_named_i32!(LibinputPointerAxis::ScrollHorizontal, "horizontal"),
        ],
    )
}

fn wheel_axis_from_param(params: &TestParams) -> LibinputPointerAxis {
    match params.get_i32("axis") {
        0 => LibinputPointerAxis::ScrollVertical,
        1 => LibinputPointerAxis::ScrollHorizontal,
        axis => litest_abort_msg!("Invalid test axis '{}'", axis),
    }
}

#[test]
fn pointer_scroll_wheel_hires_send_only_lores() {
    litest_for_each_device_params(
        LITEST_WHEEL,
        LITEST_TABLET,
        &wheel_axis_params(),
        |dev, params| {
            let li = &dev.libinput;
            let axis = wheel_axis_from_param(params);
            let (lores_code, hires_code, direction) = wheel_axis_codes(axis);

            if dev.which == DeviceType::MouseWheelHiresDisabled {
                return; // LITEST_NOT_APPLICABLE
            }

            if !dev.desc.borrow().has_event_code(EV_REL, lores_code)
                || !dev.desc.borrow().has_event_code(EV_REL, hires_code)
            {
                return; // LITEST_NOT_APPLICABLE
            }

            // Device claims to have HI_RES, but doesn't send events for it. Make sure we handle this correctly.
            litest_drain_events(li);
            litest_with_logcapture(li, |capture| {
                dev.event(EV_REL, lores_code, 1);
                dev.event(EV_SYN, SYN_REPORT, 0);
                litest_dispatch(li);
                test_high_and_low_wheel_events_value(dev, lores_code, direction * 120);

                dev.event(EV_REL, lores_code, -1);
                dev.event(EV_SYN, SYN_REPORT, 0);
                litest_dispatch(li);
                test_high_and_low_wheel_events_value(dev, lores_code, direction * -120);

                dev.event(EV_REL, lores_code, 2);
                dev.event(EV_SYN, SYN_REPORT, 0);
                litest_dispatch(li);
                test_high_and_low_wheel_events_value(dev, lores_code, direction * 240);

                litest_assert_empty_queue(li);

                litest_assert_strv_substring(
                    &capture.bugs(),
                    "only low-resolution events have been received.",
                );
            });
        },
    );
}

#[test]
fn pointer_scroll_wheel_hires_disabled() {
    litest_with_device_params(
        DeviceType::MouseWheelHiresDisabled,
        &wheel_axis_params(),
        |dev, params| {
            let li = &dev.libinput;
            let axis = wheel_axis_from_param(params);
            let (lores_code, hires_code, direction) = wheel_axis_codes(axis);

            litest_drain_events(li);

            litest_log_group!("High-res events on this device should be ignored" => {
                for _ in 0..4 {
                    dev.event(EV_REL, hires_code, 60);
                    dev.event(EV_SYN, SYN_REPORT, 0);
                }
                litest_assert_empty_queue(li);
            });

            litest_log_group!("Only low-res events should be handled" => {
                for _ in 0..4 {
                    dev.event(EV_REL, hires_code, 60);
                    dev.event(EV_REL, lores_code, 1);
                    dev.event(EV_SYN, SYN_REPORT, 0);
                    litest_dispatch(li);

                    litest_drain_events_of_type(li, &[LibinputEventType::PointerAxis]);
                    let ev = libinput_get_event(li).expect("event");
                    let pev = litest_is_axis_event(&ev, LibinputEventType::PointerScrollWheel, axis, None);
                    let v120 = libinput_event_pointer_get_scroll_value_v120(pev, axis) as i32;
                    litest_assert_int_eq!(v120, direction * 120);
                }
                litest_drain_events_of_type(li, &[LibinputEventType::PointerAxis]);
                litest_assert_empty_queue(li);
            });
        },
    );
}

#[test]
fn pointer_scroll_wheel_inhibit_small_deltas() {
    let params = Parameters::new().u32("hires-delta", &[3, 5, 15, 20]);
    litest_for_each_device_params(LITEST_WHEEL, LITEST_TABLET, &params, |dev, params| {
        let li = &dev.libinput;
        let delta = params.get_u32("hires-delta") as i32;

        if !dev.desc.borrow().has_event_code(EV_REL, REL_WHEEL_HI_RES)
            || !dev.desc.borrow().has_event_code(EV_REL, REL_HWHEEL_HI_RES)
        {
            return; // LITEST_NOT_APPLICABLE
        }

        if dev.which == DeviceType::MouseWheelHiresDisabled {
            return; // LITEST_NOT_APPLICABLE
        }

        litest_drain_events(li);

        // A single delta (below the hardcoded threshold 60) is ignored
        dev.event(EV_REL, REL_WHEEL_HI_RES, delta);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        litest_assert_empty_queue(li);

        // Once we get two events in the same direction trigger scroll
        dev.event(EV_REL, REL_WHEEL_HI_RES, delta);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        test_high_and_low_wheel_events_value(dev, REL_WHEEL_HI_RES, -2 * delta);

        // Once the threshold is reached, every scroll deltas are reported
        dev.event(EV_REL, REL_WHEEL_HI_RES, delta);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        test_high_and_low_wheel_events_value(dev, REL_WHEEL_HI_RES, -delta);

        // When the scroll timeout is triggered, ignore small deltas again
        litest_timeout_wheel_scroll(li);

        dev.event(EV_REL, REL_WHEEL_HI_RES, -delta);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        litest_assert_empty_queue(li);

        dev.event(EV_REL, REL_HWHEEL_HI_RES, delta);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn pointer_scroll_wheel_inhibit_small_deltas_reduce_delta() {
    litest_for_each_device(LITEST_WHEEL, LITEST_TABLET, |dev| {
        let li = &dev.libinput;

        if !dev.desc.borrow().has_event_code(EV_REL, REL_WHEEL_HI_RES)
            || !dev.desc.borrow().has_event_code(EV_REL, REL_HWHEEL_HI_RES)
        {
            return; // LITEST_NOT_APPLICABLE
        }

        if dev.which == DeviceType::MouseWheelHiresDisabled {
            return; // LITEST_NOT_APPLICABLE
        }

        litest_drain_events(li);

        // A single delta (below the hardcoded threshold 30) is ignored
        dev.event(EV_REL, REL_WHEEL_HI_RES, 29);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        litest_assert_empty_queue(li);

        // A second smaller delta changes the internal threshold
        dev.event(EV_REL, REL_WHEEL_HI_RES, 5);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        test_high_and_low_wheel_events_value(dev, REL_WHEEL_HI_RES, -34);

        litest_timeout_wheel_scroll(li);

        // Internal threshold is now 5 so two deltas of 5 trigger
        litest_log_group!("Internal threshold is now 5 so two deltas of 5 trigger" => {
            dev.event(EV_REL, REL_WHEEL_HI_RES, 5);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
            litest_assert_empty_queue(li);
            dev.event(EV_REL, REL_WHEEL_HI_RES, 5);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
            test_high_and_low_wheel_events_value(dev, REL_WHEEL_HI_RES, -10);
        });

        litest_timeout_wheel_scroll(li);

        litest_log_group!("Internal threshold is now 5 so one delta of 10 trigger" => {
            dev.event(EV_REL, REL_WHEEL_HI_RES, 10);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
            test_high_and_low_wheel_events_value(dev, REL_WHEEL_HI_RES, -10);
        });
    });
}

#[test]
fn pointer_scroll_wheel_inhibit_dir_change() {
    let params = Parameters::new().u32("hires-delta", &[3, 5, 15, 20]);
    litest_for_each_device_params(LITEST_WHEEL, LITEST_TABLET, &params, |dev, params| {
        let li = &dev.libinput;
        let delta = params.get_u32("hires-delta") as i32;

        if !dev.desc.borrow().has_event_code(EV_REL, REL_WHEEL_HI_RES) {
            return; // LITEST_NOT_APPLICABLE
        }

        if dev.which == DeviceType::MouseWheelHiresDisabled {
            return; // LITEST_NOT_APPLICABLE
        }

        litest_drain_events(li);

        // Scroll one detent and a bit
        dev.event(EV_REL, REL_WHEEL_HI_RES, 120 + delta);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        test_high_and_low_wheel_events_value(dev, REL_WHEEL_HI_RES, -120 - delta);

        // Scroll below the threshold in the oposite direction should be ignored
        dev.event(EV_REL, REL_WHEEL_HI_RES, -delta);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        litest_assert_empty_queue(li);

        // But should be triggered if the scroll continues in the same direction
        dev.event(EV_REL, REL_WHEEL_HI_RES, -2 * delta);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        test_high_and_low_wheel_events_value(dev, REL_WHEEL_HI_RES, 3 * delta);

        // Scroll above the threshold in the same dir should be triggered
        dev.event(EV_REL, REL_WHEEL_HI_RES, 2 * delta);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        test_high_and_low_wheel_events_value(dev, REL_WHEEL_HI_RES, -2 * delta);
    });
}

#[test]
fn pointer_scroll_wheel_no_inhibit_small_deltas_when_virtual() {
    litest_with_device(DeviceType::MouseVirtual, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        // Scroll deltas below the threshold (60) must *not* be ignored
        dev.event(EV_REL, REL_WHEEL_HI_RES, 15);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        test_high_and_low_wheel_events_value(dev, REL_WHEEL_HI_RES, -15);
    });
}

#[test]
fn pointer_scroll_wheel_lenovo_scrollpoint() {
    litest_with_device(DeviceType::LenovoScrollpoint, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        // Lenovo ScrollPoint has a trackstick instead of a wheel, data sent via REL_WHEEL is close to x/y coordinate
        // space.
        dev.event(EV_REL, REL_WHEEL, 30);
        dev.event(EV_SYN, SYN_REPORT, 0);
        dev.event(EV_REL, REL_WHEEL, -60);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        // Hi-res scroll event first, then the legacy lo-res scroll event, twice
        for expected in [-30.0, 60.0] {
            let event = libinput_get_event(li).expect("event");
            litest_assert!(litest_is_high_res_axis_event(&event));
            let ptrev = litest_is_axis_event(
                &event,
                LibinputEventType::PointerScrollContinuous,
                LibinputPointerAxis::ScrollVertical,
                Some(LibinputPointerAxisSource::Continuous),
            );
            let v =
                libinput_event_pointer_get_scroll_value(ptrev, LibinputPointerAxis::ScrollVertical);
            litest_assert_double_eq!(v, expected);
            drop(event);

            let event = libinput_get_event(li).expect("event");
            litest_assert!(!litest_is_high_res_axis_event(&event));
            let ptrev = litest_is_axis_event(
                &event,
                LibinputEventType::PointerScrollContinuous,
                LibinputPointerAxis::ScrollVertical,
                Some(LibinputPointerAxisSource::Continuous),
            );
            let v =
                libinput_event_pointer_get_axis_value(ptrev, LibinputPointerAxis::ScrollVertical);
            litest_assert_double_eq!(v, expected);
            drop(event);
        }
    });
}

#[test]
fn pointer_scroll_natural_defaults() {
    litest_for_each_device(LITEST_WHEEL, LITEST_TABLET, |dev| {
        litest_assert_int_ge!(
            libinput_device_config_scroll_has_natural_scroll(&dev.libinput_device()),
            1
        );
        litest_assert_int_eq!(
            libinput_device_config_scroll_get_natural_scroll_enabled(&dev.libinput_device()),
            0
        );
        litest_assert_int_eq!(
            libinput_device_config_scroll_get_default_natural_scroll_enabled(
                &dev.libinput_device()
            ),
            0
        );
    });
}

#[test]
fn pointer_scroll_natural_defaults_noscroll() {
    litest_for_each_device(LITEST_ANY, LITEST_WHEEL, |dev| {
        if libinput_device_config_scroll_has_natural_scroll(&dev.libinput_device()) != 0 {
            return; // LITEST_NOT_APPLICABLE
        }

        litest_assert_int_eq!(
            libinput_device_config_scroll_get_natural_scroll_enabled(&dev.libinput_device()),
            0
        );
        litest_assert_int_eq!(
            libinput_device_config_scroll_get_default_natural_scroll_enabled(
                &dev.libinput_device()
            ),
            0
        );
    });
}

#[test]
fn pointer_scroll_natural_enable_config() {
    litest_for_each_device(LITEST_WHEEL, LITEST_TABLET, |dev| {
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

/// The `if (libevdev_has_event_code(dev->evdev, EV_REL, REL_WHEEL)) { test_wheel_event(...) ... }` block that
/// `pointer_scroll_wheel`, `pointer_scroll_natural_wheel` and `pointer_scroll_with_rotation` share.
fn test_wheel_events_of_device(dev: &LitestDevice) {
    // make sure we hit at least one of the below two conditions
    litest_assert!(
        dev.desc.borrow().has_event_code(EV_REL, REL_WHEEL)
            || dev.desc.borrow().has_event_code(EV_REL, REL_HWHEEL)
    );

    if dev.desc.borrow().has_event_code(EV_REL, REL_WHEEL) {
        test_wheel_event(dev, REL_WHEEL, -1);
        test_wheel_event(dev, REL_WHEEL, 1);

        test_wheel_event(dev, REL_WHEEL, -5);
        test_wheel_event(dev, REL_WHEEL, 6);
    }

    if dev.desc.borrow().has_event_code(EV_REL, REL_HWHEEL) {
        test_wheel_event(dev, REL_HWHEEL, -1);
        test_wheel_event(dev, REL_HWHEEL, 1);

        test_wheel_event(dev, REL_HWHEEL, -5);
        test_wheel_event(dev, REL_HWHEEL, 6);
    }
}

#[test]
fn pointer_scroll_natural_wheel() {
    litest_for_each_device(LITEST_WHEEL, LITEST_TABLET, |dev| {
        litest_drain_events(&dev.libinput);

        libinput_device_config_scroll_set_natural_scroll_enabled(&dev.libinput_device(), 1);

        test_wheel_events_of_device(dev);
    });
}

#[test]
fn pointer_scroll_has_axis_invalid() {
    litest_for_each_device(LITEST_WHEEL, LITEST_TABLET, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        if !dev.desc.borrow().has_event_code(EV_REL, REL_WHEEL) {
            return; // LITEST_NOT_APPLICABLE
        }

        dev.event(EV_REL, REL_WHEEL, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_dispatch(li);
        let event = libinput_get_event(li).expect("event");
        let pev = litest_is_axis_event(
            &event,
            LibinputEventType::PointerScrollWheel,
            LibinputPointerAxis::ScrollVertical,
            None,
        );

        // PORT: the out-of-range axis values cannot be spelled as the Rust enum, so they go through the raw-integer entry point.
        litest_assert_int_eq!(libinput_event_pointer_has_axis_raw(pev, -1), 0);
        litest_assert_int_eq!(libinput_event_pointer_has_axis_raw(pev, 2), 0);
        litest_assert_int_eq!(libinput_event_pointer_has_axis_raw(pev, 3), 0);
        litest_assert_int_eq!(libinput_event_pointer_has_axis_raw(pev, 0xffff), 0);
        drop(event);
    });
}

#[test]
fn pointer_scroll_with_rotation() {
    let params = Parameters::new().double(
        "angle",
        &[
            0.0, 20.0, 40.0, 60.0, 80.0, 100.0, 120.0, 140.0, 160.0, 180.0, 200.0, 220.0, 240.0,
            260.0, 280.0, 300.0, 320.0, 340.0,
        ],
    );
    litest_for_each_device_params(LITEST_WHEEL, LITEST_TABLET, &params, |dev, params| {
        let li = &dev.libinput;
        let angle = params.get_double("angle");

        litest_drain_events(li);
        libinput_device_config_rotation_set_angle(&dev.libinput_device(), angle as u32);

        test_wheel_events_of_device(dev);
    });
}

#[test]
fn pointer_no_calibration() {
    litest_for_each_device(
        LITEST_ANY,
        LITEST_TOUCH | LITEST_SINGLE_TOUCH | LITEST_ABSOLUTE | LITEST_PROTOCOL_A | LITEST_TABLET,
        |dev| {
            let d = &dev.libinput_device();
            let mut calibration = [0.0f32; 6];

            let rc = libinput_device_config_calibration_has_matrix(d);
            litest_assert_int_eq!(rc, 0);
            let rc = libinput_device_config_calibration_get_matrix(d, &mut calibration);
            litest_assert_int_eq!(rc, 0);
            let rc = libinput_device_config_calibration_get_default_matrix(d, &mut calibration);
            litest_assert_int_eq!(rc, 0);

            let status = libinput_device_config_calibration_set_matrix(d, &calibration);
            litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);
        },
    );
}

#[test]
fn pointer_left_handed_defaults() {
    litest_for_each_device(LITEST_BUTTON, LITEST_ANY, |dev| {
        let d = &dev.libinput_device();

        {
            let desc = dev.desc.borrow();
            if desc.get_id_vendor() as u32 == VENDOR_ID_APPLE
                && desc.get_id_product() as u32 == PRODUCT_ID_APPLE_APPLETOUCH
            {
                return; // LITEST_NOT_APPLICABLE
            }
        }

        let rc = libinput_device_config_left_handed_is_available(d);
        litest_assert_int_ne!(rc, 0);

        let rc = libinput_device_config_left_handed_get(d);
        litest_assert_int_eq!(rc, 0);

        let rc = libinput_device_config_left_handed_get_default(d);
        litest_assert_int_eq!(rc, 0);
    });
}

#[test]
fn pointer_left_handed() {
    litest_for_each_device(LITEST_RELATIVE | LITEST_BUTTON, LITEST_ANY, |dev| {
        let d = &dev.libinput_device();
        let li = &dev.libinput;

        let status = libinput_device_config_left_handed_set(d, 1);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        litest_drain_events(li);
        dev.button_click_debounced(li, BTN_LEFT, true);
        dev.button_click_debounced(li, BTN_LEFT, false);

        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Released);

        dev.button_click_debounced(li, BTN_RIGHT, true);
        dev.button_click_debounced(li, BTN_RIGHT, false);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);

        if libinput_device_pointer_has_button(d, u32::from(BTN_MIDDLE)) != 0 {
            dev.button_click_debounced(li, BTN_MIDDLE, true);
            dev.button_click_debounced(li, BTN_MIDDLE, false);
            litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Pressed);
            litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Released);
        }
    });
}

#[test]
fn pointer_left_handed_during_click() {
    litest_for_each_device(LITEST_RELATIVE | LITEST_BUTTON, LITEST_ANY, |dev| {
        let d = &dev.libinput_device();
        let li = &dev.libinput;

        litest_drain_events(li);
        dev.button_click_debounced(li, BTN_LEFT, true);
        litest_dispatch(li);

        // Change while button is down, expect correct release event
        let status = libinput_device_config_left_handed_set(d, 1);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        dev.button_click_debounced(li, BTN_LEFT, false);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
    });
}

#[test]
fn pointer_left_handed_during_click_multiple_buttons() {
    litest_for_each_device(LITEST_RELATIVE | LITEST_BUTTON, LITEST_ANY, |dev| {
        let d = &dev.libinput_device();
        let li = &dev.libinput;

        if libinput_device_pointer_has_button(d, u32::from(BTN_MIDDLE)) == 0 {
            return; // LITEST_NOT_APPLICABLE
        }

        litest_disable_middleemu(dev);

        litest_drain_events(li);
        dev.button_click_debounced(li, BTN_LEFT, true);
        litest_dispatch(li);

        let status = libinput_device_config_left_handed_set(d, 1);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        // No left-handed until all buttons were down
        dev.button_click_debounced(li, BTN_RIGHT, true);
        dev.button_click_debounced(li, BTN_RIGHT, false);
        dev.button_click_debounced(li, BTN_LEFT, false);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Released);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
    });
}

#[test]
fn pointer_left_handed_disable_with_button_down() {
    let li = litest_create_context();
    let dev = litest_add_device(&li, DeviceType::Mouse);

    let status = libinput_device_config_left_handed_set(&dev.libinput_device(), 1);
    litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

    litest_drain_events(&li);
    dev.button_click_debounced(&li, BTN_LEFT, true);
    litest_dispatch(&li);
    litest_assert_button_event(&li, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);

    litest_device_destroy(dev);
    litest_dispatch(&li);

    litest_assert_button_event(&li, u32::from(BTN_RIGHT), LibinputButtonState::Released);

    let event = libinput_get_event(&li).expect("event");
    litest_assert_event_type(&event, LibinputEventType::DeviceRemoved);
    litest_assert_empty_queue(&li);
    drop(event);
}

#[test]
fn pointer_scroll_button() {
    litest_for_each_device(LITEST_RELATIVE | LITEST_BUTTON, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        // Make left button switch to scrolling mode
        libinput_device_config_scroll_set_method(
            &dev.libinput_device(),
            LibinputConfigScrollMethod::OnButtonDown,
        );
        libinput_device_config_scroll_set_button(&dev.libinput_device(), u32::from(BTN_LEFT));

        litest_drain_events(li);

        dev.button_scroll(BTN_LEFT, 1.0, 6.0);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollContinuous,
            LibinputPointerAxis::ScrollVertical,
            6,
        );
        dev.button_scroll(BTN_LEFT, 1.0, -7.0);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollContinuous,
            LibinputPointerAxis::ScrollVertical,
            -7,
        );
        dev.button_scroll(BTN_LEFT, 8.0, 1.0);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollContinuous,
            LibinputPointerAxis::ScrollHorizontal,
            8,
        );
        dev.button_scroll(BTN_LEFT, -9.0, 1.0);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollContinuous,
            LibinputPointerAxis::ScrollHorizontal,
            -9,
        );

        // scroll smaller than the threshold should not generate axis events
        dev.button_scroll(BTN_LEFT, 1.0, 1.0);

        dev.button_scroll(BTN_LEFT, 0.0, 0.0);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
        litest_assert_empty_queue(li);

        // Restore default scroll behavior
        libinput_device_config_scroll_set_method(
            &dev.libinput_device(),
            libinput_device_config_scroll_get_default_method(&dev.libinput_device()),
        );
        libinput_device_config_scroll_set_button(
            &dev.libinput_device(),
            libinput_device_config_scroll_get_default_button(&dev.libinput_device()),
        );
    });
}

fn pointer_scroll_button_noscroll_body(dev: &LitestDevice) {
    let device = &dev.libinput_device();

    let methods = libinput_device_config_scroll_get_method(device) as u32;
    litest_assert_int_eq!(
        methods & LibinputConfigScrollMethod::OnButtonDown as u32,
        0u32
    );
    let button = libinput_device_config_scroll_get_button(device);
    litest_assert_int_eq!(button, 0u32);
    let button = libinput_device_config_scroll_get_default_button(device);
    litest_assert_int_eq!(button, 0u32);

    let status =
        libinput_device_config_scroll_set_method(device, LibinputConfigScrollMethod::OnButtonDown);
    litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);
    let status = libinput_device_config_scroll_set_button(device, u32::from(BTN_LEFT));
    litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);
}

#[test]
fn pointer_scroll_button_noscroll() {
    litest_for_each_device(
        LITEST_ABSOLUTE | LITEST_BUTTON,
        LITEST_RELATIVE,
        pointer_scroll_button_noscroll_body,
    );
    litest_for_each_device(
        LITEST_ANY,
        LITEST_RELATIVE | LITEST_BUTTON,
        pointer_scroll_button_noscroll_body,
    );
}

#[test]
fn pointer_scroll_button_no_event_before_timeout() {
    litest_for_each_device(LITEST_RELATIVE | LITEST_BUTTON, LITEST_ANY, |device| {
        let li = &device.libinput;

        if libinput_device_pointer_has_button(&device.libinput_device(), u32::from(BTN_MIDDLE)) == 0
        {
            return; // LITEST_NOT_APPLICABLE
        }

        litest_disable_middleemu(device);
        disable_button_scrolling(device);

        libinput_device_config_scroll_set_method(
            &device.libinput_device(),
            LibinputConfigScrollMethod::OnButtonDown,
        );
        libinput_device_config_scroll_set_button(&device.libinput_device(), u32::from(BTN_LEFT));
        litest_drain_events(li);

        device.button_click_debounced(li, BTN_LEFT, true);
        litest_assert_empty_queue(li);

        for _ in 0..10 {
            device.event(EV_REL, REL_Y, 1);
            device.event(EV_SYN, SYN_REPORT, 0);
        }
        litest_assert_empty_queue(li);

        litest_timeout_buttonscroll(li);
        device.button_click_debounced(li, BTN_LEFT, false);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn pointer_scroll_button_middle_emulation() {
    litest_for_each_device(LITEST_RELATIVE | LITEST_BUTTON, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();
        let li = &dev.libinput;

        let status = libinput_device_config_middle_emulation_set_enabled(
            device,
            LibinputConfigMiddleEmulationState::Enabled,
        );

        if status == LibinputConfigStatus::Unsupported {
            return; // LITEST_NOT_APPLICABLE
        }

        let status = libinput_device_config_scroll_set_method(
            device,
            LibinputConfigScrollMethod::OnButtonDown,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        let status = libinput_device_config_scroll_set_button(device, u32::from(BTN_MIDDLE));
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        litest_drain_events(li);

        dev.button_click(BTN_LEFT, true);
        dev.button_click(BTN_RIGHT, true);
        litest_timeout_buttonscroll(li);

        for _ in 0..10 {
            dev.event(EV_REL, REL_Y, -1);
            dev.event(EV_SYN, SYN_REPORT, 0);
        }

        litest_dispatch(li);

        dev.button_click(BTN_LEFT, false);
        dev.button_click(BTN_RIGHT, false);
        litest_dispatch(li);

        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollContinuous,
            LibinputPointerAxis::ScrollVertical,
            -1,
        );
        litest_assert_empty_queue(li);

        // Restore default scroll behavior
        libinput_device_config_scroll_set_method(
            &dev.libinput_device(),
            libinput_device_config_scroll_get_default_method(&dev.libinput_device()),
        );
        libinput_device_config_scroll_set_button(
            &dev.libinput_device(),
            libinput_device_config_scroll_get_default_button(&dev.libinput_device()),
        );
    });
}

#[test]
fn pointer_scroll_button_device_remove_while_down() {
    let li = litest_create_context();

    let dev = litest_add_device(&li, DeviceType::Mouse);
    libinput_device_config_scroll_set_method(
        &dev.libinput_device(),
        LibinputConfigScrollMethod::OnButtonDown,
    );
    libinput_device_config_scroll_set_button(&dev.libinput_device(), u32::from(BTN_LEFT));
    litest_drain_events(&li);

    dev.event(EV_KEY, BTN_LEFT, 1);
    dev.event(EV_SYN, SYN_REPORT, 0);
    litest_dispatch(&li);

    // delete the device  while the timer is still active
    litest_device_destroy(dev);
    litest_dispatch(&li);
}

fn litest_enable_scroll_button_lock(dev: &LitestDevice, button: u16) {
    let device = &dev.libinput_device();

    let status =
        libinput_device_config_scroll_set_method(device, LibinputConfigScrollMethod::OnButtonDown);
    litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

    let status = libinput_device_config_scroll_set_button(device, u32::from(button));
    litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

    let status = libinput_device_config_scroll_set_button_lock(
        device,
        LibinputConfigScrollButtonLockState::Enabled,
    );
    litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
}

/// Ten relative motion frames with `REL_X` 1 and `REL_Y` 6, as the scroll lock tests send them.
fn send_motion_x1_y6(dev: &LitestDevice) {
    for _ in 0..10 {
        dev.event(EV_REL, REL_X, 1);
        dev.event(EV_REL, REL_Y, 6);
        dev.event(EV_SYN, SYN_REPORT, 0);
    }
}

#[test]
fn pointer_scroll_button_lock() {
    litest_for_each_device(LITEST_RELATIVE | LITEST_BUTTON, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_enable_scroll_button_lock(dev, BTN_LEFT);
        litest_disable_middleemu(dev);

        litest_drain_events(li);

        dev.button_click_debounced(li, BTN_LEFT, true);
        dev.button_click_debounced(li, BTN_LEFT, false);

        litest_assert_empty_queue(li);

        litest_timeout_buttonscroll(li);

        send_motion_x1_y6(dev);

        litest_dispatch(li);

        dev.button_click_debounced(li, BTN_LEFT, true);
        dev.button_click_debounced(li, BTN_LEFT, false);
        litest_dispatch(li);

        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollContinuous,
            LibinputPointerAxis::ScrollVertical,
            6,
        );

        litest_assert_empty_queue(li);

        // back to motion
        send_motion_x1_y6(dev);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn pointer_scroll_button_lock_defaults() {
    litest_for_each_device(LITEST_RELATIVE | LITEST_BUTTON, LITEST_ANY, |dev| {
        let state = libinput_device_config_scroll_get_button_lock(&dev.libinput_device());
        litest_assert_enum_eq!(state, LibinputConfigScrollButtonLockState::Disabled);
        let state = libinput_device_config_scroll_get_default_button_lock(&dev.libinput_device());
        litest_assert_enum_eq!(state, LibinputConfigScrollButtonLockState::Disabled);
    });
}

#[test]
fn pointer_scroll_button_lock_config() {
    litest_for_each_device(LITEST_RELATIVE | LITEST_BUTTON, LITEST_ANY, |dev| {
        let state = libinput_device_config_scroll_get_button_lock(&dev.libinput_device());
        litest_assert_enum_eq!(state, LibinputConfigScrollButtonLockState::Disabled);
        let state = libinput_device_config_scroll_get_default_button_lock(&dev.libinput_device());
        litest_assert_enum_eq!(state, LibinputConfigScrollButtonLockState::Disabled);

        let status = libinput_device_config_scroll_set_button_lock(
            &dev.libinput_device(),
            LibinputConfigScrollButtonLockState::Disabled,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        let state = libinput_device_config_scroll_get_button_lock(&dev.libinput_device());
        litest_assert_enum_eq!(state, LibinputConfigScrollButtonLockState::Disabled);

        let status = libinput_device_config_scroll_set_button_lock(
            &dev.libinput_device(),
            LibinputConfigScrollButtonLockState::Enabled,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        let state = libinput_device_config_scroll_get_button_lock(&dev.libinput_device());
        litest_assert_enum_eq!(state, LibinputConfigScrollButtonLockState::Enabled);

        // PORT: ENABLED + 1 is not a variant of the Rust enum, so it goes through the raw-integer entry point.
        let status = libinput_device_config_scroll_set_button_lock_raw(
            &dev.libinput_device(),
            LibinputConfigScrollButtonLockState::Enabled as u32 + 1,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
    });
}

#[test]
fn pointer_scroll_button_lock_enable_while_down() {
    litest_for_each_device(LITEST_RELATIVE | LITEST_BUTTON, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_disable_middleemu(dev);
        litest_drain_events(li);

        dev.button_click_debounced(li, BTN_LEFT, true);

        // Enable lock while button is down
        litest_enable_scroll_button_lock(dev, BTN_LEFT);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_empty_queue(li);

        dev.button_click_debounced(li, BTN_LEFT, false);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
        litest_assert_empty_queue(li);

        send_motion_x1_y6(dev);

        // no scrolling yet
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        // but on the next button press we scroll lock
        dev.button_click_debounced(li, BTN_LEFT, true);
        dev.button_click_debounced(li, BTN_LEFT, false);
        litest_timeout_buttonscroll(li);

        send_motion_x1_y6(dev);

        dev.button_click_debounced(li, BTN_LEFT, true);
        dev.button_click_debounced(li, BTN_LEFT, false);

        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollContinuous,
            LibinputPointerAxis::ScrollVertical,
            6,
        );

        litest_assert_empty_queue(li);

        // back to motion
        send_motion_x1_y6(dev);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn pointer_scroll_button_lock_enable_while_down_just_lock() {
    litest_for_each_device(LITEST_RELATIVE | LITEST_BUTTON, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_disable_middleemu(dev);
        litest_drain_events(li);

        // switch method first, but enable lock when we already have a button down
        libinput_device_config_scroll_set_method(
            &dev.libinput_device(),
            LibinputConfigScrollMethod::OnButtonDown,
        );
        libinput_device_config_scroll_set_button(&dev.libinput_device(), u32::from(BTN_LEFT));

        dev.button_click_debounced(li, BTN_LEFT, true);
        libinput_device_config_scroll_set_button_lock(
            &dev.libinput_device(),
            LibinputConfigScrollButtonLockState::Enabled,
        );

        dev.button_click_debounced(li, BTN_LEFT, false);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
        litest_assert_empty_queue(li);

        send_motion_x1_y6(dev);

        // no scrolling yet
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        // but on the next button press we scroll lock
        dev.button_click_debounced(li, BTN_LEFT, true);
        dev.button_click_debounced(li, BTN_LEFT, false);
        litest_timeout_buttonscroll(li);

        send_motion_x1_y6(dev);

        dev.button_click_debounced(li, BTN_LEFT, true);
        dev.button_click_debounced(li, BTN_LEFT, false);

        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollContinuous,
            LibinputPointerAxis::ScrollVertical,
            6,
        );

        litest_assert_empty_queue(li);

        // back to motion
        send_motion_x1_y6(dev);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn pointer_scroll_button_lock_otherbutton() {
    litest_for_each_device(LITEST_RELATIVE | LITEST_BUTTON, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_disable_middleemu(dev);
        litest_drain_events(li);

        litest_enable_scroll_button_lock(dev, BTN_LEFT);

        dev.button_click_debounced(li, BTN_LEFT, true);
        dev.button_click_debounced(li, BTN_LEFT, false);
        litest_assert_empty_queue(li);
        litest_timeout_buttonscroll(li);

        // other button passes on normally
        dev.button_click_debounced(li, BTN_RIGHT, true);
        dev.button_click_debounced(li, BTN_RIGHT, false);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Released);
        litest_assert_empty_queue(li);

        send_motion_x1_y6(dev);
        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollContinuous);

        // other button passes on normally
        dev.button_click_debounced(li, BTN_RIGHT, true);
        dev.button_click_debounced(li, BTN_RIGHT, false);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Released);

        // stop scroll lock
        dev.button_click_debounced(li, BTN_LEFT, true);
        dev.button_click_debounced(li, BTN_LEFT, false);
        litest_assert_only_axis_events(li, LibinputEventType::PointerScrollContinuous);

        // other button passes on normally
        dev.button_click_debounced(li, BTN_RIGHT, true);
        dev.button_click_debounced(li, BTN_RIGHT, false);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Released);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn pointer_scroll_button_lock_enable_while_otherbutton_down() {
    litest_for_each_device(LITEST_RELATIVE | LITEST_BUTTON, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_disable_middleemu(dev);
        litest_drain_events(li);

        dev.button_click_debounced(li, BTN_RIGHT, true);
        litest_timeout_middlebutton(li);
        litest_drain_events(li);

        // Enable lock while button is down
        litest_enable_scroll_button_lock(dev, BTN_LEFT);

        // We only enable once we go to a neutral state so this still counts as normal button event
        for _ in 0..2 {
            dev.button_click_debounced(li, BTN_LEFT, true);
            dev.button_click_debounced(li, BTN_LEFT, false);
            litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
            litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);

            send_motion_x1_y6(dev);
            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
        }

        dev.button_click_debounced(li, BTN_RIGHT, false);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Released);
        litest_assert_empty_queue(li);

        // now we should trigger it
        dev.button_click_debounced(li, BTN_LEFT, true);
        dev.button_click_debounced(li, BTN_LEFT, false);
        litest_timeout_buttonscroll(li);
        litest_assert_empty_queue(li);

        send_motion_x1_y6(dev);

        dev.button_click_debounced(li, BTN_LEFT, true);
        dev.button_click_debounced(li, BTN_LEFT, false);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollContinuous,
            LibinputPointerAxis::ScrollVertical,
            6,
        );
        litest_assert_empty_queue(li);

        // back to motion
        send_motion_x1_y6(dev);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

// enum mb_buttonorder
const LLRR: i32 = 0; // left down, left up, r down, r up
const LRLR: i32 = 1; // left down, right down, left up, right up
const LRRL: i32 = 2;
const RRLL: i32 = 3;
const RLRL: i32 = 4;
const RLLR: i32 = 5;

#[test]
fn pointer_scroll_button_lock_middlebutton() {
    let params = Parameters::new().named_i32(
        "buttonorder",
        &[
            litest_named_i32!(LLRR),
            litest_named_i32!(LRLR),
            litest_named_i32!(LRRL),
            litest_named_i32!(RRLL),
            litest_named_i32!(RLRL),
            litest_named_i32!(RLLR),
        ],
    );
    litest_for_each_device_params(
        LITEST_RELATIVE | LITEST_BUTTON,
        LITEST_ANY,
        &params,
        |dev, params| {
            let li = &dev.libinput;
            let buttonorder = params.get_i32("buttonorder");

            if libinput_device_config_middle_emulation_is_available(&dev.libinput_device()) == 0 {
                return; // LITEST_NOT_APPLICABLE
            }

            litest_enable_middleemu(dev);

            litest_enable_scroll_button_lock(dev, BTN_LEFT);
            litest_drain_events(li);

            // We expect scroll lock to work only where left and right are never held down simultaneously. Everywhere else
            // we expect middle button instead.
            let order: [(u16, bool); 4] = match buttonorder {
                LLRR => [
                    (BTN_LEFT, true),
                    (BTN_LEFT, false),
                    (BTN_RIGHT, true),
                    (BTN_RIGHT, false),
                ],
                LRLR => [
                    (BTN_LEFT, true),
                    (BTN_RIGHT, true),
                    (BTN_LEFT, false),
                    (BTN_RIGHT, false),
                ],
                LRRL => [
                    (BTN_LEFT, true),
                    (BTN_RIGHT, true),
                    (BTN_RIGHT, false),
                    (BTN_LEFT, false),
                ],
                RRLL => [
                    (BTN_RIGHT, true),
                    (BTN_RIGHT, false),
                    (BTN_LEFT, true),
                    (BTN_LEFT, false),
                ],
                RLRL => [
                    (BTN_RIGHT, true),
                    (BTN_LEFT, true),
                    (BTN_RIGHT, false),
                    (BTN_LEFT, false),
                ],
                RLLR => [
                    (BTN_RIGHT, true),
                    (BTN_LEFT, true),
                    (BTN_LEFT, false),
                    (BTN_RIGHT, false),
                ],
                _ => panic!("abort"),
            };
            for (button, is_press) in order {
                dev.button_click_debounced(li, button, is_press);
            }

            litest_timeout_middlebutton(li);
            litest_timeout_buttonscroll(li);

            // motion events are the same for all of them
            send_motion_x1_y6(dev);

            litest_dispatch(li);

            if matches!(buttonorder, LLRR | RRLL) {
                dev.button_click_debounced(li, BTN_LEFT, true);
                dev.button_click_debounced(li, BTN_LEFT, false);
            }

            litest_dispatch(li);

            match buttonorder {
                LLRR | RRLL => {
                    litest_assert_button_event(
                        li,
                        u32::from(BTN_RIGHT),
                        LibinputButtonState::Pressed,
                    );
                    litest_assert_button_event(
                        li,
                        u32::from(BTN_RIGHT),
                        LibinputButtonState::Released,
                    );
                    litest_assert_scroll(
                        li,
                        LibinputEventType::PointerScrollContinuous,
                        LibinputPointerAxis::ScrollVertical,
                        6,
                    );
                    litest_assert_empty_queue(li);
                }
                LRLR | LRRL | RLRL | RLLR => {
                    litest_assert_button_event(
                        li,
                        u32::from(BTN_MIDDLE),
                        LibinputButtonState::Pressed,
                    );
                    litest_assert_button_event(
                        li,
                        u32::from(BTN_MIDDLE),
                        LibinputButtonState::Released,
                    );
                    litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
                }
                _ => panic!("abort"),
            }
        },
    );
}

#[test]
fn pointer_scroll_button_lock_doubleclick_nomove() {
    litest_for_each_device(LITEST_RELATIVE | LITEST_BUTTON, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_disable_middleemu(dev);
        litest_enable_scroll_button_lock(dev, BTN_LEFT);
        litest_drain_events(li);

        // double click without move in between counts as single click
        dev.button_click_debounced(li, BTN_LEFT, true);
        dev.button_click_debounced(li, BTN_LEFT, false);
        litest_assert_empty_queue(li);
        dev.button_click_debounced(li, BTN_LEFT, true);
        dev.button_click_debounced(li, BTN_LEFT, false);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
        litest_assert_empty_queue(li);

        // But a non-scroll button it should work normally
        dev.button_click_debounced(li, BTN_RIGHT, true);
        dev.button_click_debounced(li, BTN_RIGHT, false);
        dev.button_click_debounced(li, BTN_RIGHT, true);
        dev.button_click_debounced(li, BTN_RIGHT, false);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Released);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Released);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn pointer_scroll_nowheel_defaults() {
    litest_for_each_device(LITEST_RELATIVE | LITEST_BUTTON, LITEST_WHEEL, |dev| {
        let device = &dev.libinput_device();

        // button scrolling is only enabled if there is a middle button present
        let expected = if libinput_device_pointer_has_button(device, u32::from(BTN_MIDDLE)) != 0
            && dev.which != DeviceType::LenovoScrollpoint
        {
            LibinputConfigScrollMethod::OnButtonDown
        } else {
            LibinputConfigScrollMethod::NoScroll
        };

        let method = libinput_device_config_scroll_get_method(device);
        litest_assert_int_eq!(method as u32, expected as u32);

        let method = libinput_device_config_scroll_get_default_method(device);
        litest_assert_int_eq!(method as u32, expected as u32);

        if method == LibinputConfigScrollMethod::OnButtonDown {
            let button = libinput_device_config_scroll_get_button(device);
            litest_assert_int_eq!(button, u32::from(BTN_MIDDLE));
            let button = libinput_device_config_scroll_get_default_button(device);
            litest_assert_int_eq!(button, u32::from(BTN_MIDDLE));
        }
    });
}

#[test]
fn pointer_scroll_defaults_logitech_marble() {
    litest_with_device(DeviceType::LogitechTrackball, |dev| {
        let device = &dev.libinput_device();

        let method = libinput_device_config_scroll_get_method(device);
        litest_assert_enum_eq!(method, LibinputConfigScrollMethod::NoScroll);
        let method = libinput_device_config_scroll_get_default_method(device);
        litest_assert_enum_eq!(method, LibinputConfigScrollMethod::NoScroll);

        let button = libinput_device_config_scroll_get_button(device);
        litest_assert_int_eq!(button, u32::from(BTN_SIDE));
    });
}

#[test]
fn pointer_accel_defaults() {
    litest_for_each_device(LITEST_RELATIVE, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        litest_assert!(libinput_device_config_accel_is_available(device) != 0);
        litest_assert_double_eq!(libinput_device_config_accel_get_default_speed(device), 0.0);
        litest_assert_double_eq!(libinput_device_config_accel_get_speed(device), 0.0);

        let mut speed = -2.0;
        while speed < -1.0 {
            let status = libinput_device_config_accel_set_speed(device, speed);
            litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
            litest_assert_double_eq!(libinput_device_config_accel_get_speed(device), 0.0);
            speed += 0.2;
        }

        let mut speed = -1.0;
        while speed <= 1.0 {
            let status = libinput_device_config_accel_set_speed(device, speed);
            litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
            litest_assert_double_eq!(libinput_device_config_accel_get_speed(device), speed);
            speed += 0.2;
        }

        let mut speed = 1.2;
        while speed <= 2.0 {
            let status = libinput_device_config_accel_set_speed(device, speed);
            litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
            litest_assert_double_eq!(libinput_device_config_accel_get_speed(device), 1.0);
            speed += 0.2;
        }
    });
}

#[test]
fn pointer_accel_invalid() {
    litest_for_each_device(LITEST_RELATIVE, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        litest_assert!(libinput_device_config_accel_is_available(device) != 0);

        let status = libinput_device_config_accel_set_speed(device, f64::NAN);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
        let status = libinput_device_config_accel_set_speed(device, f64::INFINITY);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
    });
}

#[test]
fn pointer_accel_defaults_absolute() {
    litest_for_each_device(LITEST_ABSOLUTE, LITEST_RELATIVE, |dev| {
        let device = &dev.libinput_device();

        litest_assert!(libinput_device_config_accel_is_available(device) == 0);
        litest_assert_double_eq!(libinput_device_config_accel_get_default_speed(device), 0.0);
        litest_assert_double_eq!(libinput_device_config_accel_get_speed(device), 0.0);

        let mut speed = -2.0;
        while speed <= 2.0 {
            let status = libinput_device_config_accel_set_speed(device, speed);
            if (-1.0..=1.0).contains(&speed) {
                litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);
            } else {
                litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
            }
            litest_assert_double_eq!(libinput_device_config_accel_get_speed(device), 0.0);
            speed += 0.2;
        }
    });
}

#[test]
fn pointer_accel_defaults_absolute_relative() {
    litest_for_each_device(LITEST_ABSOLUTE | LITEST_RELATIVE, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        litest_assert!(libinput_device_config_accel_is_available(device) != 0);
        litest_assert_double_eq!(libinput_device_config_accel_get_default_speed(device), 0.0);
        litest_assert_double_eq!(libinput_device_config_accel_get_speed(device), 0.0);
    });
}

#[test]
fn pointer_accel_direction_change() {
    litest_for_each_device(LITEST_RELATIVE, LITEST_POINTINGSTICK, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        for _ in 0..10 {
            dev.event(EV_REL, REL_X, -1);
            dev.event(EV_SYN, SYN_REPORT, 0);
        }
        dev.event(EV_REL, REL_X, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        let mut event = libinput_get_event(li).expect("event");
        loop {
            let pev = libinput_event_get_pointer_event(&event).expect("pointer event");

            let delta = libinput_event_pointer_get_dx(pev);
            litest_assert_double_le!(delta, 0.0);
            drop(event);
            event = libinput_get_event(li).expect("event");
            if libinput_next_event_type(li) == LibinputEventType::None {
                break;
            }
        }

        let pev = libinput_event_get_pointer_event(&event).expect("pointer event");
        let delta = libinput_event_pointer_get_dx(pev);
        litest_assert_double_gt!(delta, 0.0);
    });
}

fn pointer_accel_profile_defaults_body(dev: &LitestDevice) {
    let device = &dev.libinput_device();

    litest_assert!(libinput_device_config_accel_is_available(device) != 0);

    let profile = libinput_device_config_accel_get_default_profile(device);
    litest_assert_enum_eq!(profile, LibinputConfigAccelProfile::Adaptive);

    let profile = libinput_device_config_accel_get_profile(device);
    litest_assert_enum_eq!(profile, LibinputConfigAccelProfile::Adaptive);

    let profiles = libinput_device_config_accel_get_profiles(device);
    litest_assert!(profiles & LibinputConfigAccelProfile::Adaptive as u32 != 0);
    litest_assert!(profiles & LibinputConfigAccelProfile::Flat as u32 != 0);
    litest_assert!(profiles & LibinputConfigAccelProfile::Custom as u32 != 0);

    let status = libinput_device_config_accel_set_profile(device, LibinputConfigAccelProfile::Flat);
    litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
    let profile = libinput_device_config_accel_get_profile(device);
    litest_assert_enum_eq!(profile, LibinputConfigAccelProfile::Flat);

    let profile = libinput_device_config_accel_get_default_profile(device);
    litest_assert_enum_eq!(profile, LibinputConfigAccelProfile::Adaptive);

    let status =
        libinput_device_config_accel_set_profile(device, LibinputConfigAccelProfile::Adaptive);
    litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
    let profile = libinput_device_config_accel_get_profile(device);
    litest_assert_enum_eq!(profile, LibinputConfigAccelProfile::Adaptive);

    let status =
        libinput_device_config_accel_set_profile(device, LibinputConfigAccelProfile::Custom);
    litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
    let profile = libinput_device_config_accel_get_profile(device);
    litest_assert_enum_eq!(profile, LibinputConfigAccelProfile::Custom);
}

#[test]
fn pointer_accel_profile_defaults() {
    litest_for_each_device(
        LITEST_RELATIVE,
        LITEST_TOUCHPAD,
        pointer_accel_profile_defaults_body,
    );
    litest_for_each_device(
        LITEST_TOUCHPAD,
        LITEST_ANY,
        pointer_accel_profile_defaults_body,
    );
}

#[test]
fn pointer_accel_config_reset_to_defaults() {
    litest_for_each_device(LITEST_RELATIVE, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();
        let default_speed = libinput_device_config_accel_get_default_speed(device);

        // There are no settings for these profiles to toggle, so we expect it to simply reset to defaults
        let profiles = [
            LibinputConfigAccelProfile::Adaptive,
            LibinputConfigAccelProfile::Flat,
        ];

        for _profile in profiles {
            litest_assert_enum_eq!(
                libinput_device_config_accel_set_speed(device, 1.0),
                LibinputConfigStatus::Success
            );

            litest_assert_double_eq!(libinput_device_config_accel_get_speed(device), 1.0);

            let config =
                libinput_config_accel_create(LibinputConfigAccelProfile::Adaptive).expect("config");
            litest_assert_enum_eq!(
                libinput_device_config_accel_apply(device, &config),
                LibinputConfigStatus::Success
            );
            litest_assert_double_eq!(
                libinput_device_config_accel_get_speed(device),
                default_speed
            );
            libinput_config_accel_destroy(config);
        }
    });
}

#[test]
fn pointer_accel_config() {
    let valid = LibinputConfigStatus::Success;
    let invalid = LibinputConfigStatus::Invalid;
    let accel_types = [
        LibinputConfigAccelType::Fallback,
        LibinputConfigAccelType::Motion,
        LibinputConfigAccelType::Scroll,
    ];
    let tests: [(f64, [f64; 4], LibinputConfigStatus); 8] = [
        (0.5, [1.0, 2.0, 2.5, 2.6], valid),
        (0.003, [0.1, 0.3, 0.4, 0.45], valid),
        (2.7, [1.0, 3.0, 4.5, 4.5], valid),
        (0.0, [1.0, 2.0, 2.5, 2.6], invalid),
        (-1.0, [1.0, 2.0, 2.5, 2.6], invalid),
        (1e10, [1.0, 2.0, 2.5, 2.6], invalid),
        (1.0, [1.0, 2.0, -2.5, 2.6], invalid),
        (1.0, [1.0, 2.0, 1e10, 2.6], invalid),
    ];

    litest_for_each_device(LITEST_RELATIVE, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        litest_assert!(libinput_device_config_accel_is_available(device) != 0);

        let config_custom_default =
            libinput_config_accel_create(LibinputConfigAccelProfile::Custom).expect("config");
        let mut config_custom_changed =
            libinput_config_accel_create(LibinputConfigAccelProfile::Custom).expect("config");

        for (step, points, expected_status) in &tests {
            for accel_type in accel_types {
                let status = libinput_config_accel_set_points(
                    &mut config_custom_changed,
                    accel_type,
                    *step,
                    points,
                );
                litest_assert_int_eq!(status as i32, *expected_status as i32);

                let status = libinput_device_config_accel_apply(device, &config_custom_changed);
                litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
                let profile = libinput_device_config_accel_get_profile(device);
                litest_assert_enum_eq!(profile, LibinputConfigAccelProfile::Custom);

                let status = libinput_device_config_accel_apply(device, &config_custom_default);
                litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
                let profile = libinput_device_config_accel_get_profile(device);
                litest_assert_enum_eq!(profile, LibinputConfigAccelProfile::Custom);
            }
        }

        libinput_config_accel_destroy(config_custom_default);
        libinput_config_accel_destroy(config_custom_changed);
    });
}

#[test]
fn pointer_accel_profile_invalid() {
    litest_for_each_device(LITEST_RELATIVE, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        litest_assert!(libinput_device_config_accel_is_available(device) != 0);

        let status =
            libinput_device_config_accel_set_profile(device, LibinputConfigAccelProfile::None);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);

        // PORT: ADAPTIVE + 1, ADAPTIVE | FLAT and CUSTOM | FLAT are not variants of the Rust enum, so they go through
        // PORT: the raw-integer entry point.
        let status = libinput_device_config_accel_set_profile_raw(
            device,
            LibinputConfigAccelProfile::Adaptive as u32 + 1,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);

        let status = libinput_device_config_accel_set_profile_raw(
            device,
            LibinputConfigAccelProfile::Adaptive as u32 | LibinputConfigAccelProfile::Flat as u32,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);

        let status = libinput_device_config_accel_set_profile_raw(
            device,
            LibinputConfigAccelProfile::Custom as u32 | LibinputConfigAccelProfile::Flat as u32,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
    });
}

#[test]
fn pointer_accel_profile_noaccel() {
    litest_for_each_device(
        LITEST_ANY,
        LITEST_TOUCHPAD | LITEST_RELATIVE | LITEST_TABLET,
        |dev| {
            let device = &dev.libinput_device();

            litest_assert!(libinput_device_config_accel_is_available(device) == 0);

            let profile = libinput_device_config_accel_get_default_profile(device);
            litest_assert_enum_eq!(profile, LibinputConfigAccelProfile::None);

            let profile = libinput_device_config_accel_get_profile(device);
            litest_assert_enum_eq!(profile, LibinputConfigAccelProfile::None);

            let status =
                libinput_device_config_accel_set_profile(device, LibinputConfigAccelProfile::None);
            litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);

            // PORT: ADAPTIVE + 1 and ADAPTIVE | FLAT are not variants of the Rust enum, so they go through the raw-integer
            // PORT: entry point.
            let status = libinput_device_config_accel_set_profile_raw(
                device,
                LibinputConfigAccelProfile::Adaptive as u32 + 1,
            );
            litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);

            let status = libinput_device_config_accel_set_profile_raw(
                device,
                LibinputConfigAccelProfile::Adaptive as u32
                    | LibinputConfigAccelProfile::Flat as u32,
            );
            litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
        },
    );
}

#[test]
fn pointer_accel_profile_flat_motion_relative() {
    litest_for_each_device(LITEST_RELATIVE, LITEST_TOUCHPAD, |dev| {
        let device = &dev.libinput_device();

        libinput_device_config_accel_set_profile(device, LibinputConfigAccelProfile::Flat);
        litest_drain_events(&dev.libinput);

        test_relative_event(dev, 1.0, 0.0);
        test_relative_event(dev, 1.0, 1.0);
        test_relative_event(dev, 1.0, -1.0);
        test_relative_event(dev, 0.0, 1.0);

        test_relative_event(dev, -1.0, 0.0);
        test_relative_event(dev, -1.0, 1.0);
        test_relative_event(dev, -1.0, -1.0);
        test_relative_event(dev, 0.0, -1.0);
    });
}

/// The button orders of the middle button emulation tests: press, press, release, release.
const MIDDLEBUTTON_ORDERS: [[u16; 4]; 4] = [
    [BTN_LEFT, BTN_RIGHT, BTN_LEFT, BTN_RIGHT],
    [BTN_LEFT, BTN_RIGHT, BTN_RIGHT, BTN_LEFT],
    [BTN_RIGHT, BTN_LEFT, BTN_LEFT, BTN_RIGHT],
    [BTN_RIGHT, BTN_LEFT, BTN_RIGHT, BTN_LEFT],
];

#[test]
fn middlebutton() {
    litest_for_each_device(LITEST_BUTTON, LITEST_CLICKPAD, |device| {
        let li = &device.libinput;

        disable_button_scrolling(device);

        let status = libinput_device_config_middle_emulation_set_enabled(
            &device.libinput_device(),
            LibinputConfigMiddleEmulationState::Enabled,
        );
        if status == LibinputConfigStatus::Unsupported {
            return; // LITEST_NOT_APPLICABLE
        }

        litest_drain_events(li);

        for btn in &MIDDLEBUTTON_ORDERS {
            device.button_click_debounced(li, btn[0], true);
            device.button_click_debounced(li, btn[1], true);

            litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Pressed);
            litest_assert_empty_queue(li);

            device.button_click_debounced(li, btn[2], false);
            device.button_click_debounced(li, btn[3], false);
            litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Released);
            litest_assert_empty_queue(li);
        }
    });
}

#[test]
fn middlebutton_nostart_while_down() {
    litest_for_each_device(LITEST_BUTTON, LITEST_CLICKPAD, |device| {
        let li = &device.libinput;

        if libinput_device_pointer_has_button(&device.libinput_device(), u32::from(BTN_MIDDLE)) == 0
        {
            return; // LITEST_NOT_APPLICABLE
        }

        disable_button_scrolling(device);

        let status = libinput_device_config_middle_emulation_set_enabled(
            &device.libinput_device(),
            LibinputConfigMiddleEmulationState::Enabled,
        );
        if status == LibinputConfigStatus::Unsupported {
            return; // LITEST_NOT_APPLICABLE
        }

        device.button_click_debounced(li, BTN_MIDDLE, true);
        litest_drain_events(li);

        for btn in &MIDDLEBUTTON_ORDERS {
            device.button_click_debounced(li, btn[0], true);
            litest_assert_button_event(li, u32::from(btn[0]), LibinputButtonState::Pressed);
            device.button_click_debounced(li, btn[1], true);
            litest_assert_button_event(li, u32::from(btn[1]), LibinputButtonState::Pressed);

            litest_assert_empty_queue(li);

            device.button_click_debounced(li, btn[2], false);
            litest_assert_button_event(li, u32::from(btn[2]), LibinputButtonState::Released);
            device.button_click_debounced(li, btn[3], false);
            litest_assert_button_event(li, u32::from(btn[3]), LibinputButtonState::Released);
            litest_assert_empty_queue(li);
        }

        device.button_click_debounced(li, BTN_MIDDLE, false);
        litest_drain_events(li);
    });
}

#[test]
fn middlebutton_timeout() {
    litest_for_each_device(LITEST_BUTTON, LITEST_CLICKPAD, |device| {
        let li = &device.libinput;

        disable_button_scrolling(device);

        let status = libinput_device_config_middle_emulation_set_enabled(
            &device.libinput_device(),
            LibinputConfigMiddleEmulationState::Enabled,
        );
        if status == LibinputConfigStatus::Unsupported {
            return; // LITEST_NOT_APPLICABLE
        }

        for button in BTN_LEFT..=BTN_RIGHT {
            litest_drain_events(li);
            device.button_click_debounced(li, button, true);
            litest_assert_empty_queue(li);
            litest_timeout_middlebutton(li);

            litest_assert_button_event(li, u32::from(button), LibinputButtonState::Pressed);

            device.button_click_debounced(li, button, false);
            litest_assert_button_event(li, u32::from(button), LibinputButtonState::Released);
            litest_assert_empty_queue(li);
        }
    });
}

#[test]
fn middlebutton_doubleclick() {
    litest_for_each_device(LITEST_BUTTON, LITEST_CLICKPAD, |device| {
        let li = &device.libinput;

        disable_button_scrolling(device);

        let status = libinput_device_config_middle_emulation_set_enabled(
            &device.libinput_device(),
            LibinputConfigMiddleEmulationState::Enabled,
        );
        if status == LibinputConfigStatus::Unsupported {
            return; // LITEST_NOT_APPLICABLE
        }

        litest_drain_events(li);

        for btn in &MIDDLEBUTTON_ORDERS {
            device.button_click_debounced(li, btn[0], true);
            device.button_click_debounced(li, btn[1], true);
            litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Pressed);
            litest_assert_empty_queue(li);

            device.button_click_debounced(li, btn[2], false);
            device.button_click_debounced(li, btn[2], true);
            litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Released);
            litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Pressed);
            device.button_click_debounced(li, btn[3], false);

            litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Released);
            litest_assert_empty_queue(li);
        }
    });
}

#[test]
fn middlebutton_middleclick() {
    litest_for_each_device(LITEST_BUTTON, LITEST_CLICKPAD, |device| {
        let li = &device.libinput;

        disable_button_scrolling(device);

        if libinput_device_pointer_has_button(&device.libinput_device(), u32::from(BTN_MIDDLE)) == 0
        {
            return; // LITEST_NOT_APPLICABLE
        }

        let status = libinput_device_config_middle_emulation_set_enabled(
            &device.libinput_device(),
            LibinputConfigMiddleEmulationState::Enabled,
        );
        if status == LibinputConfigStatus::Unsupported {
            return; // LITEST_NOT_APPLICABLE
        }

        // one button down, then middle -> release buttons
        for button in BTN_LEFT..=BTN_RIGHT {
            // release button before middle
            litest_drain_events(li);
            device.button_click_debounced(li, button, true);
            device.button_click_debounced(li, BTN_MIDDLE, true);
            litest_assert_button_event(li, u32::from(button), LibinputButtonState::Pressed);
            litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Pressed);
            litest_assert_empty_queue(li);
            device.button_click_debounced(li, button, false);
            litest_assert_button_event(li, u32::from(button), LibinputButtonState::Released);
            device.button_click_debounced(li, BTN_MIDDLE, false);
            litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Released);
            litest_assert_empty_queue(li);

            // release middle before button
            device.button_click_debounced(li, button, true);
            device.button_click_debounced(li, BTN_MIDDLE, true);
            litest_assert_button_event(li, u32::from(button), LibinputButtonState::Pressed);
            litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Pressed);
            litest_assert_empty_queue(li);
            device.button_click_debounced(li, BTN_MIDDLE, false);
            litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Released);
            device.button_click_debounced(li, button, false);
            litest_assert_button_event(li, u32::from(button), LibinputButtonState::Released);
            litest_assert_empty_queue(li);
        }
    });
}

#[test]
fn middlebutton_middleclick_during() {
    litest_for_each_device(LITEST_BUTTON, LITEST_CLICKPAD, |device| {
        let li = &device.libinput;

        disable_button_scrolling(device);

        if libinput_device_pointer_has_button(&device.libinput_device(), u32::from(BTN_MIDDLE)) == 0
        {
            return; // LITEST_NOT_APPLICABLE
        }

        let status = libinput_device_config_middle_emulation_set_enabled(
            &device.libinput_device(),
            LibinputConfigMiddleEmulationState::Enabled,
        );
        if status == LibinputConfigStatus::Unsupported {
            return; // LITEST_NOT_APPLICABLE
        }

        litest_drain_events(li);

        // trigger emulation, then real middle
        for button in BTN_LEFT..=BTN_RIGHT {
            device.button_click_debounced(li, BTN_LEFT, true);
            device.button_click_debounced(li, BTN_RIGHT, true);

            litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Pressed);

            device.button_click_debounced(li, BTN_MIDDLE, true);
            litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Released);
            litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Pressed);

            litest_assert_empty_queue(li);

            // middle still down, release left/right
            device.button_click_debounced(li, button, false);
            litest_assert_empty_queue(li);
            device.button_click_debounced(li, button, true);
            litest_assert_button_event(li, u32::from(button), LibinputButtonState::Pressed);
            litest_assert_empty_queue(li);

            // release both
            device.button_click_debounced(li, BTN_LEFT, false);
            device.button_click_debounced(li, BTN_RIGHT, false);
            litest_assert_button_event(li, u32::from(button), LibinputButtonState::Released);
            litest_assert_empty_queue(li);

            device.button_click_debounced(li, BTN_MIDDLE, false);
            litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Released);
            litest_assert_empty_queue(li);
        }
    });
}

#[test]
fn middlebutton_default_enabled() {
    litest_for_each_device(
        LITEST_BUTTON,
        LITEST_TOUCHPAD | LITEST_POINTINGSTICK,
        |dev| {
            let device = &dev.libinput_device();

            if libinput_device_pointer_has_button(device, u32::from(BTN_MIDDLE)) == 0 {
                return; // LITEST_NOT_APPLICABLE
            }

            let available = libinput_device_config_middle_emulation_is_available(device);
            litest_assert!(available != 0);

            let state = libinput_device_config_middle_emulation_get_enabled(device);
            litest_assert_enum_eq!(state, LibinputConfigMiddleEmulationState::Disabled);

            let state = libinput_device_config_middle_emulation_get_default_enabled(device);
            litest_assert_enum_eq!(state, LibinputConfigMiddleEmulationState::Disabled);

            let status = libinput_device_config_middle_emulation_set_enabled(
                device,
                LibinputConfigMiddleEmulationState::Enabled,
            );
            litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

            let status = libinput_device_config_middle_emulation_set_enabled(
                device,
                LibinputConfigMiddleEmulationState::Disabled,
            );
            litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

            // PORT: the state 3 is not a variant of the Rust enum, so it goes through the raw-integer entry point.
            let status = libinput_device_config_middle_emulation_set_enabled_raw(device, 3);
            litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
        },
    );
}

#[test]
fn middlebutton_default_clickpad() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        let available = libinput_device_config_middle_emulation_is_available(device);
        litest_assert!(available != 0);

        let state = libinput_device_config_middle_emulation_get_enabled(device);
        litest_assert_enum_eq!(state, LibinputConfigMiddleEmulationState::Disabled);
        let state = libinput_device_config_middle_emulation_get_default_enabled(device);
        litest_assert_enum_eq!(state, LibinputConfigMiddleEmulationState::Disabled);

        let status = libinput_device_config_middle_emulation_set_enabled(
            device,
            LibinputConfigMiddleEmulationState::Enabled,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        let status = libinput_device_config_middle_emulation_set_enabled(
            device,
            LibinputConfigMiddleEmulationState::Disabled,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        // PORT: the state 3 is not a variant of the Rust enum, so it goes through the raw-integer entry point.
        let status = libinput_device_config_middle_emulation_set_enabled_raw(device, 3);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
    });
}

#[test]
fn middlebutton_default_touchpad() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_CLICKPAD, |dev| {
        let device = &dev.libinput_device();
        let name = libinput_device_get_name(device);

        if name == "litest AlpsPS/2 ALPS GlidePoint"
            || name == "litest AlpsPS/2 ALPS DualPoint TouchPad"
        {
            return; // LITEST_NOT_APPLICABLE
        }

        let available = libinput_device_config_middle_emulation_is_available(device);
        litest_assert!(available == 0);

        if libinput_device_pointer_has_button(device, u32::from(BTN_MIDDLE)) != 0 {
            return; // LITEST_NOT_APPLICABLE
        }

        let state = libinput_device_config_middle_emulation_get_enabled(device);
        litest_assert_enum_eq!(state, LibinputConfigMiddleEmulationState::Disabled);
        let state = libinput_device_config_middle_emulation_get_default_enabled(device);
        litest_assert_enum_eq!(state, LibinputConfigMiddleEmulationState::Disabled);
    });
}

#[test]
fn middlebutton_default_alps() {
    litest_with_device(DeviceType::AlpsSemiMt, |dev| {
        let device = &dev.libinput_device();

        let available = libinput_device_config_middle_emulation_is_available(device);
        litest_assert!(available != 0);

        let state = libinput_device_config_middle_emulation_get_enabled(device);
        litest_assert_enum_eq!(state, LibinputConfigMiddleEmulationState::Enabled);
        let state = libinput_device_config_middle_emulation_get_default_enabled(device);
        litest_assert_enum_eq!(state, LibinputConfigMiddleEmulationState::Enabled);
    });
}

#[test]
fn middlebutton_default_disabled() {
    litest_for_each_device(LITEST_ANY, LITEST_BUTTON, |dev| {
        let device = &dev.libinput_device();

        let available = libinput_device_config_middle_emulation_is_available(device);
        litest_assert!(available == 0);
        let state = libinput_device_config_middle_emulation_get_enabled(device);
        litest_assert_enum_eq!(state, LibinputConfigMiddleEmulationState::Disabled);
        let state = libinput_device_config_middle_emulation_get_default_enabled(device);
        litest_assert_enum_eq!(state, LibinputConfigMiddleEmulationState::Disabled);
        let status = libinput_device_config_middle_emulation_set_enabled(
            device,
            LibinputConfigMiddleEmulationState::Disabled,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        let status = libinput_device_config_middle_emulation_set_enabled(
            device,
            LibinputConfigMiddleEmulationState::Enabled,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);
    });
}

#[test]
fn middlebutton_button_scrolling() {
    litest_for_each_device(LITEST_RELATIVE | LITEST_BUTTON, LITEST_CLICKPAD, |dev| {
        let device = &dev.libinput_device();
        let li = &dev.libinput;

        let status = libinput_device_config_middle_emulation_set_enabled(
            device,
            LibinputConfigMiddleEmulationState::Enabled,
        );
        if status == LibinputConfigStatus::Unsupported {
            return; // LITEST_NOT_APPLICABLE
        }

        let status = libinput_device_config_scroll_set_method(
            device,
            LibinputConfigScrollMethod::OnButtonDown,
        );
        if status == LibinputConfigStatus::Unsupported {
            return; // LITEST_NOT_APPLICABLE
        }

        let status = libinput_device_config_scroll_set_button(device, u32::from(BTN_LEFT));
        if status == LibinputConfigStatus::Unsupported {
            return; // LITEST_NOT_APPLICABLE
        }

        litest_drain_events(li);

        dev.event(EV_KEY, BTN_LEFT, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        // middle emulation discards
        litest_assert_empty_queue(li);

        litest_timeout_middlebutton(li);

        // scroll discards
        litest_assert_empty_queue(li);
        litest_timeout_buttonscroll(li);

        for _ in 0..10 {
            dev.event(EV_REL, REL_Y, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
        }

        let mut ev = libinput_get_event(li);
        while let Some(event) = ev {
            let pev = litest_is_axis_event(
                &event,
                LibinputEventType::PointerScrollContinuous,
                LibinputPointerAxis::ScrollVertical,
                Some(LibinputPointerAxisSource::Continuous),
            );
            litest_assert_double_gt!(
                litest_event_pointer_get_value(pev, LibinputPointerAxis::ScrollVertical),
                0.0
            );
            drop(event);
            ev = libinput_get_event(li);
        }

        dev.event(EV_KEY, BTN_LEFT, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        litest_assert_axis_end_sequence(
            li,
            LibinputEventType::PointerScrollContinuous,
            LibinputPointerAxis::ScrollVertical,
            LibinputPointerAxisSource::Continuous,
        );

        // no button release
        litest_assert_empty_queue(li);
    });
}

#[test]
fn middlebutton_button_scrolling_middle() {
    litest_for_each_device(LITEST_RELATIVE | LITEST_BUTTON, LITEST_CLICKPAD, |dev| {
        let device = &dev.libinput_device();
        let li = &dev.libinput;

        let status = libinput_device_config_middle_emulation_set_enabled(
            device,
            LibinputConfigMiddleEmulationState::Enabled,
        );
        if status == LibinputConfigStatus::Unsupported {
            return; // LITEST_NOT_APPLICABLE
        }

        let status = libinput_device_config_scroll_set_method(
            device,
            LibinputConfigScrollMethod::OnButtonDown,
        );
        if status == LibinputConfigStatus::Unsupported {
            return; // LITEST_NOT_APPLICABLE
        }

        let status = libinput_device_config_scroll_set_button(device, u32::from(BTN_LEFT));
        if status == LibinputConfigStatus::Unsupported {
            return; // LITEST_NOT_APPLICABLE
        }

        litest_drain_events(li);

        // button scrolling should not stop middle emulation

        dev.event(EV_KEY, BTN_LEFT, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        dev.event(EV_KEY, BTN_RIGHT, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Pressed);

        dev.event(EV_KEY, BTN_LEFT, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        dev.event(EV_KEY, BTN_RIGHT, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Released);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn middlebutton_device_remove_while_down() {
    litest_for_each_device(LITEST_BUTTON, LITEST_CLICKPAD, |dev| {
        let device = &dev.libinput_device();
        let li = &dev.libinput;

        libinput_device_config_scroll_set_method(device, LibinputConfigScrollMethod::NoScroll);
        let status = libinput_device_config_middle_emulation_set_enabled(
            device,
            LibinputConfigMiddleEmulationState::Enabled,
        );
        if status == LibinputConfigStatus::Unsupported {
            return; // LITEST_NOT_APPLICABLE
        }

        litest_drain_events(li);

        dev.event(EV_KEY, BTN_LEFT, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        dev.event(EV_KEY, BTN_RIGHT, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Pressed);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn middlebutton_device_remove_while_one_is_down() {
    litest_for_each_device(LITEST_BUTTON, LITEST_CLICKPAD, |dev| {
        let device = &dev.libinput_device();
        let li = &dev.libinput;

        libinput_device_config_scroll_set_method(device, LibinputConfigScrollMethod::NoScroll);
        let status = libinput_device_config_middle_emulation_set_enabled(
            device,
            LibinputConfigMiddleEmulationState::Enabled,
        );
        if status == LibinputConfigStatus::Unsupported {
            return; // LITEST_NOT_APPLICABLE
        }

        litest_drain_events(li);

        dev.event(EV_KEY, BTN_RIGHT, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn pointer_time_usec() {
    litest_for_each_device(LITEST_RELATIVE, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        dev.event(EV_REL, REL_X, 1);
        dev.event(EV_REL, REL_Y, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_wait_for_event(li);

        let event = libinput_get_event(li).expect("event");
        let ptrev = litest_is_motion_event(&event);

        let time_usec = libinput_event_pointer_get_time_usec(ptrev);
        litest_assert_int_eq!(
            libinput_event_pointer_get_time(ptrev),
            (time_usec / 1000) as u32
        );

        drop(event);
        litest_drain_events(li);
    });
}

fn debounce_button_params() -> Parameters {
    Parameters::new().named_i32(
        "button",
        &[
            litest_named_i32!(BTN_LEFT),
            litest_named_i32!(BTN_RIGHT),
            litest_named_i32!(BTN_MIDDLE),
            litest_named_i32!(BTN_SIDE),
            litest_named_i32!(BTN_EXTRA),
            litest_named_i32!(BTN_FORWARD),
            litest_named_i32!(BTN_BACK),
            litest_named_i32!(BTN_TASK),
        ],
    )
}

/// The events of one frame that sets `button` to `value`.
fn button_frame(dev: &LitestDevice, button: u16, value: i32) {
    dev.event(EV_KEY, button, value);
    dev.event(EV_SYN, SYN_REPORT, 0);
}

#[test]
fn debounce_bounce() {
    litest_for_each_device_params(
        LITEST_BUTTON,
        LITEST_TOUCHPAD | LITEST_NO_DEBOUNCE,
        &debounce_button_params(),
        |dev, params| {
            let li = &dev.libinput;
            let button = params.get_i32("button") as u16;

            if libinput_device_pointer_has_button(&dev.libinput_device(), u32::from(button)) == 0 {
                return; // LITEST_NOT_APPLICABLE
            }

            litest_disable_middleemu(dev);
            disable_button_scrolling(dev);
            litest_drain_events(li);

            button_frame(dev, button, 1);
            button_frame(dev, button, 0);
            button_frame(dev, button, 1);
            litest_timeout_debounce(li);

            litest_assert_button_event(li, u32::from(button), LibinputButtonState::Pressed);
            litest_assert_empty_queue(li);

            button_frame(dev, button, 0);
            button_frame(dev, button, 1);
            button_frame(dev, button, 0);
            litest_timeout_debounce(li);

            litest_assert_button_event(li, u32::from(button), LibinputButtonState::Released);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn debounce_bounce_high_delay() {
    litest_for_each_device_params(
        LITEST_BUTTON,
        LITEST_TOUCHPAD | LITEST_NO_DEBOUNCE,
        &debounce_button_params(),
        |dev, params| {
            let li = &dev.libinput;
            let button = params.get_i32("button") as u16;

            if libinput_device_pointer_has_button(&dev.libinput_device(), u32::from(button)) == 0 {
                return; // LITEST_NOT_APPLICABLE
            }

            litest_disable_middleemu(dev);
            disable_button_scrolling(dev);
            litest_drain_events(li);

            // Debouncing timeout is 25ms after a button down or up. Make sure we go over 25ms for the total bouncing
            // duration, but stay under 25ms for each single event.
            button_frame(dev, button, 1);
            litest_dispatch(li);
            msleep(15);
            button_frame(dev, button, 0);
            litest_dispatch(li);
            msleep(15);
            button_frame(dev, button, 1);
            litest_timeout_debounce(li);

            litest_assert_button_event(li, u32::from(button), LibinputButtonState::Pressed);
            litest_assert_empty_queue(li);

            button_frame(dev, button, 0);
            litest_dispatch(li);
            msleep(15);
            button_frame(dev, button, 1);
            litest_dispatch(li);
            msleep(15);
            button_frame(dev, button, 0);
            litest_timeout_debounce(li);

            litest_assert_button_event(li, u32::from(button), LibinputButtonState::Released);

            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn debounce_bounce_check_immediate() {
    litest_for_each_device(LITEST_BUTTON, LITEST_TOUCHPAD | LITEST_NO_DEBOUNCE, |dev| {
        let li = &dev.libinput;

        litest_disable_middleemu(dev);
        disable_button_scrolling(dev);
        litest_drain_events(li);

        // Press must be sent without delay
        button_frame(dev, BTN_LEFT, 1);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_timeout_debounce(li);
        litest_assert_empty_queue(li);

        // held down & past timeout, we expect releases to be immediate

        button_frame(dev, BTN_LEFT, 0);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);

        litest_timeout_debounce(li);
        litest_assert_empty_queue(li);
    });
}

/// Triggers the event sequence that initializes the spurious debouncing behavior
fn debounce_trigger_spurious(dev: &LitestDevice, li: &Libinput) {
    button_frame(dev, BTN_LEFT, 1);
    litest_timeout_debounce(li);

    litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);

    button_frame(dev, BTN_LEFT, 0);
    litest_dispatch(li);
    button_frame(dev, BTN_LEFT, 1);

    litest_timeout_debounce(li);

    litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
    litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);

    // gets filtered now
    button_frame(dev, BTN_LEFT, 0);
    litest_timeout_debounce(li);
    litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
    litest_assert_empty_queue(li);
}

#[test]
fn debounce_spurious() {
    litest_for_each_device_params(
        LITEST_BUTTON,
        LITEST_TOUCHPAD | LITEST_NO_DEBOUNCE,
        &debounce_button_params(),
        |dev, params| {
            let li = &dev.libinput;
            let button = params.get_i32("button") as u16;

            if libinput_device_pointer_has_button(&dev.libinput_device(), u32::from(button)) == 0 {
                return; // LITEST_NOT_APPLICABLE
            }

            litest_disable_middleemu(dev);
            disable_button_scrolling(dev);
            litest_drain_events(li);

            debounce_trigger_spurious(dev, li);

            for _ in 0..3 {
                button_frame(dev, button, 1);
                litest_timeout_debounce(li);

                // Not all devices can disable middle button emulation, time out on middle button here to make sure the
                // initial button press event was flushed.
                litest_timeout_middlebutton(li);

                litest_assert_button_event(li, u32::from(button), LibinputButtonState::Pressed);

                // bouncy bouncy bouncy
                button_frame(dev, button, 0);
                button_frame(dev, button, 1);
                litest_assert_empty_queue(li);

                button_frame(dev, button, 0);
                litest_timeout_debounce(li);
                litest_assert_button_event(li, u32::from(button), LibinputButtonState::Released);

                litest_assert_empty_queue(li);
            }
        },
    );
}

#[test]
fn debounce_spurious_multibounce() {
    litest_for_each_device(LITEST_BUTTON, LITEST_TOUCHPAD | LITEST_NO_DEBOUNCE, |dev| {
        let li = &dev.libinput;

        litest_disable_middleemu(dev);
        litest_drain_events(li);

        debounce_trigger_spurious(dev, li);
        litest_drain_events(li);

        // Let's assume our button has ventricular fibrilation and sends a lot of clicks. Debouncing is now enabled,
        // ventricular fibrillation should cause one button down for the first press and one release for the last
        // release.

        button_frame(dev, BTN_LEFT, 1);
        litest_timeout_debounce(li);

        // Not all devices can disable middle button emulation, time out on middle button here to make sure the
        // initial button press event was flushed.
        litest_timeout_middlebutton(li);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);

        for value in [0, 1, 0, 1, 0, 1, 0] {
            button_frame(dev, BTN_LEFT, value);
        }

        litest_assert_empty_queue(li);
        litest_timeout_debounce(li);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn debounce_spurious_trigger_high_delay() {
    litest_for_each_device(LITEST_BUTTON, LITEST_TOUCHPAD | LITEST_NO_DEBOUNCE, |dev| {
        let li = &dev.libinput;

        litest_disable_middleemu(dev);
        litest_drain_events(li);

        button_frame(dev, BTN_LEFT, 1);
        litest_timeout_debounce(li);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);

        // Spurious timeout is 12ms after a button down or up. Make sure we go over 12ms for the total bouncing
        // duration, but stay under 12ms for each single event.
        button_frame(dev, BTN_LEFT, 0);
        litest_dispatch(li);
        msleep(5);
        button_frame(dev, BTN_LEFT, 1);
        litest_dispatch(li);
        msleep(5);
        button_frame(dev, BTN_LEFT, 0);
        litest_dispatch(li);
        msleep(5);
        button_frame(dev, BTN_LEFT, 1);
        litest_dispatch(li);

        litest_timeout_debounce(li);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);

        // gets filtered now
        button_frame(dev, BTN_LEFT, 0);
        litest_dispatch(li);
        button_frame(dev, BTN_LEFT, 1);
        litest_timeout_debounce(li);
        litest_assert_empty_queue(li);

        button_frame(dev, BTN_LEFT, 0);
        litest_timeout_debounce(li);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn debounce_spurious_dont_enable_on_otherbutton() {
    litest_for_each_device(LITEST_BUTTON, LITEST_TOUCHPAD | LITEST_NO_DEBOUNCE, |dev| {
        let device = &dev.libinput_device();
        let li = &dev.libinput;

        if libinput_device_config_middle_emulation_is_available(device) == 0 {
            return; // LITEST_NOT_APPLICABLE
        }

        litest_disable_middleemu(dev);
        disable_button_scrolling(dev);
        litest_drain_events(li);

        // Don't trigger spurious debouncing on otherbutton events
        button_frame(dev, BTN_LEFT, 1);
        litest_timeout_debounce(li);

        button_frame(dev, BTN_LEFT, 0);
        button_frame(dev, BTN_RIGHT, 1);
        button_frame(dev, BTN_LEFT, 1);
        button_frame(dev, BTN_LEFT, 0);
        button_frame(dev, BTN_RIGHT, 0);

        litest_dispatch(li);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);

        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Released);

        litest_assert_empty_queue(li);

        // Expect release to be immediate
        button_frame(dev, BTN_LEFT, 1);
        litest_timeout_debounce(li);

        button_frame(dev, BTN_LEFT, 0);
        litest_dispatch(li);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
    });
}

#[test]
fn debounce_spurious_cancel_debounce_otherbutton() {
    litest_for_each_device(LITEST_BUTTON, LITEST_TOUCHPAD | LITEST_NO_DEBOUNCE, |dev| {
        let device = &dev.libinput_device();
        let li = &dev.libinput;

        if libinput_device_config_middle_emulation_is_available(device) == 0 {
            return; // LITEST_NOT_APPLICABLE
        }

        litest_disable_middleemu(dev);
        disable_button_scrolling(dev);
        litest_drain_events(li);

        debounce_trigger_spurious(dev, li);

        button_frame(dev, BTN_LEFT, 1);
        litest_timeout_debounce(li);

        // spurious debouncing is on but the release should get flushed by the other button
        button_frame(dev, BTN_LEFT, 0);
        button_frame(dev, BTN_RIGHT, 1);
        button_frame(dev, BTN_LEFT, 1);
        button_frame(dev, BTN_LEFT, 0);
        button_frame(dev, BTN_RIGHT, 0);

        litest_dispatch(li);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);

        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Released);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn debounce_spurious_switch_to_otherbutton() {
    litest_for_each_device(LITEST_BUTTON, LITEST_TOUCHPAD | LITEST_NO_DEBOUNCE, |dev| {
        let device = &dev.libinput_device();
        let li = &dev.libinput;

        if libinput_device_config_middle_emulation_is_available(device) == 0 {
            return; // LITEST_NOT_APPLICABLE
        }

        litest_drain_events(li);
        debounce_trigger_spurious(dev, li);

        button_frame(dev, BTN_LEFT, 1);
        litest_timeout_debounce(li);

        button_frame(dev, BTN_LEFT, 0);
        // release is now held back, other button should flush the release
        button_frame(dev, BTN_RIGHT, 1);
        button_frame(dev, BTN_RIGHT, 0);

        // bouncing right button triggers debounce
        button_frame(dev, BTN_RIGHT, 1);
        button_frame(dev, BTN_RIGHT, 0);

        litest_dispatch(li);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);

        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Released);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn debounce_remove_device_button_up() {
    let li = litest_create_context();

    let dev = litest_add_device(&li, DeviceType::Mouse);
    litest_drain_events(&li);

    button_frame(&dev, BTN_LEFT, 1);
    button_frame(&dev, BTN_LEFT, 0);
    litest_dispatch(&li);

    // delete the device  while the timer is still active
    litest_device_destroy(dev);

    litest_timeout_debounce(&li);
}

#[test]
fn debounce_remove_device_button_down() {
    let li = litest_create_context();

    let dev = litest_add_device(&li, DeviceType::Mouse);
    litest_drain_events(&li);

    button_frame(&dev, BTN_LEFT, 1);
    litest_dispatch(&li);

    // delete the device the timer is still active
    litest_device_destroy(dev);

    litest_timeout_debounce(&li);
}
