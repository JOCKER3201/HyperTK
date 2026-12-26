// Ported from libinput 1.31.3 (MIT):
//   test/test-trackpoint.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `litest_add(func, required, excluded)` is `litest_for_each_device(required, excluded, ...)`;
// PORT: `litest_with_parameters` plus `litest_add_parametrized` is `litest_for_each_device_params`.
// PORT: `_destroy_(litest_device)` is the drop of the `LitestDevice`.

mod support;

use hypertk_evdev::*;
use hypertk_libinput::libinput::*;
use support::*;

fn has_disable_while_trackpointing(device: &LitestDevice) -> bool {
    libinput_device_config_dwtp_is_available(&device.libinput_device()) != 0
}

#[test]
fn trackpoint_middlebutton() {
    litest_for_each_device(LITEST_POINTINGSTICK, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        // A quick middle button click should get reported normally
        dev.button_click_debounced(li, BTN_MIDDLE, true);
        msleep(2);
        dev.button_click_debounced(li, BTN_MIDDLE, false);

        litest_wait_for_event(li);

        let event = libinput_get_event(li).expect("event");
        let ptrev =
            litest_is_button_event(&event, u32::from(BTN_MIDDLE), LibinputButtonState::Pressed);
        let ptime = libinput_event_pointer_get_time(ptrev);
        drop(event);

        let event = libinput_get_event(li).expect("event");
        let ptrev =
            litest_is_button_event(&event, u32::from(BTN_MIDDLE), LibinputButtonState::Released);
        let rtime = libinput_event_pointer_get_time(ptrev);
        drop(event);

        litest_assert_int_lt!(ptime, rtime);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn trackpoint_scroll() {
    litest_for_each_device(LITEST_POINTINGSTICK, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        dev.button_scroll(BTN_MIDDLE, 1.0, 6.0);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollContinuous,
            LibinputPointerAxis::ScrollVertical,
            6,
        );
        dev.button_scroll(BTN_MIDDLE, 1.0, -7.0);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollContinuous,
            LibinputPointerAxis::ScrollVertical,
            -7,
        );
        dev.button_scroll(BTN_MIDDLE, 8.0, 1.0);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollContinuous,
            LibinputPointerAxis::ScrollHorizontal,
            8,
        );
        dev.button_scroll(BTN_MIDDLE, -9.0, 1.0);
        litest_assert_scroll(
            li,
            LibinputEventType::PointerScrollContinuous,
            LibinputPointerAxis::ScrollHorizontal,
            -9,
        );

        // scroll smaller than the threshold should not generate axis events
        dev.button_scroll(BTN_MIDDLE, 1.0, 1.0);

        dev.button_scroll(BTN_MIDDLE, 0.0, 0.0);
        litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Released);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn trackpoint_middlebutton_noscroll() {
    litest_for_each_device(LITEST_POINTINGSTICK, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        // Disable middle button scrolling
        libinput_device_config_scroll_set_method(
            &dev.libinput_device(),
            LibinputConfigScrollMethod::NoScroll,
        );

        litest_drain_events(li);

        // A long middle button click + motion should get reported normally now
        dev.button_scroll(BTN_MIDDLE, 0.0, 10.0);

        litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Pressed);

        let event = litest_assert_notnull!(libinput_get_event(li));
        litest_assert_event_type(&event, LibinputEventType::PointerMotion);
        drop(event);

        litest_assert_button_event(li, u32::from(BTN_MIDDLE), LibinputButtonState::Released);

        litest_assert_empty_queue(li);

        // Restore default scroll behavior
        libinput_device_config_scroll_set_method(
            &dev.libinput_device(),
            libinput_device_config_scroll_get_default_method(&dev.libinput_device()),
        );
    });
}

#[test]
fn trackpoint_scroll_source() {
    litest_for_each_device(LITEST_POINTINGSTICK, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        dev.button_scroll(BTN_MIDDLE, 0.0, 6.0);
        litest_wait_for_event_of_type(li, &[LibinputEventType::PointerAxis]);

        while let Some(event) = libinput_get_event(li) {
            let ptrev = libinput_event_get_pointer_event(&event).expect("pointer event");

            litest_assert_enum_eq!(
                litest_event_pointer_get_axis_source(ptrev),
                LibinputPointerAxisSource::Continuous
            );
        }
    });
}

#[test]
fn trackpoint_topsoftbuttons_left_handed_trackpoint() {
    litest_for_each_device(LITEST_TOPBUTTONPAD, LITEST_ANY, |touchpad| {
        let li = &touchpad.libinput;

        litest_disable_hold_gestures(&touchpad.libinput_device());

        let trackpoint = litest_add_device(&touchpad.context(), DeviceType::Trackpoint);
        litest_drain_events(li);
        // touchpad right-handed, trackpoint left-handed
        let status = libinput_device_config_left_handed_set(&trackpoint.libinput_device(), 1);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        touchpad.touch_down(0, 5.0, 5.0);
        litest_dispatch(li);
        touchpad.button_click_debounced(li, BTN_LEFT, true);
        litest_dispatch(li);

        let event = libinput_get_event(li).expect("event");
        litest_is_button_event(&event, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);
        let device = libinput_event_get_device(&event);
        litest_assert!(device == trackpoint.libinput_device());
        drop(event);

        touchpad.button_click_debounced(li, BTN_LEFT, false);
        litest_dispatch(li);
        let event = libinput_get_event(li).expect("event");
        litest_is_button_event(&event, u32::from(BTN_RIGHT), LibinputButtonState::Released);
        let device = libinput_event_get_device(&event);
        litest_assert!(device == trackpoint.libinput_device());
        drop(event);
    });
}

#[test]
fn trackpoint_topsoftbuttons_left_handed_touchpad() {
    litest_for_each_device(LITEST_TOPBUTTONPAD, LITEST_ANY, |touchpad| {
        let li = &touchpad.libinput;

        litest_disable_hold_gestures(&touchpad.libinput_device());

        let trackpoint = litest_add_device(&touchpad.context(), DeviceType::Trackpoint);
        litest_drain_events(li);
        // touchpad left-handed, trackpoint right-handed
        let status = libinput_device_config_left_handed_set(&touchpad.libinput_device(), 1);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        touchpad.touch_down(0, 5.0, 5.0);
        litest_dispatch(li);
        touchpad.button_click_debounced(li, BTN_LEFT, true);
        litest_dispatch(li);

        let event = libinput_get_event(li).expect("event");
        litest_is_button_event(&event, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        let device = libinput_event_get_device(&event);
        litest_assert!(device == trackpoint.libinput_device());
        drop(event);

        touchpad.button_click_debounced(li, BTN_LEFT, false);
        litest_dispatch(li);
        let event = libinput_get_event(li).expect("event");
        litest_is_button_event(&event, u32::from(BTN_LEFT), LibinputButtonState::Released);
        let device = libinput_event_get_device(&event);
        litest_assert!(device == trackpoint.libinput_device());
        drop(event);
    });
}

#[test]
fn trackpoint_topsoftbuttons_left_handed_both() {
    litest_for_each_device(LITEST_TOPBUTTONPAD, LITEST_ANY, |touchpad| {
        let li = &touchpad.libinput;

        litest_disable_hold_gestures(&touchpad.libinput_device());

        let trackpoint = litest_add_device(&touchpad.context(), DeviceType::Trackpoint);
        litest_drain_events(li);
        // touchpad left-handed, trackpoint left-handed
        let status = libinput_device_config_left_handed_set(&touchpad.libinput_device(), 1);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        let status = libinput_device_config_left_handed_set(&trackpoint.libinput_device(), 1);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        touchpad.touch_down(0, 5.0, 5.0);
        litest_dispatch(li);
        touchpad.button_click_debounced(li, BTN_LEFT, true);
        litest_dispatch(li);

        let event = libinput_get_event(li).expect("event");
        litest_is_button_event(&event, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);
        let device = libinput_event_get_device(&event);
        litest_assert!(device == trackpoint.libinput_device());
        drop(event);

        touchpad.button_click_debounced(li, BTN_LEFT, false);
        litest_dispatch(li);
        let event = libinput_get_event(li).expect("event");
        litest_is_button_event(&event, u32::from(BTN_RIGHT), LibinputButtonState::Released);
        let device = libinput_event_get_device(&event);
        litest_assert!(device == trackpoint.libinput_device());
        drop(event);
    });
}

fn enable_dwtp_with_timeout(dev: &LitestDevice, timeout: u32) {
    let status = libinput_device_config_dwtp_set_enabled(
        &dev.libinput_device(),
        LibinputConfigDwtpState::Enabled,
    );
    litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

    if timeout != 0 {
        let status = libinput_device_config_dwtp_set_timeout(&dev.libinput_device(), timeout);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
    }
}

fn enable_dwtp(dev: &LitestDevice) {
    enable_dwtp_with_timeout(dev, 0);
}

fn disable_dwtp(dev: &LitestDevice) {
    let status = libinput_device_config_dwtp_set_enabled(
        &dev.libinput_device(),
        LibinputConfigDwtpState::Disabled,
    );
    litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
}

#[test]
fn trackpoint_palmdetect() {
    let params = Parameters::new().u32("timeout", &[0, 120, 300, 900]);
    litest_for_each_device_params(
        LITEST_POINTINGSTICK,
        LITEST_ANY,
        &params,
        |trackpoint, params| {
            let li = &trackpoint.libinput;
            let timeout = params.get_u32("timeout");

            let touchpad = litest_add_device(&trackpoint.context(), DeviceType::SynapticsI2c);
            if has_disable_while_trackpointing(&touchpad) {
                enable_dwtp_with_timeout(&touchpad, timeout);
            }

            litest_disable_hold_gestures(&touchpad.libinput_device());
            litest_drain_events(li);

            for _ in 0..10 {
                trackpoint.event(EV_REL, REL_X, 1);
                trackpoint.event(EV_REL, REL_Y, 1);
                trackpoint.event(EV_SYN, SYN_REPORT, 0);
                litest_dispatch(li);
            }
            litest_drain_events(li);

            touchpad.touch_down(0, 30.0, 30.0);
            touchpad.touch_move_to(0, 30.0, 30.0, 80.0, 80.0, 10);
            touchpad.touch_up(0);
            litest_assert_empty_queue(li);

            if timeout != 0 {
                litest_timeout(li, u64::from(timeout));
            } else {
                litest_timeout_trackpoint(li);
            }

            touchpad.touch_down(0, 30.0, 30.0);
            touchpad.touch_move_to(0, 30.0, 30.0, 80.0, 80.0, 10);
            touchpad.touch_up(0);
            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
        },
    );
}

#[test]
fn trackpoint_palmdetect_dwtp_disabled() {
    litest_for_each_device(LITEST_POINTINGSTICK, LITEST_ANY, |trackpoint| {
        let li = &trackpoint.libinput;

        let touchpad = litest_add_device(&trackpoint.context(), DeviceType::SynapticsI2c);
        if has_disable_while_trackpointing(&touchpad) {
            disable_dwtp(&touchpad);
        }

        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(li);

        for _ in 0..10 {
            trackpoint.event(EV_REL, REL_X, 1);
            trackpoint.event(EV_REL, REL_Y, 1);
            trackpoint.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
        }
        litest_drain_events(li);

        touchpad.touch_down(0, 30.0, 30.0);
        touchpad.touch_move_to(0, 30.0, 30.0, 80.0, 80.0, 10);
        touchpad.touch_up(0);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn trackpoint_palmdetect_resume_touch() {
    litest_for_each_device(LITEST_POINTINGSTICK, LITEST_ANY, |trackpoint| {
        let li = &trackpoint.libinput;

        let touchpad = litest_add_device(&trackpoint.context(), DeviceType::SynapticsI2c);

        if has_disable_while_trackpointing(&touchpad) {
            enable_dwtp(&touchpad);
        }

        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(li);

        for _ in 0..10 {
            trackpoint.event(EV_REL, REL_X, 1);
            trackpoint.event(EV_REL, REL_Y, 1);
            trackpoint.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
        }
        litest_drain_events(li);

        touchpad.touch_down(0, 30.0, 30.0);
        touchpad.touch_move_to(0, 30.0, 30.0, 80.0, 80.0, 10);
        litest_assert_empty_queue(li);

        litest_timeout_trackpoint(li);

        // touch started after last tp event, expect resume
        touchpad.touch_move_to(0, 80.0, 80.0, 30.0, 30.0, 10);
        touchpad.touch_up(0);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn trackpoint_palmdetect_require_min_events() {
    litest_for_each_device(LITEST_POINTINGSTICK, LITEST_ANY, |trackpoint| {
        let li = &trackpoint.libinput;

        let touchpad = litest_add_device(&trackpoint.context(), DeviceType::SynapticsI2c);

        if has_disable_while_trackpointing(&touchpad) {
            enable_dwtp(&touchpad);
        }

        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(li);

        // A single event does not trigger palm detection
        trackpoint.event(EV_REL, REL_X, 1);
        trackpoint.event(EV_REL, REL_Y, 1);
        trackpoint.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        litest_drain_events(li);

        touchpad.touch_down(0, 30.0, 30.0);
        touchpad.touch_move_to(0, 30.0, 30.0, 80.0, 80.0, 10);
        touchpad.touch_up(0);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn trackpoint_palmdetect_require_min_events_timeout() {
    litest_for_each_device(LITEST_POINTINGSTICK, LITEST_ANY, |trackpoint| {
        let li = &trackpoint.libinput;

        let touchpad = litest_add_device(&trackpoint.context(), DeviceType::SynapticsI2c);

        if has_disable_while_trackpointing(&touchpad) {
            enable_dwtp(&touchpad);
        }

        litest_disable_hold_gestures(&touchpad.libinput_device());
        litest_drain_events(li);

        for _ in 0..10 {
            // A single event does not trigger palm detection
            trackpoint.event(EV_REL, REL_X, 1);
            trackpoint.event(EV_REL, REL_Y, 1);
            trackpoint.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
            litest_drain_events(li);

            touchpad.touch_down(0, 30.0, 30.0);
            touchpad.touch_move_to(0, 30.0, 30.0, 80.0, 80.0, 10);
            touchpad.touch_up(0);
            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

            litest_timeout_trackpoint(li);
        }
    });
}
