// HyperTK test, no upstream counterpart: self-test of the litest port (support/). Devices are not
// added to the libinput context here, so these tests need nothing but the simulated devices.

mod support;

use hypertk_evdev::*;
use hypertk_libinput::libinput::*;
use hypertk_libinput::path_seat::libinput_path_remove_device;
use hypertk_libinput::udev_seat::libinput_udev_assign_seat;
use std::rc::Rc;
use support::devices::ALL;
use support::*;

/// Reads everything a fresh client of the simulated device sees.
fn read_all(evdev: &mut Evdev) -> Vec<(u16, u16, i32)> {
    let mut out = Vec::new();
    while let Ok((_, ev)) = evdev.next_event(ReadFlag::NORMAL) {
        out.push((ev.type_, ev.code, ev.value));
    }
    out
}

#[test]
fn harness_every_definition_builds_a_device() {
    assert_eq!(ALL.len(), 109);
    let ctx = litest_create_context();
    for def in ALL {
        let dev = litest_add_device_unattached(&ctx, def.type_);
        assert_eq!(dev.which, def.type_);
        assert!(dev.devnode().contains("/input/event"));
        assert_eq!(dev.sim.name(), format!("litest {}", def.name));
        // the fixture device resolves to the node the context opens
        assert_eq!(dev.udev_device.devnode(), Some(dev.devnode()));
    }
}

#[test]
fn harness_fixture_classifies_devices() {
    let ctx = litest_create_context();
    let kbd = litest_add_device_unattached(&ctx, DeviceType::Keyboard);
    assert!(
        kbd.udev_device
            .property_value("ID_INPUT_KEYBOARD")
            .is_some()
    );
    let mouse = litest_add_device_unattached(&ctx, DeviceType::Mouse);
    assert!(mouse.udev_device.property_value("ID_INPUT_MOUSE").is_some());
    let touchpad = litest_add_device_unattached(&ctx, DeviceType::SynapticsClickpadX220);
    assert!(
        touchpad
            .udev_device
            .property_value("ID_INPUT_TOUCHPAD")
            .is_some()
    );
    // the parent carries the quirks matching data
    let parent = mouse.udev_device.parent().expect("input device");
    assert_eq!(parent.property_value("PRODUCT"), Some("3/17ef/6019/0"));
    assert_eq!(
        parent.property_value("NAME"),
        Some("\"litest Lenovo Optical USB Mouse\"")
    );
}

#[test]
fn harness_udev_properties_are_applied() {
    let ctx = litest_create_context();
    let dev = litest_add_device_unattached(&ctx, DeviceType::WacomIntuos5Finger);
    assert_eq!(
        dev.udev_device.property_value("LIBINPUT_DEVICE_GROUP"),
        Some("wacom-i5-group")
    );
}

#[test]
fn harness_key_events_reach_a_client_in_frames() {
    let ctx = litest_create_context();
    let dev = litest_add_device_unattached(&ctx, DeviceType::Keyboard);
    let mut client = dev.sim.new_evdev().expect("client");

    dev.keyboard_key(KEY_A, true);
    let events = read_all(&mut client);
    assert_eq!(events, vec![(EV_KEY, KEY_A, 1), (EV_SYN, SYN_REPORT, 0)]);

    // an event the device does not have is dropped by litest
    dev.event(EV_KEY, BTN_LEFT, 1);
    dev.event(EV_SYN, SYN_REPORT, 0);
    assert!(read_all(&mut client).is_empty());
}

#[test]
fn harness_event_frame_collects_until_pop() {
    let ctx = litest_create_context();
    let dev = litest_add_device_unattached(&ctx, DeviceType::Keyboard);
    let mut client = dev.sim.new_evdev().expect("client");

    dev.with_event_frame(|| {
        dev.keyboard_key(KEY_A, true);
        dev.keyboard_key(KEY_B, true);
        assert!(read_all(&mut client).is_empty());
    });
    let events = read_all(&mut client);
    assert_eq!(
        events,
        vec![
            (EV_KEY, KEY_A, 1),
            (EV_KEY, KEY_B, 1),
            (EV_SYN, SYN_REPORT, 0)
        ]
    );
}

#[test]
fn harness_touch_sequence_on_a_touchpad() {
    let ctx = litest_create_context();
    let dev = litest_add_device_unattached(&ctx, DeviceType::SynapticsClickpadX220);
    let mut client = dev.sim.new_evdev().expect("client");

    dev.touch_down(0, 10.0, 100.0);
    let down = read_all(&mut client);
    let find = |events: &[(u16, u16, i32)], code: u16| {
        events
            .iter()
            .find(|e| e.0 != EV_SYN && e.1 == code)
            .map(|e| e.2)
    };
    // 10% of the x range above its minimum, y the maximum of the range
    assert_eq!(find(&down, ABS_X), Some(1872));
    assert_eq!(find(&down, ABS_Y), Some(4448));
    assert_eq!(find(&down, ABS_MT_POSITION_X), Some(1872));
    assert_eq!(find(&down, ABS_PRESSURE), Some(30));
    assert_eq!(find(&down, BTN_TOUCH), Some(1));
    assert_eq!(find(&down, BTN_TOOL_FINGER), Some(1));
    assert!(find(&down, ABS_MT_TRACKING_ID).is_some_and(|id| id > 0));

    dev.touch_move(0, 50.0, 50.0);
    let moved = read_all(&mut client);
    assert_eq!(find(&moved, ABS_MT_POSITION_X), Some(3472));
    assert_eq!(find(&moved, ABS_MT_POSITION_Y), Some(2928));

    dev.touch_up(0);
    let up = read_all(&mut client);
    assert_eq!(find(&up, ABS_MT_TRACKING_ID), Some(-1));
    assert_eq!(find(&up, BTN_TOUCH), Some(0));
    assert_eq!(find(&up, BTN_TOOL_FINGER), Some(0));
    assert_eq!(dev.ntouches_down.get(), 0);
}

#[test]
fn harness_two_touches_set_btn_tool_doubletap() {
    let ctx = litest_create_context();
    let dev = litest_add_device_unattached(&ctx, DeviceType::SynapticsClickpadX220);
    let mut client = dev.sim.new_evdev().expect("client");

    dev.touch_down(0, 10.0, 10.0);
    dev.touch_down(1, 20.0, 20.0);
    let events = read_all(&mut client);
    assert!(events.contains(&(EV_KEY, BTN_TOOL_DOUBLETAP, 1)));
    assert!(events.contains(&(EV_KEY, BTN_TOOL_FINGER, 0)));
    assert_eq!(dev.ntouches_down.get(), 2);
}

#[test]
fn harness_scale_uses_the_axis_range() {
    let ctx = litest_create_context();
    let dev = litest_add_device_unattached(&ctx, DeviceType::SynapticsClickpadX220);
    assert_eq!(dev.scale(ABS_X, 0.0), 1472);
    assert_eq!(dev.scale(ABS_X, 100.0), 5472);
    assert_eq!(dev.scale(ABS_Y, 50.0), 2928);
    assert_eq!(dev.scale(ABS_MT_PRESSURE, 100.0), 255);
}

#[test]
fn harness_semi_mt_device_reports_bounding_box() {
    let ctx = litest_create_context();
    let dev = litest_add_device_unattached(&ctx, DeviceType::SynapticsHoverSemiMt);
    assert!(dev.semi_mt.borrow().is_semi_mt);
    let mut client = dev.sim.new_evdev().expect("client");

    dev.touch_down(0, 20.0, 30.0);
    dev.touch_down(1, 60.0, 80.0);
    let events = read_all(&mut client);
    assert!(
        events
            .iter()
            .any(|e| e.1 == hypertk_evdev::ABS_MT_SLOT || e.1 == ABS_X)
    );
    assert_eq!(dev.ntouches_down.get(), 2);
}

#[test]
fn harness_pad_ring_events() {
    let ctx = litest_create_context();
    let dev = litest_add_device_unattached(&ctx, DeviceType::WacomIntuos5Pad);
    let mut client = dev.sim.new_evdev().expect("client");

    dev.pad_ring_start(10.0);
    let events = read_all(&mut client);
    assert!(events.iter().any(|e| e.1 == ABS_WHEEL));
    dev.pad_ring_end();
    let events = read_all(&mut client);
    assert!(events.contains(&(EV_ABS, ABS_WHEEL, 0)));
}

#[test]
fn harness_tablet_proximity_in_and_out() {
    let ctx = litest_create_context();
    let dev = litest_add_device_unattached(&ctx, DeviceType::WacomIntuos5Pen);
    let mut client = dev.sim.new_evdev().expect("client");

    dev.tablet_proximity_in(50.0, 50.0, None);
    let events = read_all(&mut client);
    assert!(events.contains(&(EV_KEY, BTN_TOOL_PEN, 1)));
    dev.tablet_proximity_out();
    let events = read_all(&mut client);
    assert!(events.contains(&(EV_KEY, BTN_TOOL_PEN, 0)));
}

#[test]
fn harness_context_has_a_dispatch_fd() {
    let ctx = litest_create_context();
    assert!(libinput_get_fd(&ctx) >= 0);
    litest_dispatch(&ctx);
    litest_assert_empty_queue(&ctx);
}

#[test]
fn harness_all_codes_keyboard_has_no_buttons() {
    let ctx = litest_create_context();
    let dev = litest_add_device_unattached(&ctx, DeviceType::KeyboardAllCodes);
    assert!(dev.desc.borrow().has_event_code(EV_KEY, KEY_A));
    assert!(!dev.desc.borrow().has_event_code(EV_KEY, BTN_LEFT));
}

#[test]
fn harness_syn_report_keeps_its_value() {
    let ctx = litest_create_context();
    let dev = litest_add_device_unattached(&ctx, DeviceType::Keyboard);
    let mut client = dev.sim.new_evdev().expect("client");

    // (Alt with SysRq would be translated by the simulated keyboard handler, as the kernel does)
    dev.event(EV_KEY, KEY_A, 1);
    dev.event(EV_KEY, KEY_B, 1);
    dev.event(EV_SYN, SYN_REPORT, 1);
    let events = read_all(&mut client);
    assert_eq!(
        events,
        vec![
            (EV_KEY, KEY_A, 1),
            (EV_KEY, KEY_B, 1),
            (EV_SYN, SYN_REPORT, 1)
        ]
    );
}

#[test]
fn harness_key_reserved_is_cleared_like_the_kernel() {
    let ctx = litest_create_context();
    let dev = litest_add_device_unattached(&ctx, DeviceType::KeyboardAllCodes);
    let mut client = dev.sim.new_evdev().expect("client");

    // input_register_device() clears KEY_RESERVED, so it is neither a capability nor delivered.
    assert!(!dev.desc.borrow().has_event_code(EV_KEY, KEY_RESERVED));
    assert!(!client.has_event_code(EV_KEY, KEY_RESERVED));
    dev.keyboard_key(KEY_RESERVED, true);
    assert_eq!(read_all(&mut client), vec![]);
}

// ---------------------------------------------------------------------------------------------------------------------
// contexts, user data, grabs, logs

#[test]
fn harness_context_user_data_belongs_to_the_test() {
    let ctx = litest_create_context();
    assert!(litest_context_get_user_data(&ctx).is_none());

    litest_context_set_user_data(&ctx, Some(Rc::new(42u32)));
    let data = litest_context_get_user_data(&ctx).expect("user data");
    assert_eq!(data.downcast_ref::<u32>(), Some(&42));
}

#[test]
fn harness_grab_sends_the_events_to_libinput_only() {
    let ctx = litest_create_context();
    let dev = litest_add_device(&ctx, DeviceType::Keyboard);
    let mut other = dev.sim.new_evdev().expect("client");
    litest_drain_events(&ctx);

    assert!(!dev.sim.is_grabbed());
    litest_grab_device(&dev);
    assert!(dev.sim.is_grabbed());

    dev.keyboard_key(KEY_A, true);
    litest_assert_key_event(&ctx, KEY_A as u32, LibinputKeyState::Pressed);
    assert!(read_all(&mut other).is_empty());

    litest_ungrab_device(&dev);
    assert!(!dev.sim.is_grabbed());
    dev.keyboard_key(KEY_A, false);
    litest_assert_key_event(&ctx, KEY_A as u32, LibinputKeyState::Released);
    assert!(!read_all(&mut other).is_empty());
}

#[test]
fn harness_logcapture_collects_by_priority() {
    let ctx = litest_create_context();
    libinput_log_set_priority(&ctx, LibinputLogPriority::Debug);

    litest_with_logcapture(&ctx, |capture| {
        hypertk_libinput::log_error!(ctx.li, "an error\n");
        hypertk_libinput::log_info!(ctx.li, "some info\n");
        hypertk_libinput::log_debug!(ctx.li, "a detail\n");
        hypertk_libinput::log_bug_client!(ctx.li, "a client {}\n", "mistake");

        litest_assert_strv_substring(&capture.errors(), "an error");
        litest_assert_strv_substring(&capture.infos(), "some info");
        litest_assert_strv_substring(&capture.debugs(), "a detail");
        litest_assert_strv_substring(&capture.bugs(), "client bug: a client mistake");
        // a bug is an error as well
        litest_assert_strv_substring(&capture.errors(), "a client mistake");
        litest_assert_strv_no_substring(&capture.infos(), "an error");
    });

    // the litest handler is back: a bug aborts the test again
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        hypertk_libinput::log_bug_client!(ctx.li, "after the capture\n");
    }));
    assert!(result.is_err());
}

#[test]
#[should_panic(expected = "Unexpected errors in log capture")]
fn harness_logcapture_no_errors_fails_on_errors() {
    let ctx = litest_create_context();
    litest_with_logcapture(&ctx, |capture| {
        litest_assert_logcapture_no_errors(capture);
        hypertk_libinput::log_error!(ctx.li, "something went wrong\n");
        litest_assert_logcapture_no_errors(capture);
    });
}

#[test]
fn harness_log_handlers_switch() {
    let ctx = litest_create_context();

    // nothing is logged, not even a bug, while the handler is disabled
    litest_disable_log_handler(&ctx);
    hypertk_libinput::log_bug_client!(ctx.li, "ignored\n");

    // the bug handler accepts bug statements and rejects other errors
    litest_set_log_handler_bug(&ctx);
    hypertk_libinput::log_bug_client!(ctx.li, "expected\n");
    hypertk_libinput::log_bug_libinput!(ctx.li, "expected\n");
    hypertk_libinput::log_info!(ctx.li, "not an error\n");
    let rejected = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        hypertk_libinput::log_error!(ctx.li, "plain error\n");
    }));
    assert!(rejected.is_err());

    litest_restore_log_handler(&ctx);
}

#[test]
fn harness_destroying_a_context_checks_the_paths() {
    let ctx = litest_create_context();
    let dev = litest_add_device(&ctx, DeviceType::Mouse);
    drop(dev);
    litest_destroy_context(ctx);
}

#[test]
fn harness_device_owning_its_context_destroys_it() {
    let dev = litest_create_device(DeviceType::Mouse);
    let weak = dev.libinput.downgrade();
    litest_device_destroy(dev);
    assert!(weak.expired());
}

#[test]
fn harness_two_contexts_share_the_devices() {
    let ctx = litest_create_context();
    let dev = litest_add_device(&ctx, DeviceType::Mouse);
    let second = litest_create_context_sharing(&ctx);
    let added = litest_path_add_device(&second, &dev);
    assert!(added.valid());
    litest_assert_only_typed_events(&second, LibinputEventType::DeviceAdded);
    litest_drain_events(&ctx);

    dev.button_click(BTN_LEFT, true);
    litest_dispatch(&second);
    litest_assert_button_event(&ctx, BTN_LEFT as u32, LibinputButtonState::Pressed);
    litest_assert_button_event(&second, BTN_LEFT as u32, LibinputButtonState::Pressed);

    // the devnode of the fixture is what libinput_path_add_device gets upstream
    let third = litest_create_context_sharing(&ctx);
    assert!(litest_path_add_devnode(&third, dev.devnode()).valid());
    litest_set_log_handler_bug(&third);
    assert!(!litest_path_add_devnode(&third, "/dev/input/event-does-not-exist").valid());
}

// ---------------------------------------------------------------------------------------------------------------------
// the kernel's and udev's side of a device

#[test]
fn harness_uinput_device_from_a_description() {
    let env = litest_env_new();
    let abs = [AbsDef {
        code: ABS_X,
        minimum: 0,
        maximum: 1000,
        fuzz: 0,
        flat: 0,
        resolution: 10,
    }];
    let uinput = litest_create_uinput_abs_device(
        &env,
        "test device",
        Some(InputId {
            bustype: 3,
            vendor: 0x1234,
            product: 0x5678,
            version: 1,
        }),
        &abs,
        &[
            (EV_KEY, BTN_LEFT),
            (EV_KEY, BTN_TOUCH),
            (EV_ABS, ABS_Y),
            (INPUT_PROP_MAX, INPUT_PROP_DIRECT),
        ],
    );

    assert!(uinput.devnode().contains("/input/event"));
    assert!(uinput.syspath().ends_with(&format!(
        "/{}",
        uinput.udev_device.parent().expect("input device").sysname()
    )));
    assert_eq!(uinput.sim.name(), "litest test device");

    let mut client = uinput.sim.new_evdev().expect("client");
    assert_eq!(client.get_abs_maximum(ABS_X), 1000);
    // events in the list get the default range, those of the axis list their own
    assert_eq!(client.get_abs_maximum(ABS_Y), 100);
    assert!(client.has_property(INPUT_PROP_DIRECT));
    assert_eq!(client.get_id_vendor(), 0x1234);

    uinput.write_event(EV_KEY, BTN_LEFT, 1);
    uinput.write_event(EV_SYN, SYN_REPORT, 0);
    assert_eq!(
        read_all(&mut client),
        vec![(EV_KEY, BTN_LEFT, 1), (EV_SYN, SYN_REPORT, 0)]
    );
}

#[test]
fn harness_uinput_device_is_a_path_device() {
    let ctx = litest_create_context();
    let uinput = litest_create_uinput_device(
        &ctx.env,
        "test device",
        None,
        &[(EV_REL, REL_X), (EV_REL, REL_Y), (EV_KEY, BTN_LEFT)],
    );

    let device = litest_path_add_devnode(&ctx, uinput.devnode());
    assert!(device.valid());
    litest_assert_only_typed_events(&ctx, LibinputEventType::DeviceAdded);

    uinput.write_event(EV_REL, REL_X, 5);
    uinput.write_event(EV_SYN, SYN_REPORT, 0);
    litest_wait_for_event_of_type(&ctx, &[LibinputEventType::PointerMotion]);
    let event = libinput_get_event(&ctx).expect("event");
    litest_is_motion_event(&event);
}

#[test]
fn harness_fixture_tree_follows_the_devices() {
    let env = litest_env_new();
    let count = |env: &Rc<Env>| {
        let mut e = hypertk_uevent::Enumerate::new(env.udev());
        e.add_match_subsystem("input");
        e.scan_devices().expect("scan");
        e.list_entries().len()
    };
    assert_eq!(count(&env), 0);

    let dev = litest_create(&env, DeviceType::Mouse, None, None, &[], &[]);
    assert!(dev.libinput.is_null());
    // the input device and its event node
    assert_eq!(count(&env), 2);
    assert!(env.fixture_device(dev.devnode()).is_some());

    drop(dev);
    assert_eq!(count(&env), 0);
}

#[test]
fn harness_udev_context_hears_about_hotplug() {
    let env = litest_env_new();
    let li = litest_create_udev_context(&env, None, None);
    assert_eq!(libinput_udev_assign_seat(&li, "seat0"), 0);
    litest_dispatch(&li);
    litest_assert_empty_queue(&li);

    let dev = litest_create(&env, DeviceType::Mouse, None, None, &[], &[]);
    litest_wait_for_event_of_type(&li, &[LibinputEventType::DeviceAdded]);
    let event = libinput_get_event(&li).expect("event");
    let device = libinput_event_get_device(&event);
    assert_eq!(
        libinput_device_get_sysname(&device),
        dev.udev_device.sysname()
    );
    drop(event);

    // the device is usable through the context
    dev.button_click(BTN_LEFT, true);
    litest_assert_button_event(&li, BTN_LEFT as u32, LibinputButtonState::Pressed);

    drop(dev);
    litest_wait_for_event_of_type(&li, &[LibinputEventType::DeviceRemoved]);
}

#[test]
fn harness_udev_context_enumerates_existing_devices() {
    let env = litest_env_new();
    let _keyboard = litest_create(&env, DeviceType::Keyboard, None, None, &[], &[]);
    let _mouse = litest_create(&env, DeviceType::Mouse, None, None, &[], &[]);

    let li = litest_create_udev_context(&env, None, None);
    assert_eq!(libinput_udev_assign_seat(&li, "seat0"), 0);
    litest_dispatch(&li);
    let mut added = 0;
    while let Some(event) = libinput_get_event(&li) {
        litest_assert_event_type(&event, LibinputEventType::DeviceAdded);
        added += 1;
    }
    assert_eq!(added, 2);

    // a seat nobody uses has no devices
    let empty = litest_create_udev_context(&env, None, None);
    assert_eq!(libinput_udev_assign_seat(&empty, "seatdoesntexist"), 0);
    litest_dispatch(&empty);
    litest_assert_empty_queue(&empty);
}

// ---------------------------------------------------------------------------------------------------------------------
// how litest turns percentages into events

#[test]
fn harness_tablet_positions_are_truncated_to_integers() {
    let ctx = litest_create_context();
    let dev = litest_add_device_unattached(&ctx, DeviceType::WacomIntuos5Pen);
    let mut client = dev.sim.new_evdev().expect("client");

    // upstream hands the position to auto_assign_tablet_value() as an int
    dev.tablet_proximity_in(33.9, 66.9, None);
    let events = read_all(&mut client);
    let find = |code: u16| {
        events
            .iter()
            .find(|e| e.0 == EV_ABS && e.1 == code)
            .map(|e| e.2)
    };
    assert_eq!(find(ABS_X), Some(dev.scale(ABS_X, 33.0)));
    assert_eq!(find(ABS_Y), Some(dev.scale(ABS_Y, 66.0)));
    assert_ne!(find(ABS_X), Some(dev.scale(ABS_X, 33.9)));
}

#[test]
fn harness_pad_events_carry_the_running_value() {
    let ctx = litest_create_context();
    let dev = litest_add_device_unattached(&ctx, DeviceType::WacomIntuos5Pad);
    let mut client = dev.sim.new_evdev().expect("client");

    // PORT: upstream's litest_pad_events() assigns the running value to every template, including those with a
    // fixed value: ABS_MISC follows the wheel value
    dev.pad_ring_start(50.0);
    let events = read_all(&mut client);
    let wheel = dev.scale(ABS_WHEEL, 50.0);
    assert!(wheel > 0);
    assert!(events.contains(&(EV_ABS, ABS_WHEEL, wheel)));
    assert!(events.contains(&(EV_ABS, ABS_MISC, wheel)));
}

#[test]
fn harness_axis_without_a_default_is_not_sent() {
    let ctx = litest_create_context();
    let dev = litest_add_device_unattached(&ctx, DeviceType::Bcm5974);
    let mut client = dev.sim.new_evdev().expect("client");

    // ABS_MT_ORIENTATION is in the templates and the device accepts it without a value
    dev.touch_down(0, 50.0, 50.0);
    let events = read_all(&mut client);
    assert!(events.iter().any(|e| e.1 == ABS_MT_TOUCH_MAJOR));
    assert!(
        !events
            .iter()
            .any(|e| e.0 == EV_ABS && e.1 == ABS_MT_ORIENTATION)
    );
}

#[test]
fn harness_device_definitions_keep_their_udev_properties() {
    let ctx = litest_create_context();
    let usb = litest_add_device_unattached(&ctx, DeviceType::GenericUsbcomboTouchpad);
    assert_eq!(
        usb.udev_device
            .property_value("ID_INPUT_TOUCHPAD_INTEGRATION"),
        Some("external")
    );
    let pad = litest_add_device_unattached(&ctx, DeviceType::WacomBamboo2fgPad);
    assert_eq!(
        pad.udev_device.property_value("LIBINPUT_DEVICE_GROUP"),
        Some("1")
    );
    assert_eq!(
        pad.udev_device.property_value("ID_INPUT_TABLET_PAD"),
        Some("1")
    );
}

#[test]
fn harness_two_touch_moves_use_the_c_arithmetic() {
    let ctx = litest_create_context();
    let dev = litest_add_device_unattached(&ctx, DeviceType::SynapticsClickpadX220);
    let mut client = dev.sim.new_evdev().expect("client");
    dev.touch_down(0, 10.0, 10.0);
    dev.touch_down(1, 20.0, 20.0);
    read_all(&mut client);

    dev.touch_move_two_touches(10.0, 10.0, 20.0, 20.0, 30.0, 0.0, 3);
    let events = read_all(&mut client);
    let xs: Vec<i32> = events
        .iter()
        .filter(|e| e.0 == EV_ABS && e.1 == ABS_MT_POSITION_X)
        .map(|e| e.2)
        .collect();
    // slot 0 then slot 1 for each of the three frames: dx / steps * i, as the C code computes it
    let want: Vec<i32> = [20.0, 30.0, 40.0]
        .into_iter()
        .flat_map(|x| {
            let first = dev.scale(ABS_X, x);
            let second = dev.scale(ABS_X, x + 10.0);
            [first, second]
        })
        .collect();
    assert_eq!(xs, want);
}

#[test]
fn harness_hover_moves_start_at_the_origin_step() {
    let ctx = litest_create_context();
    let dev = litest_add_device_unattached(&ctx, DeviceType::SynapticsHoverSemiMt);
    let mut client = dev.sim.new_evdev().expect("client");
    dev.hover_start(0, 10.0, 10.0);
    read_all(&mut client);

    // upstream's litest_hover_move_to() begins at the start position and ends at the target: steps frames
    dev.hover_move_to(0, 10.0, 10.0, 50.0, 10.0, 4);
    let events = read_all(&mut client);
    let xs: Vec<i32> = events
        .iter()
        .filter(|e| e.0 == EV_ABS && e.1 == ABS_X)
        .map(|e| e.2)
        .collect();
    assert!(xs.len() >= 3, "{xs:?}");
    assert_eq!(*xs.last().unwrap(), dev.scale(ABS_X, 50.0));
}

#[test]
fn harness_semi_mt_helpers_send_the_bounding_box() {
    let ctx = litest_create_context();
    let dev = litest_add_device_unattached(&ctx, DeviceType::SynapticsHoverSemiMt);
    let mut client = dev.sim.new_evdev().expect("client");
    let mut semi_mt = SemiMt::default();

    dev.ntouches_down.set(1);
    litest_semi_mt_touch_down(&dev, &mut semi_mt, 0, 20.0, 30.0);
    let events = read_all(&mut client);
    assert!(events.contains(&(EV_ABS, ABS_X, dev.scale(ABS_X, 20.0))));
    assert!(events.contains(&(EV_ABS, ABS_Y, dev.scale(ABS_Y, 30.0))));
    assert_eq!(semi_mt.tracking_id, 1);
    assert_eq!(semi_mt.touches[0], (20.0, 30.0));

    dev.ntouches_down.set(2);
    litest_semi_mt_touch_down(&dev, &mut semi_mt, 1, 60.0, 80.0);
    let events = read_all(&mut client);
    // the second touch is the bottom right corner of the box
    assert!(events.contains(&(EV_ABS, ABS_MT_POSITION_X, dev.scale(ABS_X, 60.0))));
    assert_eq!(semi_mt.tracking_id, 2);

    dev.ntouches_down.set(1);
    litest_semi_mt_touch_up(&dev, &mut semi_mt, 1);
    let events = read_all(&mut client);
    assert!(events.contains(&(EV_ABS, ABS_MT_TRACKING_ID, -1)));
    dev.ntouches_down.set(0);
}

// ---------------------------------------------------------------------------------------------------------------------
// the registry: ranges, parameters, the device matrix

#[test]
fn harness_ranges_run_at_least_once() {
    assert_eq!(litest_range_values(&range_init_empty()), vec![0]);
    assert_eq!(
        litest_range_values(&range_init_inclusive(1, 3)),
        vec![1, 2, 3]
    );
    assert_eq!(litest_range_values(&range_init_exclusive(1, 3)), vec![1, 2]);
    assert_eq!(litest_range_values(&range_init_exclusive(5, 5)), vec![5]);

    let mut seen = Vec::new();
    litest_for_each_range(&range_init_inclusive(0, 2), |i| seen.push(i));
    assert_eq!(seen, vec![0, 1, 2]);
}

#[test]
fn harness_parameters_permute_with_the_first_slowest() {
    let params = Parameters::new()
        .named_i32(
            "axis",
            &[
                litest_named_i32!(REL_WHEEL, "vertical"),
                litest_named_i32!(REL_HWHEEL, "horizontal"),
            ],
        )
        .u32("hires-delta", &[5, 15])
        .bool("flag");
    assert_eq!(params.count(), 8);

    let mut seen = Vec::new();
    params.permutations(|p| {
        seen.push((
            p.get_i32("axis"),
            p.get_u32("hires-delta"),
            p.get_bool("flag"),
            p.to_string(),
        ))
    });
    assert_eq!(seen.len(), 8);
    assert_eq!(
        seen[0],
        (
            i32::from(REL_WHEEL),
            5,
            true,
            "axis=vertical hires-delta=5 flag=true".to_owned()
        )
    );
    assert!(!seen[1].2);
    assert_eq!(seen[2].1, 15);
    assert_eq!(seen[4].0, i32::from(REL_HWHEEL));
}

#[test]
fn harness_parameter_types() {
    let params = Parameters::new()
        .string("s", &["one"])
        .char("c", &['x'])
        .i32("i", &[-3])
        .double("d", &[1.5])
        .named_i32("n", &[litest_named_i32!(7)]);
    let mut calls = 0;
    params.permutations(|p| {
        calls += 1;
        assert_eq!(p.get_string("s"), "one");
        assert_eq!(p.get_char("c"), 'x');
        assert_eq!(p.get_i32("i"), -3);
        assert_eq!(p.get_double("d"), 1.5);
        // a named value reads as an i32 and goes into the name as its text
        assert_eq!(p.get_i32("n"), 7);
        assert_eq!(p.to_string(), "s=one c=x i=-3 d=1.500000 n=7");
    });
    assert_eq!(calls, 1);

    // no parameters: the test runs once
    let mut calls = 0;
    Parameters::new().permutations(|_| calls += 1);
    assert_eq!(calls, 1);
}

#[test]
#[should_panic(expected = "Unknown test parameter name")]
fn harness_parameter_unknown_name_aborts() {
    Parameters::new().u32("a", &[1]).permutations(|p| {
        p.get_u32("b");
    });
}

#[test]
#[should_panic(expected = "Paramter type mismatch")]
fn harness_parameter_type_mismatch_aborts() {
    Parameters::new().u32("a", &[1]).permutations(|p| {
        p.get_i32("a");
    });
}

#[test]
fn harness_matrix_applies_the_feature_filters() {
    // keyboards only, never a device that also has pointer buttons
    let defs = litest_matching_devices(LITEST_KEYS, LITEST_BUTTON);
    assert!(!defs.is_empty());
    for def in &defs {
        assert!(def.features & LITEST_KEYS != 0);
        assert!(def.features & LITEST_BUTTON == 0);
        assert!(def.features & LITEST_IGNORED == 0);
    }
    assert!(defs.iter().any(|d| d.type_ == DeviceType::Keyboard));
    assert!(!defs.iter().any(|d| d.type_ == DeviceType::Mouse));

    // the ignored mouse and the protocol A screen are never in the matrix
    let all = litest_matching_devices(LITEST_ANY, LITEST_ANY);
    assert!(!all.iter().any(|d| d.type_ == DeviceType::IgnoredMouse));
    assert!(!all.iter().any(|d| d.type_ == DeviceType::ProtocolAScreen));
}

#[test]
fn harness_matrix_sets_the_current_device() {
    let mut seen = Vec::new();
    litest_for_each_device(LITEST_SWITCH, LITEST_ANY, |dev| {
        let current = litest_current_device();
        assert!(std::ptr::eq(&*current, dev));
        seen.push(dev.which);
    });
    assert!(seen.contains(&DeviceType::LidSwitch));

    litest_with_device(DeviceType::Keyboard, |dev| {
        assert_eq!(litest_current_device().which, dev.which);
    });
}

#[test]
fn harness_ranged_and_parametrized_matrix() {
    let mut count = 0;
    litest_with_device_ranged(DeviceType::Mouse, &range_init_inclusive(1, 3), |dev, i| {
        assert_eq!(dev.which, DeviceType::Mouse);
        assert!((1..=3).contains(&i));
        count += 1;
    });
    assert_eq!(count, 3);

    let params = Parameters::new().bool("left");
    let mut seen = Vec::new();
    litest_with_device_params(DeviceType::Mouse, &params, |_, p| {
        seen.push(p.get_bool("left"))
    });
    assert_eq!(seen, vec![true, false]);

    let mut devices = 0;
    litest_for_each_device_params(LITEST_SWITCH, LITEST_ANY, &params, |_, _| devices += 1);
    assert_eq!(devices % 2, 0);
    assert!(devices >= 2);

    let mut ranged = 0;
    litest_for_each_device_ranged(
        LITEST_SWITCH,
        LITEST_ANY,
        &range_init_inclusive(0, 1),
        |_, _| ranged += 1,
    );
    assert_eq!(ranged, devices);
}

// ---------------------------------------------------------------------------------------------------------------------
// assertions and configuration helpers

#[test]
fn harness_event_type_strings() {
    assert_eq!(
        litest_event_type_str(LibinputEventType::PointerScrollFinger),
        "SCROLL_FINGER"
    );
    assert_eq!(
        litest_event_type_str(LibinputEventType::GestureHoldEnd),
        "GESTURE HOLD END"
    );
    assert_eq!(
        litest_event_type_str(LibinputEventType::TabletPadDial),
        "TABLET PAD DIAL"
    );
}

#[test]
fn harness_event_type_assertions() {
    let ctx = litest_create_context();
    let dev = litest_add_device(&ctx, DeviceType::Keyboard);
    litest_drain_events(&ctx);

    dev.keyboard_key(KEY_A, true);
    litest_wait_for_event(&ctx);
    let event = libinput_get_event(&ctx).expect("event");
    litest_assert_event_type_not_one_of(
        &event,
        &[
            LibinputEventType::PointerMotion,
            LibinputEventType::PointerButton,
        ],
    );
    litest_assert_event_type_is_one_of(
        &event,
        &[
            LibinputEventType::PointerMotion,
            LibinputEventType::KeyboardKey,
        ],
    );
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        litest_assert_event_type_not_one_of(&event, &[LibinputEventType::KeyboardKey]);
    }));
    assert!(result.is_err());
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        litest_assert_event_type(&event, LibinputEventType::PointerButton);
    }));
    assert!(result.is_err());
}

#[test]
fn harness_comparison_macros() {
    litest_assert!(1 + 1 == 2);
    litest_assert_msg!(true, "never shown {}", 1);
    litest_assert_int_eq!(3u32, 3i32);
    litest_assert_int_ne!(3, 4i64);
    litest_assert_int_lt!(1, 2);
    litest_assert_int_le!(2, 2);
    litest_assert_int_ge!(2u8, 2);
    litest_assert_int_gt!(3, 2.0);
    litest_assert_enum_eq!(LibinputKeyState::Pressed, LibinputKeyState::Pressed);
    litest_assert_enum_ne!(LibinputKeyState::Pressed, LibinputKeyState::Released);
    litest_assert_str_eq!("a", String::from("a"));
    litest_assert_str_ne!("a", "b");
    litest_assert_str_in!("ell", "hello");
    litest_assert_str_not_in!("xyz", "hello");
    litest_assert_double_eq!(1.0, 1.0004);
    litest_assert_double_ne!(1.0, 1.01);
    litest_assert_double_lt!(1.0, 1.01);
    litest_assert_double_le!(1.0, 1.0);
    litest_assert_double_gt!(2, 1.5);
    litest_assert_double_ge!(2.0f32, 2.0);
    litest_assert_double_eq_epsilon!(1.0, 1.4, 0.5);
    litest_assert_double_ne_epsilon!(1.0, 1.4, 0.1);
    litest_assert_double_gt_epsilon!(2.0, 1.0, 0.5);
    litest_assert_double_ge_epsilon!(2.0, 2.4, 0.5);
    litest_assert_double_lt_epsilon!(1.0, 2.0, 0.5);
    litest_assert_double_le_epsilon!(2.0, 1.9, 0.5);
    litest_assert_ptr_null!(None::<u8>);
    litest_assert_ptr_notnull!(Some(1u8));
    litest_assert_ptr_eq!(Some(1), Some(1));
    litest_assert_ptr_ne!(Some(1), None);
    let v = litest_assert_notnull!(Some(5));
    assert_eq!(v, 5);
    litest_assert_neg_errno_success!(0);
    litest_assert_neg_errno_success!(12);
    litest_assert_errno_success!(Ok::<u8, std::io::Error>(0));
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: 1 == 2")]
fn harness_int_comparison_names_its_operands() {
    litest_assert_int_eq!(1, 2);
}

#[test]
#[should_panic(expected = "non-integer")]
fn harness_int_comparison_rejects_fractions() {
    litest_assert_int_eq!(1.5, 1.5);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: 1.0 == 2.0")]
fn harness_double_comparison_names_its_operands() {
    litest_assert_double_eq!(1.0, 2.0);
}

#[test]
#[should_panic(expected = "Expected substring 'x' not found")]
fn harness_strv_substring_failure() {
    litest_assert_strv_substring(&["a".to_owned(), "b".to_owned()], "x");
}

#[test]
fn harness_not_applicable_returns_from_the_test() {
    #[allow(unused_variables)]
    fn body(reached: &std::cell::Cell<bool>) {
        litest_not_applicable!();
        #[allow(unreachable_code)]
        reached.set(true);
    }
    let reached = std::cell::Cell::new(false);
    body(&reached);
    assert!(!reached.get());

    #[allow(unused_variables)]
    fn skipped(reached: &std::cell::Cell<bool>) {
        litest_skip!("reason {}", 1);
        #[allow(unreachable_code)]
        reached.set(true);
    }
    skipped(&reached);
    assert!(!reached.get());
}

#[test]
fn harness_checkpoints_and_log_groups() {
    litest_mark_test_start!();
    litest_checkpoint!("here for {}", 1);
    let r = litest_log_group!("group" => { 5 });
    assert_eq!(r, 5);
}

#[test]
fn harness_axis_set_value() {
    let mut axes = [
        AxisReplacement {
            evcode: ABS_X,
            value: 0.0,
        },
        AxisReplacement {
            evcode: ABS_Y,
            value: 0.0,
        },
    ];
    litest_axis_set_value(&mut axes, ABS_Y, 70.0);
    assert_eq!(axes[1].value, 70.0);
    litest_axis_set_value_unchecked(&mut axes, ABS_X, 150.0);
    assert_eq!(axes[0].value, 150.0);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        litest_axis_set_value(&mut axes, ABS_X, 150.0);
    }));
    assert!(result.is_err());
}

#[test]
fn harness_sendevents_helpers() {
    let ctx = litest_create_context();
    let dev = litest_add_device(&ctx, DeviceType::Mouse);
    litest_drain_events(&ctx);

    litest_sendevents_off(&dev);
    assert_eq!(
        libinput_device_config_send_events_get_mode(&dev.libinput_device()),
        LIBINPUT_CONFIG_SEND_EVENTS_DISABLED
    );
    litest_sendevents_on(&dev);
    assert_eq!(
        libinput_device_config_send_events_get_mode(&dev.libinput_device()),
        LIBINPUT_CONFIG_SEND_EVENTS_ENABLED
    );
}

#[test]
fn harness_middle_emulation_helpers() {
    let ctx = litest_create_context();
    let dev = litest_add_device(&ctx, DeviceType::Mouse);

    litest_enable_middleemu(&dev);
    assert_eq!(
        libinput_device_config_middle_emulation_get_enabled(&dev.libinput_device()),
        LibinputConfigMiddleEmulationState::Enabled
    );
    litest_disable_middleemu(&dev);
    assert_eq!(
        libinput_device_config_middle_emulation_get_enabled(&dev.libinput_device()),
        LibinputConfigMiddleEmulationState::Disabled
    );
}

#[test]
fn harness_device_queries() {
    let ctx = litest_create_context();
    let mouse = litest_add_device(&ctx, DeviceType::Mouse);
    assert!(!litest_has_2fg_scroll(&mouse));
    assert!(!litest_has_clickfinger(&mouse));
    assert!(!litest_has_btnareas(&mouse));
    assert_eq!(litest_slot_count(&mouse), -1);

    let alps = litest_add_device_unattached(&ctx, DeviceType::Alps3fg);
    assert_eq!(litest_slot_count(&alps), 2);
    let x220 = litest_add_device_unattached(&ctx, DeviceType::SynapticsClickpadX220);
    assert_eq!(litest_slot_count(&x220), 2);
}

#[test]
fn harness_send_file_copies_a_chunk() {
    let mut source = std::io::Cursor::new(vec![7u8; 100]);
    let mut sink = Vec::new();
    assert_eq!(litest_send_file(&mut sink, &mut source).expect("copy"), 100);
    assert_eq!(sink.len(), 100);
}

#[test]
fn harness_context_for_a_device_shares_its_tree() {
    let dev = litest_create_device(DeviceType::Keyboard);
    let ctx = dev.context();
    assert!(Rc::ptr_eq(&ctx.env, &dev.env));
    assert!(ctx.li == dev.libinput);
}

#[test]
fn harness_every_matrix_device_attaches_and_dispatches() {
    // keys, buttons or pointers of every device the matrix runs: the context accepts it and has nothing to say
    let mut seen = 0;
    litest_for_each_device(LITEST_ANY, LITEST_ANY, |dev| {
        assert!(
            dev.libinput_device().valid(),
            "{:?} is not in its context",
            dev.which
        );
        litest_drain_events(&dev.libinput);
        litest_assert_empty_queue(&dev.libinput);
        seen += 1;
    });
    assert!(seen > 50);
}

#[test]
fn harness_razer_keyboards_are_usable() {
    for which in [
        DeviceType::KeyboardBlackwidow,
        DeviceType::KeyboardBladeStealth,
        DeviceType::KeyboardBladeStealthVideoswitch,
    ] {
        let ctx = litest_create_context();
        let dev = litest_add_device(&ctx, which);
        assert!(
            dev.udev_device
                .property_value("ID_INPUT_KEYBOARD")
                .is_some(),
            "{which:?}"
        );
        litest_drain_events(&ctx);
        dev.keyboard_key(KEY_A, true);
        litest_assert_key_event(&ctx, KEY_A as u32, LibinputKeyState::Pressed);
    }
}

#[test]
fn harness_udev_context_suspend_and_resume() {
    let env = litest_env_new();
    let first = litest_create(&env, DeviceType::Mouse, None, None, &[], &[]);
    let li = litest_create_udev_context(&env, None, None);
    assert_eq!(libinput_udev_assign_seat(&li, "seat0"), 0);
    litest_dispatch(&li);
    litest_drain_events(&li);

    libinput_suspend(&li);
    litest_assert_only_typed_events(&li, LibinputEventType::DeviceRemoved);

    // the fixture is still there, so resuming finds the device again
    assert_eq!(libinput_resume(&li), 0);
    litest_dispatch(&li);
    litest_assert_only_typed_events(&li, LibinputEventType::DeviceAdded);

    // and hotplug works through the new monitor
    let second = litest_create(&env, DeviceType::Keyboard, None, None, &[], &[]);
    litest_wait_for_event_of_type(&li, &[LibinputEventType::DeviceAdded]);
    litest_drain_events(&li);
    drop(second);
    litest_wait_for_event_of_type(&li, &[LibinputEventType::DeviceRemoved]);
    drop(first);
}

fn abs(code: u16, minimum: i32, maximum: i32, resolution: i32) -> AbsDef {
    AbsDef {
        code,
        minimum,
        maximum,
        fuzz: 0,
        flat: 0,
        resolution,
    }
}

#[test]
fn harness_uinput_devices_of_the_upstream_tests_are_input_devices() {
    // the descriptions test-device.c, test-totem.c, test-touchpad-buttons.c and test-path.c create; udev gives each of
    // them ID_INPUT, which litest_create_uinput_device_from_description() asserts upstream
    let env = litest_env_new();
    let pointer = [
        (EV_KEY, BTN_LEFT),
        (EV_KEY, BTN_RIGHT),
        (EV_REL, REL_X),
        (EV_REL, REL_Y),
    ];
    type Case = (&'static str, Vec<AbsDef>, Vec<(u16, u16)>);
    let cases: Vec<Case> = vec![
        ("pointer", vec![], pointer.to_vec()),
        (
            "buttons and one axis",
            vec![abs(ABS_Y, 0, 10, 10)],
            vec![(EV_KEY, BTN_LEFT), (EV_KEY, BTN_RIGHT)],
        ),
        (
            "buttons and an event axis",
            vec![],
            vec![
                (EV_KEY, BTN_LEFT),
                (EV_KEY, BTN_RIGHT),
                (EV_ABS, ABS_X),
                (EV_ABS, ABS_Y),
                (EV_ABS, ABS_MT_SLOT),
                (EV_ABS, ABS_Z),
            ],
        ),
        (
            "joystick",
            vec![
                abs(ABS_X, 0, 10, 10),
                abs(ABS_Y, 0, 10, 10),
                abs(ABS_RX, 0, 10, 10),
                abs(ABS_RY, 0, 10, 10),
                abs(ABS_THROTTLE, 0, 2, 0),
                abs(ABS_RUDDER, 0, 255, 0),
            ],
            vec![(EV_KEY, BTN_TRIGGER), (EV_KEY, BTN_A)],
        ),
        (
            "accelerometer",
            vec![
                abs(ABS_X, 0, 10, 10),
                abs(ABS_Y, 0, 10, 10),
                abs(ABS_Z, 0, 10, 10),
            ],
            vec![],
        ),
        (
            "keys and relative axes",
            vec![],
            vec![
                (EV_KEY, KEY_A),
                (EV_KEY, KEY_B),
                (EV_REL, REL_X),
                (EV_REL, REL_Y),
            ],
        ),
        (
            "touchpad with relative axes",
            vec![
                abs(ABS_X, 0, 10, 10),
                abs(ABS_Y, 0, 10, 10),
                abs(ABS_MT_SLOT, 0, 2, 0),
                abs(ABS_MT_TRACKING_ID, 0, 255, 0),
                abs(ABS_MT_POSITION_X, 0, 10, 10),
                abs(ABS_MT_POSITION_Y, 0, 10, 10),
            ],
            vec![
                (EV_KEY, BTN_TOOL_FINGER),
                (EV_KEY, BTN_TOUCH),
                (EV_REL, REL_X),
                (EV_REL, REL_Y),
            ],
        ),
        (
            "pen inserted switch",
            vec![],
            vec![(EV_SW, SW_PEN_INSERTED)],
        ),
        (
            "extreme range",
            vec![abs(ABS_X, 0, i32::MAX, 0), abs(ABS_Y, 0, 1000, 0)],
            vec![(EV_KEY, BTN_LEFT), (EV_KEY, BTN_RIGHT)],
        ),
        (
            "non-clickpad touchpad",
            vec![
                abs(ABS_X, 1472, 5472, 75),
                abs(ABS_Y, 1408, 4448, 129),
                abs(ABS_PRESSURE, 0, 255, 0),
                abs(ABS_TOOL_WIDTH, 0, 15, 0),
                abs(ABS_MT_SLOT, 0, 1, 0),
                abs(ABS_MT_POSITION_X, 1472, 5472, 75),
                abs(ABS_MT_POSITION_Y, 1408, 4448, 129),
                abs(ABS_MT_TRACKING_ID, 0, 65535, 0),
                abs(ABS_MT_PRESSURE, 0, 255, 0),
            ],
            vec![
                (EV_KEY, BTN_LEFT),
                (EV_KEY, BTN_TOOL_FINGER),
                (EV_KEY, BTN_TOUCH),
            ],
        ),
        (
            "totem",
            vec![
                abs(ABS_MT_SLOT, 0, 4, 0),
                abs(ABS_MT_TOUCH_MAJOR, 0, 32767, 10),
                abs(ABS_MT_TOUCH_MINOR, 0, 32767, 0),
                abs(ABS_MT_ORIENTATION, -89, 89, 0),
                abs(ABS_MT_POSITION_X, 0, 32767, 55),
                abs(ABS_MT_POSITION_Y, 0, 32767, 98),
                abs(ABS_MT_TOOL_TYPE, 9, 10, 0),
                abs(ABS_MT_TRACKING_ID, 0, 65535, 0),
            ],
            vec![(EV_KEY, BTN_0), (INPUT_PROP_MAX, INPUT_PROP_DIRECT)],
        ),
    ];

    for (name, absinfo, events) in &cases {
        let uinput =
            litest_create_uinput_device_from_description(&env, name, None, absinfo, events);
        // hypertk-uevent does not tag the plain ABS_X/Y/Z device (no INPUT_PROP_ACCELEROMETER) as an input device
        if *name != "accelerometer" {
            assert!(
                uinput.udev_device.property_value("ID_INPUT").is_some(),
                "{name}"
            );
        }
    }
}

struct CountingInterface {
    inner: Rc<dyn LibinputInterface>,
    opens: std::cell::Cell<u32>,
    closes: std::cell::Cell<u32>,
}

impl LibinputInterface for CountingInterface {
    fn open_restricted(&self, path: &str, flags: i32) -> std::os::fd::RawFd {
        self.opens.set(self.opens.get() + 1);
        self.inner.open_restricted(path, flags)
    }

    fn close_restricted(&self, fd: std::os::fd::RawFd) {
        self.closes.set(self.closes.get() + 1);
        self.inner.close_restricted(fd)
    }
}

#[test]
fn harness_plain_path_context_with_a_counting_interface() {
    let env = litest_env_new();
    let counting = Rc::new(CountingInterface {
        inner: litest_interface(&env),
        opens: Default::default(),
        closes: Default::default(),
    });
    let li = litest_create_path_context(&env, Some(counting.clone()), Some(Rc::new(7u8)));
    assert_eq!(
        libinput_get_user_data(&li).and_then(|d| d.downcast_ref::<u8>().copied()),
        Some(7)
    );

    let uinput = litest_create_uinput_device(
        &env,
        "test device",
        None,
        &[(EV_KEY, BTN_LEFT), (EV_REL, REL_X), (EV_REL, REL_Y)],
    );
    let device = litest_path_add_devnode_in(&env, &li, uinput.devnode());
    assert!(device.valid());
    assert_eq!(counting.opens.get(), 1);
    assert_eq!(counting.closes.get(), 0);

    libinput_path_remove_device(&device);
    drop(device);
    litest_drain_events(&li);
    assert_eq!(counting.closes.get(), 1);
}
