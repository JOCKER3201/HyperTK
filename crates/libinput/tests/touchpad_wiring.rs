// HyperTK porting idiom, no upstream counterpart: tests of the touchpad's device pairing (libinput 1.31.3
// src/evdev-mt-touchpad.c, MIT, see LICENSES/libinput-MIT.txt) on simulated devices.
//
// Every pairing path of `tp_interface_device_added` gets a focused test: disable-while-typing with an internal
// keyboard, the trackpoint button forwarding, the lid switch, the tablet-mode switch and an external mouse with
// LIBINPUT_CONFIG_SEND_EVENTS_DISABLED_ON_EXTERNAL_MOUSE. The upstream touchpad tests are ported separately under
// their upstream names; none of the names here is an upstream test name.

mod support;

use hypertk_evdev::*;
use hypertk_libinput::evdev::{
    EVDEV_TAG_EXTERNAL_MOUSE, EVDEV_TAG_INTERNAL_KEYBOARD, EVDEV_TAG_INTERNAL_TOUCHPAD, EvdevDevice,
};
use hypertk_libinput::libinput::*;
use hypertk_libinput::libinput_private::Libinput;
use hyperwm_utils::memory::Sp;
use support::*;

/// A touchpad in a fresh context, tapping off so a touch is plain pointer motion.
fn touchpad_in(ctx: &Ctx, which: DeviceType) -> LitestDevice {
    let touchpad = litest_add_device(ctx, which);
    assert_eq!(
        libinput_device_config_tap_set_enabled(
            &touchpad.libinput_device(),
            LibinputConfigTapState::Disabled
        ),
        LibinputConfigStatus::Success
    );
    touchpad
}

/// A one-finger stroke across the middle of the touchpad.
fn stroke(touchpad: &LitestDevice) {
    touchpad.touch_down(0, 30.0, 50.0);
    touchpad.touch_move_to(0, 30.0, 50.0, 70.0, 50.0, 10);
    touchpad.touch_up(0);
}

/// Dispatches and returns the types of all queued events, discarding the events.
fn queued_event_types(li: &Libinput) -> Vec<LibinputEventType> {
    litest_dispatch(li);
    let mut types = Vec::new();
    while let Some(event) = libinput_get_event(li) {
        types.push(libinput_event_get_type(&event));
    }
    types
}

/// Whether a stroke on the touchpad produces pointer motion.
fn stroke_moves_pointer(li: &Libinput, touchpad: &LitestDevice) -> bool {
    litest_drain_events(li);
    stroke(touchpad);
    queued_event_types(li).contains(&LibinputEventType::PointerMotion)
}

fn same_device(a: &Sp<EvdevDevice>, b: &Sp<EvdevDevice>) -> bool {
    a.points_to(&**b)
}

#[test]
fn touchpad_is_created_and_tagged_internal() {
    let ctx = litest_create_context();
    let touchpad = touchpad_in(&ctx, DeviceType::SynapticsI2c);

    assert!(touchpad.libinput_device().tags.get() & EVDEV_TAG_INTERNAL_TOUCHPAD != 0);
    assert_ne!(
        libinput_device_has_capability(
            &touchpad.libinput_device(),
            LibinputDeviceCapability::Pointer
        ),
        0
    );
    assert_eq!(
        libinput_device_config_dwt_is_available(&touchpad.libinput_device()),
        1
    );
    assert_eq!(
        libinput_device_config_dwtp_is_available(&touchpad.libinput_device()),
        1
    );
    assert!(stroke_moves_pointer(&ctx, &touchpad));
}

#[test]
fn dwt_pairs_with_an_internal_keyboard() {
    let ctx = litest_create_context();
    let touchpad = touchpad_in(&ctx, DeviceType::SynapticsI2c);
    let keyboard = litest_add_device(&ctx, DeviceType::Keyboard);
    assert!(
        keyboard.libinput_device().tags.get() & EVDEV_TAG_INTERNAL_KEYBOARD != 0,
        "the litest keyboard is an internal keyboard"
    );

    litest_drain_events(&ctx);
    keyboard.keyboard_key(KEY_A, true);
    keyboard.keyboard_key(KEY_A, false);
    litest_drain_events(&ctx);

    // Within the dwt timeout a new touch is a palm.
    stroke(&touchpad);
    litest_assert_empty_queue(&ctx);

    // After the timeout the touchpad works again.
    litest_timeout_dwt_long(&ctx);
    assert!(stroke_moves_pointer(&ctx, &touchpad));
}

#[test]
fn dwt_ignores_typing_when_disabled() {
    let ctx = litest_create_context();
    let touchpad = touchpad_in(&ctx, DeviceType::SynapticsI2c);
    let keyboard = litest_add_device(&ctx, DeviceType::Keyboard);
    assert_eq!(
        libinput_device_config_dwt_set_enabled(
            &touchpad.libinput_device(),
            LibinputConfigDwtState::Disabled
        ),
        LibinputConfigStatus::Success
    );
    assert_eq!(
        libinput_device_config_dwt_get_enabled(&touchpad.libinput_device()),
        LibinputConfigDwtState::Disabled
    );

    litest_drain_events(&ctx);
    keyboard.keyboard_key(KEY_A, true);
    keyboard.keyboard_key(KEY_A, false);
    assert!(stroke_moves_pointer(&ctx, &touchpad));
}

#[test]
fn dwt_unpairs_a_removed_keyboard() {
    let ctx = litest_create_context();
    let touchpad = touchpad_in(&ctx, DeviceType::SynapticsI2c);
    let keyboard = litest_add_device(&ctx, DeviceType::Keyboard);
    let keyboard_device = keyboard.libinput_device().clone();
    assert!(
        !keyboard_device.base.event_listeners.is_empty(),
        "the touchpad listens to the keyboard"
    );
    litest_device_destroy(keyboard);
    litest_drain_events(&ctx);
    assert!(
        keyboard_device.base.event_listeners.is_empty(),
        "removing the keyboard removes the touchpad's listener"
    );
    assert!(stroke_moves_pointer(&ctx, &touchpad));
}

#[test]
fn trackpoint_buttons_are_forwarded_through_the_trackpoint() {
    let ctx = litest_create_context();
    let touchpad = touchpad_in(&ctx, DeviceType::SynapticsTrackpointButtons);
    let trackpoint = litest_add_device(&ctx, DeviceType::Trackpoint);
    assert_eq!(
        libinput_device_config_scroll_set_method(
            &trackpoint.libinput_device(),
            LibinputConfigScrollMethod::NoScroll
        ),
        LibinputConfigStatus::Success
    );
    litest_drain_events(&ctx);

    for (device_value, real_value) in [(BTN_0, BTN_LEFT), (BTN_1, BTN_RIGHT), (BTN_2, BTN_MIDDLE)] {
        for (is_press, state) in [
            (true, LibinputButtonState::Pressed),
            (false, LibinputButtonState::Released),
        ] {
            touchpad.button_click_debounced(&ctx, device_value, is_press);
            litest_dispatch(&ctx);
            let event = libinput_get_event(&ctx).expect("a forwarded button event");
            litest_is_button_event(&event, u32::from(real_value), state);
            assert!(
                same_device(
                    &libinput_event_get_device(&event),
                    &trackpoint.libinput_device()
                ),
                "the button comes from the trackpoint"
            );
        }
    }
    litest_assert_empty_queue(&ctx);
}

#[test]
fn trackpoint_activity_makes_new_touches_palms() {
    let ctx = litest_create_context();
    let touchpad = touchpad_in(&ctx, DeviceType::SynapticsTrackpointButtons);
    let trackpoint = litest_add_device(&ctx, DeviceType::Trackpoint);
    litest_drain_events(&ctx);

    for _ in 0..10 {
        trackpoint.event(EV_REL, REL_X, 1);
        trackpoint.event(EV_SYN, SYN_REPORT, 0);
    }
    litest_drain_events(&ctx);

    stroke(&touchpad);
    litest_assert_empty_queue(&ctx);

    litest_timeout_trackpoint(&ctx);
    assert!(stroke_moves_pointer(&ctx, &touchpad));
}

#[test]
fn trackpoint_removal_unpairs_the_trackpoint() {
    let ctx = litest_create_context();
    let touchpad = touchpad_in(&ctx, DeviceType::SynapticsTrackpointButtons);
    let trackpoint = litest_add_device(&ctx, DeviceType::Trackpoint);
    let trackpoint_device = trackpoint.libinput_device().clone();
    assert!(
        !trackpoint_device.base.event_listeners.is_empty(),
        "the touchpad monitors the trackpoint"
    );
    litest_device_destroy(trackpoint);
    litest_drain_events(&ctx);
    assert!(trackpoint_device.base.event_listeners.is_empty());

    // Without a trackpoint the BTN_0 event has nowhere to go.
    touchpad.button_click_debounced(&ctx, BTN_0, true);
    touchpad.button_click_debounced(&ctx, BTN_0, false);
    litest_assert_empty_queue(&ctx);
}

#[test]
fn lid_switch_disables_the_touchpad() {
    let ctx = litest_create_context();
    let touchpad = touchpad_in(&ctx, DeviceType::SynapticsI2c);
    let lid = litest_add_device(&ctx, DeviceType::LidSwitch);
    litest_drain_events(&ctx);

    lid.switch_action(LibinputSwitch::Lid, LibinputSwitchState::On);
    litest_drain_events(&ctx);
    assert!(touchpad.libinput_device().is_suspended.get());
    stroke(&touchpad);
    litest_assert_empty_queue(&ctx);

    lid.switch_action(LibinputSwitch::Lid, LibinputSwitchState::Off);
    litest_drain_events(&ctx);
    assert!(!touchpad.libinput_device().is_suspended.get());
    assert!(stroke_moves_pointer(&ctx, &touchpad));
}

#[test]
fn lid_switch_keeps_top_buttons_of_a_topbuttonpad() {
    // With top software buttons the touchpad is not really suspended (the trackpoint buttons keep working);
    // this is the tp_suspend branch that only notifies the other devices.
    let ctx = litest_create_context();
    let touchpad = touchpad_in(&ctx, DeviceType::SynapticsTopbuttonpad);
    let lid = litest_add_device(&ctx, DeviceType::LidSwitch);
    litest_drain_events(&ctx);

    lid.switch_action(LibinputSwitch::Lid, LibinputSwitchState::On);
    litest_drain_events(&ctx);
    assert!(touchpad.libinput_device().is_suspended.get());
    stroke(&touchpad);
    litest_assert_empty_queue(&ctx);

    lid.switch_action(LibinputSwitch::Lid, LibinputSwitchState::Off);
    litest_drain_events(&ctx);
    assert!(stroke_moves_pointer(&ctx, &touchpad));
}

#[test]
fn lid_switch_removal_resumes_the_touchpad() {
    let ctx = litest_create_context();
    let touchpad = touchpad_in(&ctx, DeviceType::SynapticsI2c);
    let lid = litest_add_device(&ctx, DeviceType::LidSwitch);
    litest_drain_events(&ctx);

    lid.switch_action(LibinputSwitch::Lid, LibinputSwitchState::On);
    litest_drain_events(&ctx);
    stroke(&touchpad);
    litest_assert_empty_queue(&ctx);

    litest_device_destroy(lid);
    litest_drain_events(&ctx);
    assert!(stroke_moves_pointer(&ctx, &touchpad));
}

#[test]
fn tablet_mode_switch_disables_the_touchpad() {
    let ctx = litest_create_context();
    let touchpad = touchpad_in(&ctx, DeviceType::SynapticsI2c);
    let switch = litest_add_device(&ctx, DeviceType::HpWmiHotkeys);
    assert!(
        libinput_device_switch_has_switch(&switch.libinput_device(), LibinputSwitch::TabletMode)
            > 0
    );
    litest_drain_events(&ctx);

    switch.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::On);
    litest_drain_events(&ctx);
    stroke(&touchpad);
    litest_assert_empty_queue(&ctx);

    switch.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::Off);
    litest_drain_events(&ctx);
    assert!(stroke_moves_pointer(&ctx, &touchpad));
}

#[test]
fn tablet_mode_on_at_pairing_suspends_the_touchpad() {
    let ctx = litest_create_context();
    let switch = litest_add_device(&ctx, DeviceType::HpWmiHotkeys);
    switch.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::On);
    litest_drain_events(&ctx);

    let touchpad = touchpad_in(&ctx, DeviceType::SynapticsI2c);
    litest_drain_events(&ctx);
    stroke(&touchpad);
    litest_assert_empty_queue(&ctx);

    switch.switch_action(LibinputSwitch::TabletMode, LibinputSwitchState::Off);
    litest_drain_events(&ctx);
    assert!(stroke_moves_pointer(&ctx, &touchpad));
}

#[test]
fn external_mouse_disables_the_touchpad_once_it_sends_events() {
    let ctx = litest_create_context();
    let touchpad = touchpad_in(&ctx, DeviceType::SynapticsI2c);
    assert_ne!(
        libinput_device_config_send_events_get_modes(&touchpad.libinput_device())
            & LIBINPUT_CONFIG_SEND_EVENTS_DISABLED_ON_EXTERNAL_MOUSE,
        0
    );
    assert_eq!(
        libinput_device_config_send_events_set_mode(
            &touchpad.libinput_device(),
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED_ON_EXTERNAL_MOUSE
        ),
        LibinputConfigStatus::Success
    );

    let mouse = litest_add_device(&ctx, DeviceType::Mouse);
    assert!(mouse.libinput_device().tags.get() & EVDEV_TAG_EXTERNAL_MOUSE != 0);

    // A mouse that has not sent anything does not disable the touchpad yet.
    assert!(stroke_moves_pointer(&ctx, &touchpad));

    mouse.event(EV_REL, REL_X, 5);
    mouse.event(EV_SYN, SYN_REPORT, 0);
    litest_drain_events(&ctx);

    stroke(&touchpad);
    litest_assert_empty_queue(&ctx);

    // Removing the only mouse that sent events resumes the touchpad.
    litest_device_destroy(mouse);
    litest_drain_events(&ctx);
    assert!(stroke_moves_pointer(&ctx, &touchpad));
}

#[test]
fn external_mouse_present_when_the_mode_is_set_disables_the_touchpad() {
    let ctx = litest_create_context();
    let touchpad = touchpad_in(&ctx, DeviceType::SynapticsI2c);
    let mouse = litest_add_device(&ctx, DeviceType::Mouse);
    litest_drain_events(&ctx);

    assert_eq!(
        libinput_device_config_send_events_set_mode(
            &touchpad.libinput_device(),
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED_ON_EXTERNAL_MOUSE
        ),
        LibinputConfigStatus::Success
    );
    stroke(&touchpad);
    litest_assert_empty_queue(&ctx);

    assert_eq!(
        libinput_device_config_send_events_set_mode(
            &touchpad.libinput_device(),
            LIBINPUT_CONFIG_SEND_EVENTS_ENABLED
        ),
        LibinputConfigStatus::Success
    );
    assert!(stroke_moves_pointer(&ctx, &touchpad));
    drop(mouse);
}

#[test]
fn external_mouse_is_ignored_with_events_enabled() {
    let ctx = litest_create_context();
    let touchpad = touchpad_in(&ctx, DeviceType::SynapticsI2c);
    let mouse = litest_add_device(&ctx, DeviceType::Mouse);
    mouse.event(EV_REL, REL_X, 5);
    mouse.event(EV_SYN, SYN_REPORT, 0);
    assert!(stroke_moves_pointer(&ctx, &touchpad));
}

#[test]
fn every_touchpad_definition_is_created_as_a_touchpad() {
    // Every touchpad definition of the harness, LITEST_IGNORED ones included: litest_add_device asserts that
    // libinput created the device, and the touchpad dispatch gives it the pointer capability.
    for def in support::devices::ALL {
        if def.features & LITEST_TOUCHPAD == 0 || def.features & LITEST_PROTOCOL_A != 0 {
            continue;
        }
        let ctx = litest_create_context();
        let touchpad = litest_add_device(&ctx, def.type_);
        assert!(
            touchpad.libinput_device().valid(),
            "{} was not created",
            def.shortname
        );
        assert_ne!(
            libinput_device_has_capability(
                &touchpad.libinput_device(),
                LibinputDeviceCapability::Pointer
            ),
            0,
            "{} has no pointer capability",
            def.shortname
        );
        drop(touchpad);
        litest_destroy_context(ctx);
    }
}

#[test]
fn left_handed_change_applies_on_button_release() {
    // libinput_device_config_left_handed_set with a button down only records the wish; the change is applied by
    // evdev.c's button notification of the release, which calls back into the touchpad while it is processing.
    let ctx = litest_create_context();
    let touchpad = touchpad_in(&ctx, DeviceType::SynapticsTouchpad);
    litest_drain_events(&ctx);

    touchpad.button_click_debounced(&ctx, BTN_LEFT, true);
    litest_assert_button_event(&ctx, u32::from(BTN_LEFT), LibinputButtonState::Pressed);

    assert_eq!(
        libinput_device_config_left_handed_set(&touchpad.libinput_device(), 1),
        LibinputConfigStatus::Success
    );
    assert!(
        !touchpad.libinput_device().left_handed.get().enabled,
        "not applied while the button is down"
    );

    touchpad.button_click_debounced(&ctx, BTN_LEFT, false);
    litest_assert_button_event(&ctx, u32::from(BTN_LEFT), LibinputButtonState::Released);
    assert!(
        touchpad.libinput_device().left_handed.get().enabled,
        "applied when the button went up"
    );

    touchpad.button_click_debounced(&ctx, BTN_LEFT, true);
    litest_assert_button_event(&ctx, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);
    touchpad.button_click_debounced(&ctx, BTN_LEFT, false);
    litest_assert_button_event(&ctx, u32::from(BTN_RIGHT), LibinputButtonState::Released);
    litest_assert_empty_queue(&ctx);
}
