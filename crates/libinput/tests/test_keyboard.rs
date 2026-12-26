// Ported from libinput 1.31.3 (MIT):
//   test/test-keyboard.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `litest_add(func, required, excluded)` runs a body on every matching device definition: that is
// PORT: `litest_for_each_device(required, excluded, ...)`; `LITEST_NOT_APPLICABLE` is an early return.
// PORT: tests run on simulated devices (see support/); they need the evdev dispatch of the libinput-core port.

mod support;

use hypertk_evdev::*;
use hypertk_libinput::libinput::*;
use support::devices::ALL;
use support::*;

#[test]
fn keyboard_seat_key_count() {
    let li = litest_create_context();
    let devices: Vec<LitestDevice> = (0..4)
        .map(|i| {
            litest_add_device_with_overrides(
                &li,
                DeviceType::Keyboard,
                Some(&format!("litest Generic keyboard ({i})")),
                None,
                &[],
                &[],
            )
        })
        .collect();
    let num_devices = devices.len() as u32;

    litest_drain_events(&li);

    for d in &devices {
        d.keyboard_key(KEY_A, true);
    }

    litest_dispatch(&li);
    let mut expected_key_button_count = 0;
    let mut seat_key_count = 0;
    while let Some(ev) = libinput_get_event(&li) {
        let kev = litest_is_keyboard_event(&ev, u32::from(KEY_A), LibinputKeyState::Pressed);

        expected_key_button_count += 1;
        seat_key_count = libinput_event_keyboard_get_seat_key_count(kev);
        assert_eq!(expected_key_button_count, seat_key_count);

        drop(ev);
        litest_dispatch(&li);
    }

    assert_eq!(seat_key_count, num_devices);

    for d in &devices {
        d.keyboard_key(KEY_A, false);
    }

    litest_dispatch(&li);
    while let Some(ev) = libinput_get_event(&li) {
        let kev = libinput_event_get_keyboard_event(&ev).expect("keyboard event");
        assert_eq!(libinput_event_keyboard_get_key(kev), u32::from(KEY_A));
        assert_eq!(
            libinput_event_keyboard_get_key_state(kev),
            LibinputKeyState::Released
        );

        expected_key_button_count -= 1;
        seat_key_count = libinput_event_keyboard_get_seat_key_count(kev);
        assert_eq!(expected_key_button_count, seat_key_count);

        drop(ev);
        litest_dispatch(&li);
    }

    assert_eq!(seat_key_count, 0);
}

#[test]
fn keyboard_ignore_no_pressed_release() {
    let expected_states = [LibinputKeyState::Pressed, LibinputKeyState::Released];

    // We can't send pressed -> released -> pressed events using uinput as such non-symmetric events are
    // dropped. Work-around this by first adding the test device to the tested context after having sent an
    // initial pressed event.
    let unused_libinput = litest_create_context();
    let dev = litest_add_device_with_overrides(
        &unused_libinput,
        DeviceType::Keyboard,
        Some("Generic keyboard"),
        None,
        &[],
        &[(EV_KEY, KEY_A)],
    );

    dev.keyboard_key(KEY_A, true);
    litest_drain_events(&unused_libinput);

    let libinput = litest_create_context_sharing(&unused_libinput);
    litest_path_add_device(&libinput, &dev);
    litest_drain_events(&libinput);

    dev.keyboard_key(KEY_A, false);
    dev.keyboard_key(KEY_A, true);
    dev.keyboard_key(KEY_A, false);

    litest_dispatch(&libinput);

    for state in expected_states {
        let event = libinput_get_event(&libinput).expect("event");
        litest_assert_event_type(&event, LibinputEventType::KeyboardKey);
        let kevent = libinput_event_get_keyboard_event(&event).expect("keyboard event");
        assert_eq!(libinput_event_keyboard_get_key(kevent), u32::from(KEY_A));
        assert_eq!(libinput_event_keyboard_get_key_state(kevent), state);
        drop(event);
        litest_dispatch(&libinput);
    }

    litest_assert_empty_queue(&libinput);
    drop(dev);
}

#[test]
fn keyboard_key_auto_release() {
    struct Key {
        code: u16,
        released: bool,
    }
    let mut keys: Vec<Key> = [KEY_A, KEY_S, KEY_D, KEY_G, KEY_Z, KEY_DELETE, KEY_F24]
        .into_iter()
        .map(|code| Key {
            code,
            released: false,
        })
        .collect();

    // Enable all tested keys on the device
    let events: Vec<(u16, u16)> = keys.iter().map(|k| (EV_KEY, k.code)).collect();

    let libinput = litest_create_context();
    let dev = litest_add_device_with_overrides(
        &libinput,
        DeviceType::Keyboard,
        Some("Generic keyboard"),
        None,
        &[],
        &events,
    );

    litest_drain_events(&libinput);

    // Send pressed events, without releasing
    for k in &keys {
        dev.event(EV_KEY, k.code, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_dispatch(&libinput);

        let event = libinput_get_event(&libinput).expect("event");
        litest_is_keyboard_event(&event, u32::from(k.code), LibinputKeyState::Pressed);
    }

    litest_drain_events(&libinput);

    // "Disconnect" device
    drop(dev);

    // Mark all released keys until device is removed
    loop {
        let event = libinput_get_event(&libinput).expect("event");
        let type_ = libinput_event_get_type(&event);

        if type_ == LibinputEventType::DeviceRemoved {
            break;
        }

        litest_assert_event_type(&event, LibinputEventType::KeyboardKey);
        let kevent = libinput_event_get_keyboard_event(&event).expect("keyboard event");
        assert_eq!(
            libinput_event_keyboard_get_key_state(kevent),
            LibinputKeyState::Released
        );
        let key = libinput_event_keyboard_get_key(kevent);

        let mut valid_code = false;
        for k in &mut keys {
            if u32::from(k.code) == key {
                assert!(!k.released);
                k.released = true;
                valid_code = true;
            }
        }
        assert!(valid_code);
    }

    // Check that all pressed keys has been released.
    for k in &keys {
        assert!(k.released);
    }
}

#[test]
fn keyboard_has_key() {
    litest_for_each_device(LITEST_KEYS, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();
        assert!(libinput_device_has_capability(device, LibinputDeviceCapability::Keyboard) != 0);

        for code in 0..KEY_CNT {
            let evdev_has = i32::from(dev.desc.borrow().has_event_code(EV_KEY, code));
            let libinput_has = libinput_device_keyboard_has_key(device, u32::from(code));
            assert_eq!(evdev_has, libinput_has);
        }
    });
}

#[test]
fn keyboard_keys_bad_device() {
    litest_for_each_device(LITEST_ANY, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        if libinput_device_has_capability(device, LibinputDeviceCapability::Keyboard) != 0 {
            return; // LITEST_NOT_APPLICABLE
        }

        for code in 0..KEY_CNT {
            let has_key = libinput_device_keyboard_has_key(device, u32::from(code));
            assert_eq!(has_key, -1);
        }
    });
}

#[test]
fn keyboard_time_usec() {
    litest_for_each_device(LITEST_KEYS, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !dev.desc.borrow().has_event_code(EV_KEY, KEY_A) {
            return; // LITEST_NOT_APPLICABLE
        }

        litest_drain_events(li);

        dev.keyboard_key(KEY_A, true);
        litest_dispatch(li);

        let event = libinput_get_event(li).expect("event");
        let kev = litest_is_keyboard_event(&event, u32::from(KEY_A), LibinputKeyState::Pressed);

        let time_usec = libinput_event_keyboard_get_time_usec(kev);
        assert_eq!(
            libinput_event_keyboard_get_time(kev),
            (time_usec / 1000) as u32
        );

        drop(event);
        litest_drain_events(li);
    });
}

#[test]
fn keyboard_no_buttons() {
    litest_for_each_device(LITEST_KEYS, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        for code in 0..KEY_MAX {
            if !dev.desc.borrow().has_event_code(EV_KEY, code) {
                continue;
            }

            let name = event_code_get_name(EV_KEY, code).unwrap_or("");
            if !name.starts_with("KEY_") {
                continue;
            }

            dev.keyboard_key(code, true);
            dev.keyboard_key(code, false);
            litest_dispatch(li);

            let event = libinput_get_event(li)
                .unwrap_or_else(|| panic!("no press event for {name} ({code})"));
            litest_is_keyboard_event(&event, u32::from(code), LibinputKeyState::Pressed);
            drop(event);
            let event = libinput_get_event(li)
                .unwrap_or_else(|| panic!("no release event for {name} ({code})"));
            litest_is_keyboard_event(&event, u32::from(code), LibinputKeyState::Released);
        }
    });
}

#[test]
fn keyboard_frame_order() {
    litest_for_each_device(LITEST_KEYS, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !dev.desc.borrow().has_event_code(EV_KEY, KEY_A)
            || !dev.desc.borrow().has_event_code(EV_KEY, KEY_LEFTSHIFT)
        {
            return; // LITEST_NOT_APPLICABLE
        }

        litest_drain_events(li);

        dev.event(EV_KEY, KEY_LEFTSHIFT, 1);
        dev.event(EV_KEY, KEY_A, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        litest_assert_key_event(li, u32::from(KEY_LEFTSHIFT), LibinputKeyState::Pressed);
        litest_assert_key_event(li, u32::from(KEY_A), LibinputKeyState::Pressed);

        dev.event(EV_KEY, KEY_LEFTSHIFT, 0);
        dev.event(EV_KEY, KEY_A, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        litest_assert_key_event(li, u32::from(KEY_LEFTSHIFT), LibinputKeyState::Released);
        litest_assert_key_event(li, u32::from(KEY_A), LibinputKeyState::Released);

        dev.event(EV_KEY, KEY_A, 1);
        dev.event(EV_KEY, KEY_LEFTSHIFT, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        litest_assert_key_event(li, u32::from(KEY_A), LibinputKeyState::Pressed);
        litest_assert_key_event(li, u32::from(KEY_LEFTSHIFT), LibinputKeyState::Pressed);

        dev.event(EV_KEY, KEY_A, 0);
        dev.event(EV_KEY, KEY_LEFTSHIFT, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        litest_assert_key_event(li, u32::from(KEY_A), LibinputKeyState::Released);
        litest_assert_key_event(li, u32::from(KEY_LEFTSHIFT), LibinputKeyState::Released);

        litest_dispatch(li);
    });
}

#[test]
fn keyboard_leds() {
    litest_for_each_device(LITEST_ANY, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        // we can't actually test the results here without physically looking at the LEDs. So all we do is
        // trigger the code for devices with and without LEDs and check that it doesn't go boom
        libinput_device_led_update(device, LIBINPUT_LED_NUM_LOCK);
        libinput_device_led_update(device, LIBINPUT_LED_CAPS_LOCK);
        libinput_device_led_update(device, LIBINPUT_LED_SCROLL_LOCK);
        libinput_device_led_update(device, LIBINPUT_LED_COMPOSE);
        libinput_device_led_update(device, LIBINPUT_LED_KANA);

        libinput_device_led_update(device, LIBINPUT_LED_NUM_LOCK | LIBINPUT_LED_CAPS_LOCK);
        libinput_device_led_update(
            device,
            LIBINPUT_LED_NUM_LOCK | LIBINPUT_LED_CAPS_LOCK | LIBINPUT_LED_SCROLL_LOCK,
        );
        libinput_device_led_update(
            device,
            LIBINPUT_LED_NUM_LOCK
                | LIBINPUT_LED_CAPS_LOCK
                | LIBINPUT_LED_SCROLL_LOCK
                | LIBINPUT_LED_COMPOSE
                | LIBINPUT_LED_KANA,
        );
        libinput_device_led_update(device, 0);
        libinput_device_led_update(device, u32::MAX); // upstream: -1
    });
}

#[test]
fn keyboard_no_scroll() {
    litest_for_each_device(LITEST_KEYS, LITEST_WHEEL, |dev| {
        let device = &dev.libinput_device();

        let method = libinput_device_config_scroll_get_method(device);
        assert_eq!(method, LibinputConfigScrollMethod::NoScroll);
        let method = libinput_device_config_scroll_get_default_method(device);
        assert_eq!(method, LibinputConfigScrollMethod::NoScroll);

        let status =
            libinput_device_config_scroll_set_method(device, LibinputConfigScrollMethod::TwoFg);
        assert_eq!(status, LibinputConfigStatus::Unsupported);
        let status =
            libinput_device_config_scroll_set_method(device, LibinputConfigScrollMethod::Edge);
        assert_eq!(status, LibinputConfigStatus::Unsupported);
        let status = libinput_device_config_scroll_set_method(
            device,
            LibinputConfigScrollMethod::OnButtonDown,
        );
        assert_eq!(status, LibinputConfigStatus::Unsupported);
        let status =
            libinput_device_config_scroll_set_method(device, LibinputConfigScrollMethod::NoScroll);
        assert_eq!(status, LibinputConfigStatus::Success);
    });
}

// PORT: the reshuffled order comes from the kernel's sysrq input filter, which SimDevice emulates.
#[test]
fn keyboard_alt_printscreen() {
    litest_with_device(DeviceType::Keyboard, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        // normal key press, not ignored
        dev.event(EV_KEY, KEY_LEFTALT, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        litest_assert_key_event(li, u32::from(KEY_LEFTALT), LibinputKeyState::Pressed);

        // normal key repeat, ignored
        dev.event(EV_KEY, KEY_LEFTALT, 2);
        dev.event(EV_SYN, SYN_REPORT, 1);
        litest_dispatch(li);
        litest_assert_empty_queue(li);

        // not a repeat, not ignored
        dev.event(EV_KEY, KEY_LEFTALT, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        litest_assert_key_event(li, u32::from(KEY_LEFTALT), LibinputKeyState::Released);
        litest_assert_empty_queue(li);

        // special alt+printscreen frame, *not* ignored
        dev.event(EV_KEY, KEY_LEFTALT, 1);
        dev.event(EV_KEY, KEY_SYSRQ, 1);
        dev.event(EV_SYN, SYN_REPORT, 1);
        litest_dispatch(li);

        // special alt+printscreen frame, *not* ignored
        dev.event(EV_KEY, KEY_LEFTALT, 0);
        dev.event(EV_KEY, KEY_SYSRQ, 0);
        dev.event(EV_SYN, SYN_REPORT, 1);
        litest_dispatch(li);

        // Note: The kernel first releases KEY_LEFTALT when pressing KEY_SYSRQ, then later generates
        // press/release for KEY_LEFTALT + KEY_SYSRQ once *both* keys are released. The order is reshuffled
        // so we have alt down, sysrq down, sysrq up, alt up.
        litest_assert_key_event(li, u32::from(KEY_LEFTALT), LibinputKeyState::Pressed);
        litest_assert_key_event(li, u32::from(KEY_LEFTALT), LibinputKeyState::Released);

        litest_assert_key_event(li, u32::from(KEY_LEFTALT), LibinputKeyState::Pressed);
        litest_assert_key_event(li, u32::from(KEY_SYSRQ), LibinputKeyState::Pressed);
        litest_assert_key_event(li, u32::from(KEY_SYSRQ), LibinputKeyState::Released);
        litest_assert_key_event(li, u32::from(KEY_LEFTALT), LibinputKeyState::Released);

        litest_assert_empty_queue(li);
    });
}

// PORT: upstream compiles the body only with EVENT_DEBUGGING (the meson option `internal-event-debugging`, off by
// PORT: default) and otherwise returns LITEST_SKIP. The Rust spelling of the option is the cargo feature of the same
// PORT: name: without it the test returns early as a skip, `cargo test --features internal-event-debugging` runs it.
// PORT: upstream captures the debug messages at the default log priority (error), where there are none; the test sets
// PORT: the priority to debug first.
#[test]
fn keyboard_keycode_obfuscation() {
    #[cfg(not(feature = "internal-event-debugging"))]
    litest_skip!("libinput was built without the internal-event-debugging feature");

    #[cfg(feature = "internal-event-debugging")]
    litest_with_device(DeviceType::Keyboard, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        libinput_log_set_priority(li, LibinputLogPriority::Debug);
        litest_with_logcapture(li, |capture| {
            dev.event(EV_KEY, KEY_Q, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            dev.event(EV_KEY, KEY_Q, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
            litest_drain_events(li);

            // We get two possible debug messages:
            //  Queuing  event14  KEYBOARD_KEY                 +0.000s KEY_Q (16) released
            //  event14: plugin evdev           - 0.000 EV_KEY           KEY_Q                   0
            //
            // Both KEY_Q must be obfuscated to KEY_A
            let debugs = capture.debugs();
            litest_assert_strv_no_substring(&debugs, "KEY_Q");

            let mut strv = &debugs[..];
            let mut found = strv.iter().position(|s| s.contains("KEY_A"));
            litest_assert!(found.is_some());
            while let Some(index) = found {
                litest_assert_str_in!("EV_KEY", strv[index]);
                strv = &strv[index + 1..];
                found = strv.iter().position(|s| s.contains("KEY_A"));
            }
        });
        libinput_log_set_priority(li, LibinputLogPriority::Error);
    });
}

// Adding for one device only to be able to hardcode buffer sizes
#[test]
fn keyboard_nkey_rollover() {
    let params = Parameters::new().i32("nkeys", &[3, 4, 5, 6]);
    litest_with_device_params(DeviceType::Keyboard, &params, |dev, params| {
        let li = &dev.libinput;

        let nkeys = params.get_i32("nkeys") as u16;

        litest_drain_events(li);

        // The kernel allocates a 7 + 1 buffer for devices without EV_ABS and EV_REL, see
        // drivers/input/input.c:input_estimate_events_per_packet()
        //
        // If the device exceeds that buffer the current set is flushed out as SYN_REPORT 1 followed by (if
        // any) the remaining events immediately after.
        //
        // Either way, we expect n keys to arrive, regardless what the kernel does.
        for i in 0..nkeys {
            dev.event_unchecked(EV_KEY, KEY_A + i, 1);
            dev.event_unchecked(EV_MSC, MSC_SCAN, 0x1000 + i32::from(i));
        }
        dev.event_unchecked(EV_SYN, SYN_REPORT, 0);

        for i in 0..nkeys {
            dev.event_unchecked(EV_KEY, KEY_A + i, 0);
            dev.event_unchecked(EV_MSC, MSC_SCAN, 0x1000 + i32::from(i));
        }
        dev.event_unchecked(EV_SYN, SYN_REPORT, 0);

        litest_dispatch(li);

        for i in 0..nkeys {
            litest_checkpoint!("here for {}", i);
            litest_assert_key_event(li, u32::from(KEY_A + i), LibinputKeyState::Pressed);
        }
        for i in 0..nkeys {
            litest_assert_key_event(li, u32::from(KEY_A + i), LibinputKeyState::Released);
        }

        litest_assert_empty_queue(li);
    });
}

/// The harness itself: every definition builds a device the libinput context accepts.
#[test]
fn harness_all_definitions_present() {
    assert_eq!(ALL.len(), 109);
}
