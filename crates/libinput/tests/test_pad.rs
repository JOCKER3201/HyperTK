// Ported from libinput 1.31.3 (MIT):
//   test/test-pad.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: libwacom is read from its data files (the `libwacom` module). The upstream bodies that are compiled only
// PORT: with `HAVE_LIBWACOM` (pad_num_buttons_libwacom, pad_button_libwacom, pad_left_handed_*, ...) run where those
// PORT: files are installed and are skipped, with a message, where they are not; the `#ifndef HAVE_LIBWACOM` ones
// PORT: (pad_button_intuos, pad_button_bamboo) are skipped (they return at once) where the files are installed, as
// PORT: upstream's are empty with libwacom.

mod support;

use hypertk_evdev::*;
use hypertk_libinput::libinput::*;
use hypertk_libinput::libinput_private::LibinputTabletPadModeGroup;
use support::*;

fn next(li: &hypertk_libinput::libinput_private::Libinput) -> Box<LibinputEvent> {
    libinput_get_event(li).expect("an event is queued")
}

fn has_code(dev: &LitestDevice, type_: u16, code: u16) -> bool {
    dev.desc.borrow().has_event_code(type_, code)
}

#[test]
fn pad_cap() {
    litest_for_each_device(LITEST_TABLET_PAD, LITEST_ANY, |dev| {
        assert!(
            libinput_device_has_capability(
                &dev.libinput_device(),
                LibinputDeviceCapability::TabletPad
            ) != 0
        );
    });
}

#[test]
fn pad_no_cap() {
    litest_for_each_device(LITEST_ANY, LITEST_TABLET_PAD, |dev| {
        assert!(
            libinput_device_has_capability(
                &dev.libinput_device(),
                LibinputDeviceCapability::TabletPad
            ) == 0
        );
    });
}

#[test]
fn pad_time() {
    litest_for_each_device(LITEST_TABLET_PAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        litest_drain_events(li);

        let Some(code) = (BTN_0..BTN_DIGI).find(|&c| has_code(dev, EV_KEY, c)) else {
            return;
        };
        dev.button_click(code, true);
        dev.button_click(code, false);
        litest_dispatch(li);

        let ev = next(li);
        litest_assert_event_type(&ev, LibinputEventType::TabletPadButton);
        let pev = libinput_event_get_tablet_pad_event(&ev).unwrap();
        let time = libinput_event_tablet_pad_get_time(pev);
        let time_usec = libinput_event_tablet_pad_get_time_usec(pev);
        assert!(time != 0);
        assert_eq!(u64::from(time), time_usec / 1000);
        drop(ev);
        litest_drain_events(li);

        msleep(10);
        dev.button_click(code, true);
        dev.button_click(code, false);
        litest_dispatch(li);

        let ev = next(li);
        litest_assert_event_type(&ev, LibinputEventType::TabletPadButton);
        let pev = libinput_event_get_tablet_pad_event(&ev).unwrap();
        let oldtime = time;
        let time = libinput_event_tablet_pad_get_time(pev);
        let time_usec = libinput_event_tablet_pad_get_time_usec(pev);
        assert!(time > oldtime);
        assert!(time != 0);
        assert_eq!(u64::from(time), time_usec / 1000);
    });
}

#[test]
fn pad_num_buttons() {
    litest_for_each_device(LITEST_TABLET_PAD, LITEST_ANY, |dev| {
        // BTN_STYLUS is set for compatibility reasons but not actually hooked up
        let nbuttons = (BTN_0..KEY_OK)
            .filter(|&c| c != BTN_STYLUS && has_code(dev, EV_KEY, c))
            .count();
        assert_eq!(
            libinput_device_tablet_pad_get_num_buttons(&dev.libinput_device()),
            nbuttons as i32
        );
    });
}

#[test]
fn pad_button_intuos() {
    litest_for_each_device(LITEST_TABLET_PAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        // PORT: upstream's body is `#ifndef HAVE_LIBWACOM`.
        if libwacom_data_installed() {
            return;
        }
        // Intuos button mapping is sequential up from BTN_0 and continues with BTN_A
        if !has_code(dev, EV_KEY, BTN_0) {
            return;
        }
        litest_drain_events(li);

        let mut expected_number = 0;
        let mut count = 0;
        for code in BTN_0..BTN_DIGI {
            // Skip over the BTN_MOUSE and BTN_JOYSTICK range
            if (BTN_MOUSE..BTN_JOYSTICK).contains(&code) {
                assert!(!has_code(dev, EV_KEY, code));
                continue;
            }
            if !has_code(dev, EV_KEY, code) {
                continue;
            }
            dev.button_click(code, true);
            dev.button_click(code, false);
            litest_dispatch(li);
            count += 1;

            let ev = next(li);
            litest_is_pad_button_event(&ev, expected_number, LibinputButtonState::Pressed);
            drop(ev);
            let ev = next(li);
            litest_is_pad_button_event(&ev, expected_number, LibinputButtonState::Released);
            drop(ev);
            expected_number += 1;
        }
        litest_assert_empty_queue(li);
        assert!(count >= 1);
    });
}

#[test]
fn pad_button_bamboo() {
    litest_for_each_device(LITEST_TABLET_PAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        // PORT: upstream's body is `#ifndef HAVE_LIBWACOM`.
        if libwacom_data_installed() {
            return;
        }
        if !has_code(dev, EV_KEY, BTN_LEFT) {
            return;
        }
        litest_drain_events(li);

        let mut expected_number = 0;
        let mut count = 0;
        for code in BTN_LEFT..BTN_JOYSTICK {
            if !has_code(dev, EV_KEY, code) {
                continue;
            }
            dev.button_click(code, true);
            dev.button_click(code, false);
            litest_dispatch(li);
            count += 1;

            let ev = next(li);
            litest_is_pad_button_event(&ev, expected_number, LibinputButtonState::Pressed);
            drop(ev);
            let ev = next(li);
            litest_is_pad_button_event(&ev, expected_number, LibinputButtonState::Released);
            drop(ev);
            expected_number += 1;
        }
        litest_assert_empty_queue(li);
        assert!(count > 3);
    });
}

#[test]
fn pad_button_mode_groups() {
    litest_for_each_device(LITEST_TABLET_PAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut expected_mode = 0;
        let mut evdev_codes = [0_u32; (KEY_OK - BTN_0) as usize];
        if let Some(wacom) = pad_libwacom_entry(dev) {
            for (i, code) in evdev_codes.iter_mut().enumerate() {
                *code = wacom.button_evdev_code(i);
            }
        } else if !libwacom_data_installed() {
            // without libwacom every button maps to BTN_0 + 1
            evdev_codes.fill(u32::from(BTN_0 + 1));
        }

        litest_drain_events(li);

        for (b, &code) in evdev_codes.iter().enumerate() {
            if code == 0 {
                break;
            }
            let code = code as u16;
            if !has_code(dev, EV_KEY, code) {
                continue;
            }
            dev.button_click(code, true);
            dev.button_click(code, false);
            litest_dispatch(li);

            if code == BTN_STYLUS {
                litest_assert_empty_queue(li);
                continue;
            }

            let ev = next(li);
            litest_assert_event_type(&ev, LibinputEventType::TabletPadButton);
            let pev = libinput_event_get_tablet_pad_event(&ev).unwrap();
            let group = libinput_event_tablet_pad_get_mode_group(pev);

            // PORT: upstream's `#ifdef HAVE_LIBWACOM_BUTTON_MODESWITCH_MODE` block; the libwacom that has it is the one
            // PORT: that has the mode switch data this port reads.
            if dev.which == DeviceType::WacomMobilestudioPro16Pad && libwacom_data_installed() {
                // One of the few devices that has very specific mode switch buttons
                // so we hardcode these here in the test
                match code {
                    BTN_9 => expected_mode = 0,
                    BTN_A => expected_mode = 1,
                    BTN_B => expected_mode = 2,
                    BTN_C => expected_mode = 3,
                    _ => {}
                }
            } else if libinput_tablet_pad_mode_group_button_is_toggle(&group, b as u32) != 0 {
                let num_modes = libinput_tablet_pad_mode_group_get_num_modes(&group);
                expected_mode = (expected_mode + 1) % num_modes;
            }
            assert_eq!(libinput_event_tablet_pad_get_mode(pev), expected_mode);
            assert_eq!(libinput_tablet_pad_mode_group_get_index(&group), 0);
            drop(ev);

            let ev = next(li);
            litest_assert_event_type(&ev, LibinputEventType::TabletPadButton);
            let pev = libinput_event_get_tablet_pad_event(&ev).unwrap();
            assert_eq!(libinput_event_tablet_pad_get_mode(pev), expected_mode);
            let group = libinput_event_tablet_pad_get_mode_group(pev);
            assert_eq!(libinput_tablet_pad_mode_group_get_index(&group), 0);
        }
        litest_assert_empty_queue(li);
    });
}

#[test]
fn pad_has_ring() {
    litest_for_each_device(LITEST_RING, LITEST_ANY, |dev| {
        assert!(libinput_device_tablet_pad_get_num_rings(&dev.libinput_device()) >= 1);
    });
}

#[test]
fn pad_ring() {
    litest_for_each_device(LITEST_RING, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        dev.pad_ring_start(10.0);
        litest_drain_events(li);

        // Wacom's 0 value is at 275 degrees
        let mut expected = 270.0_f64;
        let info = *dev
            .desc
            .borrow()
            .get_abs_info(ABS_WHEEL)
            .expect("ABS_WHEEL");
        let step_size = 360 / (info.maximum - info.minimum + 1);
        let mut nevents = 0;

        // We rely on kernel filtering here: whenever an event gets through, we expect that to be the next
        // integer value in the range and thus the next step on the circle.
        for val in 0..100 {
            dev.pad_ring_change(f64::from(val));
            litest_dispatch(li);
            let Some(ev) = libinput_get_event(li) else {
                continue;
            };
            nevents += 1;
            let pev = litest_is_pad_ring_event(&ev, 0, LibinputTabletPadRingAxisSource::Finger);
            let degrees = libinput_event_tablet_pad_get_ring_position(pev);
            assert!((0.0..360.0).contains(&degrees));
            assert!((degrees - expected).abs() < 1e-9, "{degrees} != {expected}");
            expected = (degrees + f64::from(step_size)) % 360.0;
        }
        assert_eq!(nevents, 360 / step_size - 1);
        dev.pad_ring_end();
    });
}

#[test]
fn pad_ring_finger_up() {
    litest_for_each_device(LITEST_RING, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        dev.pad_ring_start(10.0);
        litest_drain_events(li);

        dev.pad_ring_end();
        litest_dispatch(li);
        let ev = next(li);
        let pev = litest_is_pad_ring_event(&ev, 0, LibinputTabletPadRingAxisSource::Finger);
        assert_eq!(libinput_event_tablet_pad_get_ring_position(pev), -1.0);
        drop(ev);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn pad_has_dial() {
    litest_for_each_device(LITEST_DIAL, LITEST_ANY, |dev| {
        let expected = if has_code(dev, EV_REL, REL_HWHEEL) {
            2
        } else {
            1
        };
        assert_eq!(
            libinput_device_tablet_pad_get_num_dials(&dev.libinput_device()),
            expected
        );
    });
}

#[test]
fn pad_dial_low_res() {
    litest_for_each_device(LITEST_DIAL, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut code = 0;
        if has_code(dev, EV_REL, REL_WHEEL) {
            code = REL_WHEEL;
        }
        if has_code(dev, EV_REL, REL_DIAL) {
            code = REL_DIAL;
        }
        litest_drain_events(li);

        for i in 0..10 {
            let direction = -1 + 2 * (i % 2);
            dev.event(EV_REL, code, direction);
            if code == REL_WHEEL {
                dev.event(EV_REL, REL_WHEEL_HI_RES, direction * 120);
            }
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);

            let ev = next(li);
            let pev = litest_is_pad_dial_event(&ev, 0);
            let v120 = libinput_event_tablet_pad_get_dial_delta_v120(pev);
            match code {
                REL_WHEEL => assert_eq!(v120, -120.0 * f64::from(direction)), // inverted
                REL_DIAL => assert_eq!(v120, 120.0 * f64::from(direction)),
                _ => panic!("invalid dial code"),
            }
        }
    });
}

#[test]
fn pad_dial_hi_res() {
    litest_for_each_device(LITEST_DIAL, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let increment = 30;
        let mut accumulated = 0;
        if !has_code(dev, EV_REL, REL_WHEEL_HI_RES) {
            return;
        }
        litest_drain_events(li);

        for _ in 0..10 {
            dev.event(EV_REL, REL_WHEEL_HI_RES, increment);
            accumulated += increment;
            if accumulated % 120 == 0 {
                dev.event(EV_REL, REL_WHEEL, 1);
            }
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);

            let ev = next(li);
            let pev = litest_is_pad_dial_event(&ev, 0);
            let v120 = libinput_event_tablet_pad_get_dial_delta_v120(pev);
            assert_eq!(v120, -f64::from(increment)); // REL_WHEEL is inverted
        }
    });
}

#[test]
fn pad_has_strip() {
    litest_for_each_device(LITEST_STRIP, LITEST_ANY, |dev| {
        assert!(libinput_device_tablet_pad_get_num_strips(&dev.libinput_device()) >= 1);
    });
}

#[test]
fn pad_strip() {
    litest_for_each_device(LITEST_STRIP, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        dev.pad_strip_start(10.0);
        litest_drain_events(li);

        let mut expected = 0.0_f64;
        // 9.5 works with the generic axis scaling without jumping over a value. Upstream's `val` is an int, so
        // the sum truncates on every step.
        let mut val = 0_i32;
        while val < 100 {
            dev.pad_strip_change(f64::from(val));
            litest_dispatch(li);
            let ev = next(li);
            let pev = litest_is_pad_strip_event(&ev, 0, LibinputTabletPadStripAxisSource::Finger);
            let pos = libinput_event_tablet_pad_get_strip_position(pev);
            assert!((0.0..1.0).contains(&pos));
            // rounding errors, mostly caused by small physical range
            assert!(
                pos >= expected - 0.02 && pos <= expected + 0.02,
                "{pos} vs {expected}"
            );
            expected = pos + 0.08;
            val = (f64::from(val) + 9.5) as i32;
        }

        dev.pad_strip_change(100.0);
        litest_dispatch(li);
        let ev = next(li);
        let pev = litest_is_pad_strip_event(&ev, 0, LibinputTabletPadStripAxisSource::Finger);
        assert_eq!(libinput_event_tablet_pad_get_strip_position(pev), 1.0);
        drop(ev);
        dev.pad_strip_end();
    });
}

#[test]
fn pad_strip_finger_up() {
    litest_for_each_device(LITEST_STRIP, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        dev.pad_strip_start(10.0);
        litest_drain_events(li);

        dev.pad_strip_end();
        litest_dispatch(li);
        let ev = next(li);
        let pev = litest_is_pad_strip_event(&ev, 0, LibinputTabletPadStripAxisSource::Finger);
        assert_eq!(libinput_event_tablet_pad_get_strip_position(pev), -1.0);
        drop(ev);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn pad_no_left_handed() {
    litest_with_device(DeviceType::WacomIntuos3Pad, |dev| {
        let device = &dev.libinput_device();
        let has_libwacom = libwacom_data_installed();

        // Without libwacom we default to left-handed being available
        assert_eq!(
            libinput_device_config_left_handed_is_available(device) != 0,
            !has_libwacom
        );
        assert_eq!(libinput_device_config_left_handed_get_default(device), 0);
        assert_eq!(libinput_device_config_left_handed_get(device), 0);

        // PORT: upstream's `#ifdef HAVE_LIBWACOM` block.
        if has_libwacom {
            let status = libinput_device_config_left_handed_set(device, 1);
            assert_eq!(status, LibinputConfigStatus::Unsupported);

            assert_eq!(libinput_device_config_left_handed_get(device), 0);
            assert_eq!(libinput_device_config_left_handed_get_default(device), 0);

            let status = libinput_device_config_left_handed_set(device, 0);
            assert_eq!(status, LibinputConfigStatus::Unsupported);

            assert_eq!(libinput_device_config_left_handed_get(device), 0);
            assert_eq!(libinput_device_config_left_handed_get_default(device), 0);
        }
    });
}

#[test]
fn pad_mode_groups() {
    litest_for_each_device(LITEST_TABLET_PAD, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();
        let ngroups = libinput_device_tablet_pad_get_num_mode_groups(device);
        assert!(ngroups >= 1);
        for i in 0..ngroups as u32 {
            let group = libinput_device_tablet_pad_get_mode_group(device, i);
            assert!(group.valid());
            assert_eq!(libinput_tablet_pad_mode_group_get_index(&group), i);
        }
        assert!(!libinput_device_tablet_pad_get_mode_group(device, ngroups as u32).valid());
        assert!(!libinput_device_tablet_pad_get_mode_group(device, ngroups as u32 + 1).valid());
    });
}

#[test]
fn pad_mode_groups_userdata() {
    litest_for_each_device(LITEST_TABLET_PAD, LITEST_ANY, |dev| {
        let group = libinput_device_tablet_pad_get_mode_group(&dev.libinput_device(), 0);
        assert!(libinput_tablet_pad_mode_group_get_user_data(&group).is_none());
        let data: std::rc::Rc<dyn std::any::Any> = std::rc::Rc::new(5_i32);
        libinput_tablet_pad_mode_group_set_user_data(&group, Some(data));
        let got = libinput_tablet_pad_mode_group_get_user_data(&group).expect("user data");
        assert_eq!(got.downcast_ref::<i32>(), Some(&5));
        libinput_tablet_pad_mode_group_set_user_data(&group, None);
        assert!(libinput_tablet_pad_mode_group_get_user_data(&group).is_none());
    });
}

#[test]
fn pad_mode_group_mode() {
    litest_for_each_device(LITEST_TABLET_PAD, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();
        if pad_has_groups(dev) {
            litest_not_applicable!();
        }
        assert!(libinput_device_tablet_pad_get_num_mode_groups(device) >= 1);
        let group = libinput_device_tablet_pad_get_mode_group(device, 0);
        let nmodes = libinput_tablet_pad_mode_group_get_num_modes(&group);
        assert_eq!(nmodes, 1);
        assert!(libinput_tablet_pad_mode_group_get_mode(&group) < nmodes);
    });
}

#[test]
fn pad_mode_group_has() {
    litest_for_each_device(LITEST_TABLET_PAD, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();
        let ngroups = libinput_device_tablet_pad_get_num_mode_groups(device) as u32;
        assert!(ngroups >= 1);
        let groups: Vec<_> = (0..ngroups)
            .map(|i| libinput_device_tablet_pad_get_mode_group(device, i))
            .collect();

        let exactly_one = |has: &dyn Fn(&LibinputTabletPadModeGroup) -> i32| {
            let n = groups.iter().filter(|g| has(g) != 0).count();
            assert_eq!(n, 1);
        };
        for b in 0..libinput_device_tablet_pad_get_num_buttons(device) as u32 {
            exactly_one(&|g| libinput_tablet_pad_mode_group_has_button(g, b));
        }
        for s in 0..libinput_device_tablet_pad_get_num_strips(device) as u32 {
            exactly_one(&|g| libinput_tablet_pad_mode_group_has_strip(g, s));
        }
        for r in 0..libinput_device_tablet_pad_get_num_rings(device) as u32 {
            exactly_one(&|g| libinput_tablet_pad_mode_group_has_ring(g, r));
        }
    });
}

#[test]
fn pad_mode_group_has_invalid() {
    litest_for_each_device(LITEST_TABLET_PAD, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();
        let ngroups = libinput_device_tablet_pad_get_num_mode_groups(device) as u32;
        assert!(ngroups >= 1);
        let nbuttons = libinput_device_tablet_pad_get_num_buttons(device) as u32;
        let nrings = libinput_device_tablet_pad_get_num_rings(device) as u32;
        let nstrips = libinput_device_tablet_pad_get_num_strips(device) as u32;

        for i in 0..ngroups {
            let group = libinput_device_tablet_pad_get_mode_group(device, i);
            for n in [nbuttons, nbuttons + 1, 0x1000000] {
                assert_eq!(libinput_tablet_pad_mode_group_has_button(&group, n), 0);
            }
            for n in [nstrips, nstrips + 1, 0x1000000] {
                assert_eq!(libinput_tablet_pad_mode_group_has_strip(&group, n), 0);
            }
            for n in [nrings, nrings + 1, 0x1000000] {
                assert_eq!(libinput_tablet_pad_mode_group_has_ring(&group, n), 0);
            }
        }
    });
}

fn pad_has_keys(dev: &LitestDevice) -> bool {
    has_code(dev, EV_KEY, KEY_BUTTONCONFIG)
        || has_code(dev, EV_KEY, KEY_ONSCREEN_KEYBOARD)
        || has_code(dev, EV_KEY, KEY_CONTROLPANEL)
}

fn pad_key_down(dev: &LitestDevice, which: u16) {
    dev.event(EV_ABS, ABS_MISC, 15);
    dev.event(EV_KEY, which, 1);
    dev.event(EV_SYN, SYN_REPORT, 0);
}

fn pad_key_up(dev: &LitestDevice, which: u16) {
    dev.event(EV_ABS, ABS_MISC, 0);
    dev.event(EV_KEY, which, 0);
    dev.event(EV_SYN, SYN_REPORT, 0);
}

#[test]
fn pad_keys() {
    litest_for_each_device(LITEST_TABLET_PAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        if !pad_has_keys(dev) {
            return;
        }
        litest_drain_events(li);

        for key in [KEY_BUTTONCONFIG, KEY_ONSCREEN_KEYBOARD, KEY_CONTROLPANEL] {
            pad_key_down(dev, key);
            litest_dispatch(li);
            litest_assert_pad_key_event(li, u32::from(key), LibinputKeyState::Pressed);

            pad_key_up(dev, key);
            litest_dispatch(li);
            litest_assert_pad_key_event(li, u32::from(key), LibinputKeyState::Released);
        }
    });
}

#[test]
fn pad_strip_wacom_degenerate_max() {
    let ctx = litest_create_context();
    // Override ABS_RX to have maximum=1, which would cause log2(1) = 0 and division by zero in
    // normalize_wacom_strip() without the guard.
    let abs_override = [AbsDef {
        code: ABS_RX,
        minimum: 0,
        maximum: 1,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    }];
    let dev = litest_add_device_with_overrides(
        &ctx,
        DeviceType::WacomIntuos3Pad,
        None,
        None,
        &abs_override,
        &[],
    );
    let li = &ctx.li;
    litest_drain_events(li);

    // value 1 with max 1 triggers log2(1)/log2(1) = 0/0 = NaN without the guard
    dev.pad_strip_start(100.0);
    litest_dispatch(li);
    let ev = next(li);
    let pev = litest_is_pad_strip_event(&ev, 0, LibinputTabletPadStripAxisSource::Finger);
    let pos = libinput_event_tablet_pad_get_strip_position(pev);
    assert!(
        (0.0..=1.0).contains(&pos),
        "position {pos} is not finite and in range"
    );
    drop(ev);

    dev.pad_strip_end();
    litest_drain_events(li);
    drop(dev);
    litest_destroy_context(ctx);
}

#[test]
fn pad_send_events_disabled() {
    litest_for_each_device(LITEST_TABLET_PAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        litest_drain_events(li);

        let status = libinput_device_config_send_events_set_mode(
            &dev.libinput_device(),
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED,
        );
        assert_eq!(status, LibinputConfigStatus::Success);

        dev.pad_strip_start(10.0);
        litest_assert_empty_queue(li);
        dev.pad_strip_change(100.0);
        litest_assert_empty_queue(li);
        dev.pad_strip_end();
        litest_assert_empty_queue(li);

        dev.pad_ring_start(10.0);
        litest_assert_empty_queue(li);
        dev.pad_ring_change(100.0);
        litest_assert_empty_queue(li);
        dev.pad_ring_end();
        litest_assert_empty_queue(li);

        pad_key_down(dev, KEY_BUTTONCONFIG);
        litest_assert_empty_queue(li);
        pad_key_up(dev, KEY_BUTTONCONFIG);
        litest_assert_empty_queue(li);
    });
}

/// `libwacom_new_from_usbid` for a litest pad.
fn pad_libwacom_entry(
    dev: &LitestDevice,
) -> Option<std::rc::Rc<hypertk_libinput::libwacom::WacomDevice>> {
    let db = hypertk_libinput::libwacom::WacomDatabase::load_system().db?;
    let desc = dev.desc.borrow();
    db.find_by_ids(desc.get_id_vendor() as u32, desc.get_id_product() as u32)
}

#[test]
fn pad_num_buttons_libwacom() {
    litest_require_libwacom!();
    // None of our dial devices have libwacom entries
    litest_for_each_device(LITEST_TABLET_PAD, LITEST_DIAL, |dev| {
        let device = &dev.libinput_device();

        let wacom = pad_libwacom_entry(dev).expect("libwacom knows the pad");

        let nb_lw = wacom.num_buttons();
        let nb = libinput_device_tablet_pad_get_num_buttons(device) as usize;

        assert_eq!(nb, nb_lw);
    });
}

#[test]
fn pad_button_libwacom() {
    litest_require_libwacom!();
    // None of our dial devices have libwacom entries
    litest_for_each_device(LITEST_TABLET_PAD, LITEST_DIAL, |dev| {
        let li = &dev.libinput;

        let wacom = pad_libwacom_entry(dev).expect("libwacom knows the pad");

        litest_drain_events(li);

        for i in 0..wacom.num_buttons() {
            let code = wacom.button_evdev_code(i) as u16;

            dev.button_click(code, true);
            dev.button_click(code, false);
            litest_dispatch(li);

            litest_assert_pad_button_event(li, i as u32, LibinputButtonState::Pressed);
            litest_assert_pad_button_event(li, i as u32, LibinputButtonState::Released);
        }
    });
}

/// `pad_has_groups`: whether libwacom says the pad has ring, ring2 or strip modes.
fn pad_has_groups(dev: &LitestDevice) -> bool {
    pad_libwacom_entry(dev).is_some_and(|wacom| {
        wacom.ring_num_modes() != 0 || wacom.ring2_num_modes() != 0 || wacom.strips_num_modes() != 0
    })
}

#[test]
fn pad_left_handed_default() {
    litest_with_device(DeviceType::WacomIntuos5Pad, |dev| {
        let device = &dev.libinput_device();

        assert!(libinput_device_config_left_handed_is_available(device) != 0);

        assert_eq!(libinput_device_config_left_handed_get_default(device), 0);
        assert_eq!(libinput_device_config_left_handed_get(device), 0);

        let status = libinput_device_config_left_handed_set(device, 1);
        assert_eq!(status, LibinputConfigStatus::Success);

        assert_eq!(libinput_device_config_left_handed_get(device), 1);
        assert_eq!(libinput_device_config_left_handed_get_default(device), 0);

        let status = libinput_device_config_left_handed_set(device, 0);
        assert_eq!(status, LibinputConfigStatus::Success);

        assert_eq!(libinput_device_config_left_handed_get(device), 0);
        assert_eq!(libinput_device_config_left_handed_get_default(device), 0);
    });
}

#[test]
fn pad_left_handed_ring() {
    litest_with_device(DeviceType::WacomIntuos5Pad, |dev| {
        let li = &dev.libinput;

        libinput_device_config_left_handed_set(&dev.libinput_device(), 1);

        dev.pad_ring_start(10.0);

        litest_drain_events(li);

        // Wacom's 0 value is at 275 degrees -> 90 in left-handed mode
        let mut expected = 90.0_f64;

        for val in (0..100).step_by(10) {
            dev.pad_ring_change(f64::from(val));
            litest_dispatch(li);

            let ev = next(li);
            let pev = litest_is_pad_ring_event(&ev, 0, LibinputTabletPadRingAxisSource::Finger);

            let degrees = libinput_event_tablet_pad_get_ring_position(pev);
            assert!(degrees >= 0.0);
            assert!(degrees < 360.0);

            // rounding errors, mostly caused by small physical range
            assert!(degrees >= expected - 2.0);
            assert!(degrees <= expected + 2.0);

            drop(ev);

            expected = (degrees + 36.0) % 360.0;
        }

        dev.pad_ring_end();
    });
}

#[test]
fn pad_mode_groups_ref() {
    litest_for_each_device(LITEST_TABLET_PAD, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        let group = libinput_device_tablet_pad_get_mode_group(device, 0);
        let g = libinput_tablet_pad_mode_group_ref(&group);
        assert!(g == group);

        // We don't expect this to be freed. Any leaks should be caught by valgrind.
        // PORT: `unref` consumes the reference it is given and returns the group while others keep it alive.
        let g2 = libinput_tablet_pad_mode_group_unref(group);
        assert!(g2 == g);
    });
}

#[test]
fn pad_mode_group_has_no_toggle() {
    litest_for_each_device(LITEST_TABLET_PAD, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        if pad_has_groups(dev) {
            litest_not_applicable!();
        }

        let ngroups = libinput_device_tablet_pad_get_num_mode_groups(device);
        assert_eq!(ngroups, 1);

        // Button must not be toggle buttons
        let nbuttons = libinput_device_tablet_pad_get_num_buttons(device);
        for i in 0..ngroups {
            let group = libinput_device_tablet_pad_get_mode_group(device, i as u32);
            for b in 0..nbuttons {
                assert!(libinput_tablet_pad_mode_group_button_is_toggle(&group, b as u32) == 0);
            }
        }
    });
}
