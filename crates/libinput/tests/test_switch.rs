// Ported from libinput 1.31.3 (MIT):
//   test/test-switch.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `litest_add(func, required, excluded)` is `litest_for_each_device(required, excluded, ...)`,
// PORT: `litest_add_for_device(func, which)` is `litest_with_device(which, ...)`, and `litest_with_parameters` plus
// PORT: `litest_add_parametrized` is `litest_for_each_device_params` with a `Parameters` value.
// PORT: `LITEST_NOT_APPLICABLE` is an early return from the closure of one device.
// PORT: `litest_current_device()` is the closure argument.
// PORT: the C tests open the uinput node of the switch with `open()` and `libevdev_new_from_fd()` to read the
// PORT: state the hardware sees; here the `SimDevice` of the harness hands out such a client (`sim.new_evdev()`).

mod support;

use hypertk_evdev::*;
use hypertk_libinput::libinput::*;
use hypertk_libinput::quirks::{Quirk, quirks_get_bool, quirks_get_string};
use support::*;

fn switch_from_i32(v: i32) -> LibinputSwitch {
    match v {
        1 => LibinputSwitch::Lid,
        2 => LibinputSwitch::TabletMode,
        3 => LibinputSwitch::KeypadSlide,
        _ => panic!("unknown switch {v}"),
    }
}

fn switch_param(params: &TestParams) -> LibinputSwitch {
    switch_from_i32(params.get_i32("switch"))
}

/// `litest_with_parameters(params, "switch", 'I', 3, ...)`
fn three_switches() -> Parameters {
    Parameters::new().named_i32(
        "switch",
        &[
            litest_named_i32!(LibinputSwitch::Lid, "lid"),
            litest_named_i32!(LibinputSwitch::TabletMode, "tablet_mode"),
            litest_named_i32!(LibinputSwitch::KeypadSlide, "keypad_slide"),
        ],
    )
}

/// `litest_with_parameters(params, "switch", 'I', 2, ...)`
fn two_switches() -> Parameters {
    Parameters::new().named_i32(
        "switch",
        &[
            litest_named_i32!(LibinputSwitch::Lid, "lid"),
            litest_named_i32!(LibinputSwitch::TabletMode, "tablet_mode"),
        ],
    )
}

fn switch_has_lid(dev: &LitestDevice) -> bool {
    libinput_device_switch_has_switch(&dev.libinput_device(), LibinputSwitch::Lid) > 0
}

fn switch_has_tablet_mode(dev: &LitestDevice) -> bool {
    libinput_device_switch_has_switch(&dev.libinput_device(), LibinputSwitch::TabletMode) > 0
}

fn has_switch(dev: &LitestDevice, sw: LibinputSwitch) -> bool {
    libinput_device_switch_has_switch(&dev.libinput_device(), sw) > 0
}

fn tablet_mode_switch_is_reliable(dev: &LitestDevice) -> bool {
    let is_unreliable = dev
        .quirks
        .as_ref()
        .and_then(|q| quirks_get_bool(q, Quirk::ModelTabletModeSwitchUnreliable))
        .unwrap_or(false);
    !is_unreliable
}

fn lid_switch_is_reliable(dev: &LitestDevice) -> bool {
    dev.quirks
        .as_ref()
        .and_then(|q| quirks_get_string(q, Quirk::AttrLidSwitchReliability))
        .is_some_and(|p| p == "reliable")
}

/// `_litest_context_destroy_ struct libinput *li = litest_create_context()` plus
/// `libinput_path_add_device(li, libevdev_uinput_get_devnode(dev->uinput))`: a second context that sees the same
/// simulated device.
fn second_context_with(dev: &LitestDevice) -> Ctx {
    let first = dev.context();
    let li = litest_create_context_sharing(&first);
    let added = litest_path_add_device(&li, dev);
    assert!(added.valid(), "the second context refused the device");
    li
}

#[test]
fn switch_has_cap() {
    litest_for_each_device(LITEST_SWITCH, LITEST_ANY, |dev| {
        // Need to check for this specific device here because the unreliable tablet mode switch removes the
        // capability too
        if dev.which == DeviceType::TabletModeUnreliable {
            litest_assert!(
                libinput_device_has_capability(
                    &dev.libinput_device(),
                    LibinputDeviceCapability::Switch
                ) == 0
            );
            litest_not_applicable!();
        }

        litest_assert!(
            libinput_device_has_capability(
                &dev.libinput_device(),
                LibinputDeviceCapability::Switch
            ) != 0
        );
    });
}

#[test]
fn switch_has_lid_switch() {
    litest_for_each_device(LITEST_SWITCH, LITEST_ANY, |dev| {
        if !dev.evdev().has_event_code(EV_SW, SW_LID) {
            litest_not_applicable!();
        }

        litest_assert_int_eq!(
            libinput_device_switch_has_switch(&dev.libinput_device(), LibinputSwitch::Lid),
            1
        );
    });
}

#[test]
fn switch_has_tablet_mode_switch() {
    litest_for_each_device(LITEST_SWITCH, LITEST_ANY, |dev| {
        if !dev.evdev().has_event_code(EV_SW, SW_TABLET_MODE) {
            litest_not_applicable!();
        }

        let has_switch =
            libinput_device_switch_has_switch(&dev.libinput_device(), LibinputSwitch::TabletMode);

        if !tablet_mode_switch_is_reliable(dev) {
            litest_assert_int_ne!(has_switch, 1);
        } else {
            litest_assert_int_eq!(has_switch, 1);
        }
    });
}

#[test]
fn switch_has_keypad_slide_switch() {
    litest_for_each_device(LITEST_SWITCH, LITEST_ANY, |dev| {
        if !dev.evdev().has_event_code(EV_SW, SW_KEYPAD_SLIDE) {
            litest_not_applicable!();
        }

        litest_assert_int_eq!(
            libinput_device_switch_has_switch(&dev.libinput_device(), LibinputSwitch::KeypadSlide),
            1
        );
    });
}

#[test]
fn switch_toggle() {
    litest_for_each_device_params(
        LITEST_SWITCH,
        LITEST_ANY,
        &three_switches(),
        |dev, params| {
            let li = &dev.libinput;
            let sw = switch_param(params);

            litest_drain_events(li);

            litest_grab_device(dev);
            dev.switch_action(sw, LibinputSwitchState::On);
            litest_dispatch(li);

            if has_switch(dev, sw) {
                let event = libinput_get_event(li).expect("a switch event");
                litest_is_switch_event(&event, sw, LibinputSwitchState::On);
            } else {
                litest_assert_empty_queue(li);
            }

            dev.switch_action(sw, LibinputSwitchState::Off);
            litest_dispatch(li);

            if has_switch(dev, sw) {
                let event = libinput_get_event(li).expect("a switch event");
                litest_is_switch_event(&event, sw, LibinputSwitchState::Off);
            }

            litest_assert_empty_queue(li);
            litest_ungrab_device(dev);
        },
    );
}

#[test]
fn switch_toggle_double() {
    litest_for_each_device_params(
        LITEST_SWITCH,
        LITEST_ANY,
        &three_switches(),
        |dev, params| {
            let li = &dev.libinput;
            let sw = switch_param(params);

            if !has_switch(dev, sw) {
                litest_not_applicable!();
            }

            litest_drain_events(li);

            litest_grab_device(dev);
            dev.switch_action(sw, LibinputSwitchState::On);
            litest_dispatch(li);

            let event = libinput_get_event(li).expect("a switch event");
            litest_is_switch_event(&event, sw, LibinputSwitchState::On);
            drop(event);

            // This will be filtered by the kernel, so this test is a bit useless
            dev.switch_action(sw, LibinputSwitchState::On);
            litest_dispatch(li);

            litest_assert_empty_queue(li);
            litest_ungrab_device(dev);
        },
    );
}

#[test]
fn switch_down_on_init() {
    litest_for_each_device_params(
        LITEST_SWITCH,
        LITEST_ANY,
        &three_switches(),
        |dev, params| {
            let sw = switch_param(params);

            if !has_switch(dev, sw) {
                litest_not_applicable!();
            }

            if sw == LibinputSwitch::Lid && !lid_switch_is_reliable(dev) {
                litest_not_applicable!();
            }

            litest_grab_device(dev);
            dev.switch_action(sw, LibinputSwitchState::On);
            litest_ungrab_device(dev);

            // need separate context to test
            let li = second_context_with(dev);
            litest_dispatch(&li);

            litest_wait_for_event_of_type(&li, &[LibinputEventType::SwitchToggle]);
            let event = libinput_get_event(&li).expect("a switch event");
            litest_is_switch_event(&event, sw, LibinputSwitchState::On);
            drop(event);

            while let Some(event) = libinput_get_event(&li) {
                litest_assert_enum_ne!(
                    libinput_event_get_type(&event),
                    LibinputEventType::SwitchToggle
                );
            }

            dev.switch_action(sw, LibinputSwitchState::Off);
            litest_dispatch(&li);
            let event = libinput_get_event(&li).expect("a switch event");
            litest_is_switch_event(&event, sw, LibinputSwitchState::Off);
            drop(event);
            litest_assert_empty_queue(&li);
        },
    );
}

/// The body of `switch_not_down_on_init`; the upstream test uses the lid whatever its parameter is.
fn switch_not_down_on_init_body(dev: &LitestDevice) {
    let sw = LibinputSwitch::Lid;

    if !has_switch(dev, sw) {
        litest_not_applicable!();
    }

    if sw == LibinputSwitch::Lid && lid_switch_is_reliable(dev) {
        litest_not_applicable!();
    }

    litest_grab_device(dev);
    dev.switch_action(sw, LibinputSwitchState::On);
    litest_ungrab_device(dev);

    // need separate context to test
    let li = second_context_with(dev);
    litest_dispatch(&li);

    while let Some(event) = libinput_get_event(&li) {
        litest_assert_enum_ne!(
            libinput_event_get_type(&event),
            LibinputEventType::SwitchToggle
        );
    }

    dev.switch_action(sw, LibinputSwitchState::Off);
    litest_assert_empty_queue(&li);
}

#[test]
fn switch_not_down_on_init() {
    // registered once plain and once for every value of the "switch" parameter
    litest_for_each_device(LITEST_SWITCH, LITEST_ANY, switch_not_down_on_init_body);
    litest_for_each_device_params(
        LITEST_SWITCH,
        LITEST_ANY,
        &three_switches(),
        |dev, _params| switch_not_down_on_init_body(dev),
    );
}

/// `static inline struct litest_device *switch_init_paired_touchpad(struct libinput *li)`
fn switch_init_paired_touchpad(li: &Ctx) -> LitestDevice {
    let which = DeviceType::SynapticsI2c;

    litest_add_device(li, which)
}

#[test]
fn switch_disable_touchpad() {
    litest_for_each_device_params(LITEST_SWITCH, LITEST_ANY, &two_switches(), |sw, params| {
        let li = sw.context();
        let which = switch_param(params);
        if !has_switch(sw, which) {
            litest_not_applicable!();
        }

        let touchpad = switch_init_paired_touchpad(&li);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        litest_grab_device(sw);

        // switch is on - no events
        sw.switch_action(which, LibinputSwitchState::On);
        litest_assert_only_typed_events(&li, LibinputEventType::SwitchToggle);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_assert_empty_queue(&li);

        // switch is off - motion events
        sw.switch_action(which, LibinputSwitchState::Off);
        litest_assert_only_typed_events(&li, LibinputEventType::SwitchToggle);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        litest_device_destroy(touchpad);
        litest_ungrab_device(sw);
    });
}

#[test]
fn switch_disable_touchpad_during_touch() {
    litest_for_each_device_params(LITEST_SWITCH, LITEST_ANY, &two_switches(), |sw, params| {
        let li = sw.context();
        let which = switch_param(params);
        if !has_switch(sw, which) {
            litest_not_applicable!();
        }

        let touchpad = switch_init_paired_touchpad(&li);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 5);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        litest_grab_device(sw);
        sw.switch_action(which, LibinputSwitchState::On);
        litest_assert_only_typed_events(&li, LibinputEventType::SwitchToggle);
        litest_ungrab_device(sw);

        touchpad.touch_move_to(0, 70.0, 50.0, 50.0, 50.0, 5);
        touchpad.touch_up(0);
        litest_assert_empty_queue(&li);

        litest_device_destroy(touchpad);
    });
}

#[test]
fn switch_disable_touchpad_edge_scroll() {
    litest_for_each_device_params(LITEST_SWITCH, LITEST_ANY, &two_switches(), |sw, params| {
        let li = sw.context();
        let which = switch_param(params);
        if !has_switch(sw, which) {
            litest_not_applicable!();
        }

        let touchpad = switch_init_paired_touchpad(&li);
        litest_enable_edge_scroll(&touchpad);

        litest_drain_events(&li);

        litest_grab_device(sw);
        sw.switch_action(which, LibinputSwitchState::On);
        litest_assert_only_typed_events(&li, LibinputEventType::SwitchToggle);
        litest_ungrab_device(sw);

        touchpad.touch_down(0, 99.0, 20.0);
        litest_dispatch(&li);
        litest_timeout_edgescroll(&li);
        litest_dispatch(&li);
        litest_assert_empty_queue(&li);

        touchpad.touch_move_to(0, 99.0, 20.0, 99.0, 80.0, 60);
        litest_dispatch(&li);
        litest_assert_empty_queue(&li);

        touchpad.touch_move_to(0, 99.0, 80.0, 99.0, 20.0, 60);
        touchpad.touch_up(0);
        litest_dispatch(&li);
        litest_assert_empty_queue(&li);

        litest_device_destroy(touchpad);
    });
}

#[test]
fn switch_disable_touchpad_edge_scroll_interrupt() {
    litest_for_each_device_params(LITEST_SWITCH, LITEST_ANY, &two_switches(), |sw, params| {
        let li = sw.context();
        let which = switch_param(params);
        if !has_switch(sw, which) {
            litest_not_applicable!();
        }

        let touchpad = switch_init_paired_touchpad(&li);
        litest_enable_edge_scroll(&touchpad);

        litest_drain_events(&li);

        touchpad.touch_down(0, 99.0, 20.0);
        litest_dispatch(&li);
        litest_timeout_edgescroll(&li);
        touchpad.touch_move_to(0, 99.0, 20.0, 99.0, 30.0, 10);
        litest_dispatch(&li);
        litest_assert_only_axis_events(&li, LibinputEventType::PointerScrollFinger);

        litest_grab_device(sw);
        sw.switch_action(which, LibinputSwitchState::On);
        litest_ungrab_device(sw);
        litest_dispatch(&li);

        litest_assert_axis_end_sequence(
            &li,
            LibinputEventType::PointerScrollFinger,
            LibinputPointerAxis::ScrollVertical,
            LibinputPointerAxisSource::Finger,
        );

        let event = libinput_get_event(&li).expect("a switch event");
        litest_is_switch_event(&event, which, LibinputSwitchState::On);
        drop(event);

        litest_device_destroy(touchpad);
    });
}

#[test]
fn switch_disable_touchpad_already_open() {
    litest_for_each_device_params(LITEST_SWITCH, LITEST_ANY, &two_switches(), |sw, params| {
        let li = sw.context();
        let which = switch_param(params);
        if !has_switch(sw, which) {
            litest_not_applicable!();
        }

        let touchpad = switch_init_paired_touchpad(&li);

        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        // default: switch is off - motion events
        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        // disable switch - motion events
        sw.switch_action(which, LibinputSwitchState::Off);
        litest_assert_empty_queue(&li);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        litest_device_destroy(touchpad);
    });
}

#[test]
fn switch_dont_resume_disabled_touchpad() {
    litest_for_each_device_params(LITEST_SWITCH, LITEST_ANY, &two_switches(), |sw, params| {
        let li = sw.context();
        let which = switch_param(params);
        if !has_switch(sw, which) {
            litest_not_applicable!();
        }

        let touchpad = switch_init_paired_touchpad(&li);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        libinput_device_config_send_events_set_mode(
            &touchpad.libinput_device(),
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED,
        );
        litest_drain_events(&li);

        // switch is on - no events
        litest_grab_device(sw);
        sw.switch_action(which, LibinputSwitchState::On);
        litest_ungrab_device(sw);
        litest_assert_only_typed_events(&li, LibinputEventType::SwitchToggle);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_assert_empty_queue(&li);

        // switch is off but but tp is still disabled
        sw.switch_action(which, LibinputSwitchState::Off);
        litest_assert_only_typed_events(&li, LibinputEventType::SwitchToggle);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_assert_empty_queue(&li);

        litest_device_destroy(touchpad);
    });
}

#[test]
fn switch_dont_resume_disabled_touchpad_external_mouse() {
    litest_for_each_device_params(LITEST_SWITCH, LITEST_ANY, &two_switches(), |sw, params| {
        let li = sw.context();
        let which = switch_param(params);
        if !has_switch(sw, which) {
            litest_not_applicable!();
        }

        let touchpad = switch_init_paired_touchpad(&li);
        let mouse = litest_add_device(&li, DeviceType::Mouse);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        libinput_device_config_send_events_set_mode(
            &touchpad.libinput_device(),
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED_ON_EXTERNAL_MOUSE,
        );
        litest_drain_events(&li);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_assert_empty_queue(&li);

        // switch is on - no events
        litest_grab_device(sw);
        sw.switch_action(which, LibinputSwitchState::On);
        litest_ungrab_device(sw);
        litest_assert_only_typed_events(&li, LibinputEventType::SwitchToggle);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_assert_empty_queue(&li);

        // switch is off but but tp is still disabled
        sw.switch_action(which, LibinputSwitchState::Off);
        litest_assert_only_typed_events(&li, LibinputEventType::SwitchToggle);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_assert_empty_queue(&li);

        litest_device_destroy(touchpad);
        litest_device_destroy(mouse);
    });
}

#[test]
fn lid_open_on_key() {
    litest_for_each_device(LITEST_SWITCH, LITEST_ANY, |sw| {
        let li = sw.context();

        if !switch_has_lid(sw) {
            litest_not_applicable!();
        }

        let keyboard = litest_add_device(&li, DeviceType::Keyboard);

        litest_grab_device(sw);
        for _i in 0..3 {
            sw.switch_action(LibinputSwitch::Lid, LibinputSwitchState::On);
            litest_drain_events(&li);

            keyboard.event(EV_KEY, KEY_A, 1);
            keyboard.event(EV_SYN, SYN_REPORT, 0);
            keyboard.event(EV_KEY, KEY_A, 0);
            keyboard.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(&li);

            let event = libinput_get_event(&li).expect("a switch event");
            litest_is_switch_event(&event, LibinputSwitch::Lid, LibinputSwitchState::Off);
            drop(event);

            litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

            sw.switch_action(LibinputSwitch::Lid, LibinputSwitchState::Off);
            litest_assert_empty_queue(&li);
        }
        litest_ungrab_device(sw);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn lid_open_on_key_touchpad_enabled() {
    litest_for_each_device(LITEST_SWITCH, LITEST_ANY, |sw| {
        let li = sw.context();

        if !switch_has_lid(sw) {
            litest_not_applicable!();
        }

        let keyboard = litest_add_device(&li, DeviceType::Keyboard);
        let touchpad = litest_add_device(&li, DeviceType::SynapticsI2c);

        litest_disable_hold_gestures(&touchpad.libinput_device());

        litest_grab_device(sw);
        sw.switch_action(LibinputSwitch::Lid, LibinputSwitchState::On);
        litest_ungrab_device(sw);
        litest_drain_events(&li);

        keyboard.event(EV_KEY, KEY_A, 1);
        keyboard.event(EV_SYN, SYN_REPORT, 0);
        keyboard.event(EV_KEY, KEY_A, 0);
        keyboard.event(EV_SYN, SYN_REPORT, 0);
        litest_drain_events(&li);
        litest_timeout_dwt_long(&li);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 70.0, 10);
        touchpad.touch_up(0);
        litest_dispatch(&li);

        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        litest_device_destroy(keyboard);
        litest_device_destroy(touchpad);
    });
}

/// The body of `switch_suspend_with_*`: the context, the switch device of the parameter.
fn suspend_switch_device(li: &Ctx, which: LibinputSwitch) -> LitestDevice {
    match which {
        LibinputSwitch::Lid => litest_add_device(li, DeviceType::LidSwitch),
        LibinputSwitch::TabletMode => litest_add_device(li, DeviceType::ThinkpadExtrabuttons),
        LibinputSwitch::KeypadSlide => litest_add_device(li, DeviceType::KeypadSlideSwitch),
    }
}

#[test]
fn switch_suspend_with_keyboard() {
    litest_for_each_params(&two_switches(), |params| {
        let which = switch_param(params);

        let li = litest_create_context();

        let sw = suspend_switch_device(&li, which);

        litest_dispatch(&li);

        let keyboard = litest_add_device(&li, DeviceType::Keyboard);
        litest_dispatch(&li);

        litest_grab_device(&sw);
        sw.switch_action(which, LibinputSwitchState::On);
        litest_drain_events(&li);
        sw.switch_action(which, LibinputSwitchState::Off);
        litest_drain_events(&li);
        litest_ungrab_device(&sw);

        litest_device_destroy(keyboard);
        litest_drain_events(&li);

        litest_device_destroy(sw);
        litest_dispatch(&li);
    });
}

#[test]
fn switch_suspend_with_touchpad() {
    litest_for_each_params(&two_switches(), |params| {
        let which = switch_param(params);

        let li = litest_create_context();

        let sw = match which {
            LibinputSwitch::Lid => litest_add_device(&li, DeviceType::LidSwitch),
            LibinputSwitch::TabletMode => litest_add_device(&li, DeviceType::ThinkpadExtrabuttons),
            _ => unreachable!("abort()"),
        };

        litest_drain_events(&li);

        let touchpad = litest_add_device(&li, DeviceType::SynapticsI2c);
        litest_drain_events(&li);

        litest_grab_device(&sw);
        sw.switch_action(which, LibinputSwitchState::On);
        litest_drain_events(&li);
        sw.switch_action(which, LibinputSwitchState::Off);
        litest_drain_events(&li);
        litest_ungrab_device(&sw);

        litest_device_destroy(sw);
        litest_drain_events(&li);
        litest_device_destroy(touchpad);
        litest_drain_events(&li);
    });
}

/// Expects the `EV_SW` update and the `SYN_REPORT` of the hardware after libinput wrote the lid state back, then
/// nothing (`-EAGAIN`).
fn assert_hw_lid_update(evdev: &mut Evdev) {
    let (rc, event) = evdev.next_event(ReadFlag::NORMAL).expect("an event");
    litest_assert_enum_eq!(rc, ReadStatus::Success);
    litest_assert_int_eq!(event.type_, EV_SW);
    litest_assert_int_eq!(event.code, SW_LID);
    litest_assert_int_eq!(event.value, 0);
    let (rc, event) = evdev.next_event(ReadFlag::NORMAL).expect("an event");
    litest_assert_enum_eq!(rc, ReadStatus::Success);
    litest_assert_int_eq!(event.type_, EV_SYN);
    litest_assert_int_eq!(event.code, SYN_REPORT);
    litest_assert_int_eq!(event.value, 0);
    let rc = evdev.next_event(ReadFlag::NORMAL);
    litest_assert_enum_eq!(rc.err(), Some(rustix::io::Errno::AGAIN));
}

#[test]
fn lid_update_hw_on_key() {
    litest_with_device(DeviceType::LidSwitchSurface3, |sw| {
        let li = sw.context();

        if !switch_has_lid(sw) {
            litest_not_applicable!();
        }

        let keyboard = litest_add_device(&li, DeviceType::Keyboard);

        litest_grab_device(sw);
        sw.switch_action(LibinputSwitch::Lid, LibinputSwitchState::On);
        litest_drain_events(&li);
        litest_ungrab_device(sw);

        // Separate direct libevdev context to check if the HW event goes through
        let mut evdev =
            litest_assert_errno_success!(sw.sim.new_evdev().map_err(std::io::Error::from));
        litest_assert_int_eq!(evdev.get_event_value(EV_SW, SW_LID), 1);

        // Typing on the keyboard should trigger a lid open event
        keyboard.event(EV_KEY, KEY_A, 1);
        keyboard.event(EV_SYN, SYN_REPORT, 0);
        keyboard.event(EV_KEY, KEY_A, 0);
        keyboard.event(EV_SYN, SYN_REPORT, 0);
        litest_drain_events(&li);

        assert_hw_lid_update(&mut evdev);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn lid_update_hw_on_key_closed_on_init() {
    litest_with_device(DeviceType::LidSwitchSurface3, |sw| {
        litest_grab_device(sw);
        sw.switch_action(LibinputSwitch::Lid, LibinputSwitchState::On);
        litest_ungrab_device(sw);

        // Separate direct libevdev context to check if the HW event goes through
        let mut evdev =
            litest_assert_errno_success!(sw.sim.new_evdev().map_err(std::io::Error::from));
        litest_assert_int_eq!(evdev.get_event_value(EV_SW, SW_LID), 1);

        let keyboard = litest_add_device(&sw.context(), DeviceType::Keyboard);

        // separate context for the right state on init
        let li = litest_create_context_sharing(&sw.context());
        litest_path_add_device(&li, sw);
        litest_path_add_device(&li, &keyboard);

        // don't expect a switch waiting for us, this is run for an unreliable device
        while libinput_next_event_type(&li) != LibinputEventType::None {
            litest_assert_enum_ne!(
                libinput_next_event_type(&li),
                LibinputEventType::SwitchToggle
            );
            drop(libinput_get_event(&li));
        }

        keyboard.event(EV_KEY, KEY_A, 1);
        keyboard.event(EV_SYN, SYN_REPORT, 0);
        keyboard.event(EV_KEY, KEY_A, 0);
        keyboard.event(EV_SYN, SYN_REPORT, 0);
        // No switch event, we're still in vanilla (open) state
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        // Make sure kernel state has updated
        assert_hw_lid_update(&mut evdev);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn lid_update_hw_on_key_multiple_keyboards() {
    litest_with_device(DeviceType::LidSwitchSurface3, |sw| {
        let li = sw.context();

        if !switch_has_lid(sw) {
            litest_not_applicable!();
        }

        let keyboard1 = litest_add_device(&li, DeviceType::KeyboardBladeStealthVideoswitch);
        litest_dispatch(&li);

        let keyboard2 = litest_add_device(&li, DeviceType::KeyboardBladeStealth);
        litest_dispatch(&li);

        litest_grab_device(sw);
        sw.switch_action(LibinputSwitch::Lid, LibinputSwitchState::On);
        litest_drain_events(&li);
        litest_ungrab_device(sw);

        // Separate direct libevdev context to check if the HW event goes through
        let mut evdev =
            litest_assert_errno_success!(sw.sim.new_evdev().map_err(std::io::Error::from));
        litest_assert_int_eq!(evdev.get_event_value(EV_SW, SW_LID), 1);

        // Typing on the second keyboard should trigger a lid open event
        keyboard2.event(EV_KEY, KEY_A, 1);
        keyboard2.event(EV_SYN, SYN_REPORT, 0);
        keyboard2.event(EV_KEY, KEY_A, 0);
        keyboard2.event(EV_SYN, SYN_REPORT, 0);
        litest_drain_events(&li);

        assert_hw_lid_update(&mut evdev);

        litest_device_destroy(keyboard1);
        litest_device_destroy(keyboard2);
    });
}

#[test]
fn lid_key_press() {
    litest_with_device(DeviceType::GpioKeys, |sw| {
        let li = sw.context();

        litest_drain_events(&li);

        sw.keyboard_key(KEY_VOLUMEUP, true);
        sw.keyboard_key(KEY_VOLUMEUP, false);
        litest_dispatch(&li);

        // Check that we're routing key events from a lid device too
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);
    });
}

#[test]
fn tablet_mode_disable_touchpad_on_init() {
    litest_for_each_device(LITEST_SWITCH, LITEST_ANY, |sw| {
        let li = sw.context();

        if !switch_has_tablet_mode(sw) {
            litest_not_applicable!();
        }

        litest_grab_device(sw);
        sw.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::On);
        litest_drain_events(&li);

        // touchpad comes with switch already on - no events
        let touchpad = switch_init_paired_touchpad(&li);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_assert_empty_queue(&li);

        sw.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::Off);
        litest_assert_only_typed_events(&li, LibinputEventType::SwitchToggle);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);
        litest_ungrab_device(sw);

        litest_device_destroy(touchpad);
    });
}

#[test]
fn tablet_mode_disable_touchpad_on_resume() {
    litest_for_each_device(LITEST_SWITCH, LITEST_ANY, |sw| {
        let li = sw.context();
        let mut have_switch_toggle = false;

        if !switch_has_tablet_mode(sw) {
            litest_not_applicable!();
        }

        let touchpad = switch_init_paired_touchpad(&li);
        litest_disable_tap(&touchpad.libinput_device());
        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(&li);

        libinput_suspend(&li);
        sw.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::On);
        litest_drain_events(&li);
        libinput_resume(&li);
        litest_dispatch(&li);

        while let Some(event) = libinput_get_event(&li) {
            let type_ = libinput_event_get_type(&event);
            match type_ {
                LibinputEventType::DeviceAdded => {}
                LibinputEventType::SwitchToggle => {
                    litest_is_switch_event(
                        &event,
                        LibinputSwitch::TabletMode,
                        LibinputSwitchState::On,
                    );
                    have_switch_toggle = true;
                }
                _ => litest_abort_msg!("Unexpected event type"),
            }
        }

        litest_assert!(have_switch_toggle);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_assert_empty_queue(&li);

        sw.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::Off);
        litest_dispatch(&li);
        let event = libinput_get_event(&li).expect("a switch event");
        litest_is_switch_event(&event, LibinputSwitch::TabletMode, LibinputSwitchState::Off);
        drop(event);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_dispatch(&li);
        litest_drain_events_of_type(
            &li,
            &[
                LibinputEventType::GestureHoldBegin,
                LibinputEventType::GestureHoldEnd,
            ],
        );
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        litest_device_destroy(touchpad);
    });
}

#[test]
fn tablet_mode_enable_touchpad_on_resume() {
    litest_for_each_device(LITEST_SWITCH, LITEST_ANY, |sw| {
        let li = sw.context();

        if !switch_has_tablet_mode(sw) {
            litest_not_applicable!();
        }

        let touchpad = switch_init_paired_touchpad(&li);
        litest_disable_tap(&touchpad.libinput_device());
        litest_drain_events(&li);

        sw.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::On);
        libinput_suspend(&li);
        litest_drain_events(&li);

        sw.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::Off);

        libinput_resume(&li);
        litest_dispatch(&li);

        litest_assert_only_typed_events(&li, LibinputEventType::DeviceAdded);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_drain_events_of_type(
            &li,
            &[
                LibinputEventType::GestureHoldBegin,
                LibinputEventType::GestureHoldEnd,
            ],
        );
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        sw.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::On);
        litest_dispatch(&li);
        let event = libinput_get_event(&li).expect("a switch event");
        litest_is_switch_event(&event, LibinputSwitch::TabletMode, LibinputSwitchState::On);
        drop(event);

        touchpad.touch_down(0, 50.0, 50.0);
        touchpad.touch_move_to(0, 50.0, 50.0, 70.0, 50.0, 10);
        touchpad.touch_up(0);
        litest_assert_empty_queue(&li);

        litest_device_destroy(touchpad);
    });
}

#[test]
fn tablet_mode_disable_keyboard() {
    litest_for_each_device(LITEST_SWITCH, LITEST_ANY, |sw| {
        let li = sw.context();

        if !switch_has_tablet_mode(sw) {
            litest_not_applicable!();
        }

        let keyboard = litest_add_device(&li, DeviceType::Keyboard);
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        keyboard.keyboard_key(KEY_B, true); // KEY_B down but not up
        litest_dispatch(&li);

        litest_assert_key_event(&li, KEY_A.into(), LibinputKeyState::Pressed);
        litest_assert_key_event(&li, KEY_A.into(), LibinputKeyState::Released);
        litest_assert_key_event(&li, KEY_B.into(), LibinputKeyState::Pressed); // KEY_B down but not up

        sw.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::On);

        // The key currently down must be released
        litest_assert_key_event(&li, KEY_B.into(), LibinputKeyState::Released);
        litest_assert_switch_event(&li, LibinputSwitch::TabletMode, LibinputSwitchState::On);
        litest_assert_empty_queue(&li);

        keyboard.keyboard_key(KEY_B, false); // release the kernel device
        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_assert_empty_queue(&li);

        sw.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::Off);
        litest_assert_switch_event(&li, LibinputSwitch::TabletMode, LibinputSwitchState::Off);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        keyboard.keyboard_key(KEY_B, true);
        keyboard.keyboard_key(KEY_B, false);
        litest_assert_key_event(&li, KEY_A.into(), LibinputKeyState::Pressed);
        litest_assert_key_event(&li, KEY_A.into(), LibinputKeyState::Released);
        litest_assert_key_event(&li, KEY_B.into(), LibinputKeyState::Pressed);
        litest_assert_key_event(&li, KEY_B.into(), LibinputKeyState::Released);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn tablet_mode_disable_keyboard_on_init() {
    litest_for_each_device(LITEST_SWITCH, LITEST_ANY, |sw| {
        let li = sw.context();

        if !switch_has_tablet_mode(sw) {
            litest_not_applicable!();
        }

        sw.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::On);
        litest_drain_events(&li);

        // keyboard comes with switch already on - no events
        let keyboard = litest_add_device(&li, DeviceType::Keyboard);
        litest_drain_events(&li);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_assert_empty_queue(&li);

        sw.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::Off);
        litest_assert_only_typed_events(&li, LibinputEventType::SwitchToggle);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn tablet_mode_disable_keyboard_on_resume() {
    litest_for_each_device(LITEST_SWITCH, LITEST_ANY, |sw| {
        let li = sw.context();
        let mut have_switch_toggle = false;

        if !switch_has_tablet_mode(sw) {
            litest_not_applicable!();
        }

        let keyboard = litest_add_device(&li, DeviceType::Keyboard);
        litest_drain_events(&li);
        libinput_suspend(&li);

        // We cannot grab this device because libinput doesn't have an open fd to this device, we need an
        // independent grab.
        let mut grabber =
            litest_assert_errno_success!(sw.sim.new_evdev().map_err(std::io::Error::from));
        litest_assert_errno_success!(grabber.grab(GrabMode::Grab).map_err(std::io::Error::from));
        sw.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::On);
        litest_assert_errno_success!(grabber.grab(GrabMode::Ungrab).map_err(std::io::Error::from));
        litest_drain_events(&li);

        libinput_resume(&li);
        litest_dispatch(&li);

        while let Some(event) = libinput_get_event(&li) {
            let type_ = libinput_event_get_type(&event);
            match type_ {
                LibinputEventType::DeviceAdded => {}
                LibinputEventType::SwitchToggle => {
                    litest_is_switch_event(
                        &event,
                        LibinputSwitch::TabletMode,
                        LibinputSwitchState::On,
                    );
                    have_switch_toggle = true;
                }
                _ => litest_abort_msg!("Unexpected event type"),
            }
        }

        litest_assert!(have_switch_toggle);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_assert_empty_queue(&li);

        litest_grab_device(sw);
        sw.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::Off);
        litest_ungrab_device(sw);
        litest_assert_only_typed_events(&li, LibinputEventType::SwitchToggle);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn tablet_mode_enable_keyboard_on_resume() {
    litest_for_each_device(LITEST_SWITCH, LITEST_ANY, |sw| {
        let li = sw.context();

        if !switch_has_tablet_mode(sw) {
            litest_not_applicable!();
        }

        let keyboard = litest_add_device(&li, DeviceType::Keyboard);
        litest_grab_device(sw);
        sw.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::On);
        litest_drain_events(&li);
        litest_ungrab_device(sw);
        libinput_suspend(&li);
        litest_drain_events(&li);

        sw.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::Off);

        libinput_resume(&li);
        litest_dispatch(&li);
        litest_assert_only_typed_events(&li, LibinputEventType::DeviceAdded);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

        sw.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::On);
        litest_assert_only_typed_events(&li, LibinputEventType::SwitchToggle);

        keyboard.keyboard_key(KEY_A, true);
        keyboard.keyboard_key(KEY_A, false);
        litest_assert_empty_queue(&li);

        litest_device_destroy(keyboard);
    });
}

#[test]
fn tablet_mode_disable_trackpoint() {
    litest_for_each_device(LITEST_SWITCH, LITEST_ANY, |sw| {
        let li = sw.context();

        if !switch_has_tablet_mode(sw) {
            litest_not_applicable!();
        }

        let trackpoint = litest_add_device(&li, DeviceType::Trackpoint);
        litest_drain_events(&li);

        trackpoint.event(EV_REL, REL_Y, -1);
        trackpoint.event(EV_SYN, SYN_REPORT, 0);
        trackpoint.event(EV_REL, REL_Y, -1);
        trackpoint.event(EV_SYN, SYN_REPORT, 0);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);

        litest_grab_device(sw);
        sw.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::On);
        litest_drain_events(&li);

        trackpoint.event(EV_REL, REL_Y, -1);
        trackpoint.event(EV_SYN, SYN_REPORT, 0);
        trackpoint.event(EV_REL, REL_Y, -1);
        trackpoint.event(EV_SYN, SYN_REPORT, 0);
        litest_assert_empty_queue(&li);

        sw.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::Off);
        litest_assert_only_typed_events(&li, LibinputEventType::SwitchToggle);

        trackpoint.event(EV_REL, REL_Y, -1);
        trackpoint.event(EV_SYN, SYN_REPORT, 0);
        trackpoint.event(EV_REL, REL_Y, -1);
        trackpoint.event(EV_SYN, SYN_REPORT, 0);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);
        litest_ungrab_device(sw);

        litest_device_destroy(trackpoint);
    });
}

#[test]
fn tablet_mode_disable_trackpoint_on_init() {
    litest_for_each_device(LITEST_SWITCH, LITEST_ANY, |sw| {
        let li = sw.context();

        if !switch_has_tablet_mode(sw) {
            litest_not_applicable!();
        }

        litest_grab_device(sw);
        sw.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::On);
        litest_drain_events(&li);

        // trackpoint comes with switch already on - no events
        let trackpoint = litest_add_device(&li, DeviceType::Trackpoint);
        litest_drain_events(&li);

        trackpoint.event(EV_REL, REL_Y, -1);
        trackpoint.event(EV_SYN, SYN_REPORT, 0);
        trackpoint.event(EV_REL, REL_Y, -1);
        trackpoint.event(EV_SYN, SYN_REPORT, 0);
        litest_assert_empty_queue(&li);

        sw.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::Off);
        litest_assert_only_typed_events(&li, LibinputEventType::SwitchToggle);

        trackpoint.event(EV_REL, REL_Y, -1);
        trackpoint.event(EV_SYN, SYN_REPORT, 0);
        trackpoint.event(EV_REL, REL_Y, -1);
        trackpoint.event(EV_SYN, SYN_REPORT, 0);
        litest_assert_only_typed_events(&li, LibinputEventType::PointerMotion);
        litest_ungrab_device(sw);

        litest_device_destroy(trackpoint);
    });
}

#[test]
fn dock_toggle() {
    litest_for_each_device(LITEST_SWITCH, LITEST_ANY, |sw| {
        let li = sw.context();

        if !sw.evdev().has_event_code(EV_SW, SW_DOCK) {
            litest_not_applicable!();
        }

        litest_drain_events(&li);

        litest_grab_device(sw);
        sw.event(EV_SW, SW_DOCK, 1);
        litest_dispatch(&li);

        sw.event(EV_SW, SW_DOCK, 0);
        litest_dispatch(&li);
        litest_ungrab_device(sw);

        litest_assert_empty_queue(&li);
    });
}
