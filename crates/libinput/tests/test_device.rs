// Ported from libinput 1.31.3 (MIT):
//   test/test-device.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `litest_add(func, required, excluded)` is `litest_for_each_device(required, excluded, ...)`, a function that
// PORT: is registered more than once (device_disable_touch, device_disable_touch_during_touch, device_has_size,
// PORT: device_no_output) loops over each of its registrations; `litest_add_for_device(func, which)` is
// PORT: `litest_with_device`, `litest_add_no_device` is a plain test, `litest_add_ranged_no_device` is
// PORT: `litest_for_each_range` and `litest_with_parameters` with `litest_add_parametrized_no_device` is
// PORT: `litest_for_each_params`.
// PORT: the uinput devices of the C tests are devices of the fixture tree (`litest_create_uinput_*` on the
// PORT: environment of the context) and `libinput_path_add_device(li, libevdev_uinput_get_devnode(uinput))` is
// PORT: `litest_path_add_devnode`.
// PORT: `libinput_device_ref`/`unref` and `libinput_device_group_ref`/`unref` are clones and drops of the `Sp`.
// PORT: device_capability_check_invalid: `LibinputDeviceCapability` is a closed enum, so the values -1, 7 and 0xffff
// PORT: of the C test go through `libinput_device_has_capability_raw`, the raw-integer entry point.

mod support;

use hypertk_evdev::*;
use hypertk_libinput::evdev::EvdevDevice;
use hypertk_libinput::libinput::*;
use hypertk_libinput::libinput_private::{Libinput, UserData};
use hypertk_libinput::path_seat::libinput_path_remove_device;
use hypertk_libinput::util_bits::bit;
use hypertk_libinput::util_strings::strstartswith;
use hyperwm_utils::memory::Sp;
use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;
use support::*;

fn is_same_data(data: &UserData, expected: &Rc<impl Any>) -> bool {
    data.as_ref()
        .is_some_and(|d| std::ptr::addr_eq(Rc::as_ptr(d), Rc::as_ptr(expected)))
}

fn abs(code: u16, minimum: i32, maximum: i32, fuzz: i32, flat: i32, resolution: i32) -> AbsDef {
    AbsDef {
        code,
        minimum,
        maximum,
        fuzz,
        flat,
        resolution,
    }
}

/// `libinput_path_add_device(li, libevdev_uinput_get_devnode(uinput))`
fn add_uinput(ctx: &Ctx, uinput: &UinputDevice) -> Sp<EvdevDevice> {
    litest_path_add_devnode(ctx, uinput.devnode())
}

/// The plain pointer device of `litest_create_uinput_device("test device", NULL, EV_KEY, BTN_LEFT, ...)`.
fn pointer_device(ctx: &Ctx) -> UinputDevice {
    litest_create_uinput_device(
        &ctx.env,
        "test device",
        None,
        &[
            (EV_KEY, BTN_LEFT),
            (EV_KEY, BTN_RIGHT),
            (EV_REL, REL_X),
            (EV_REL, REL_Y),
        ],
    )
}

#[test]
fn device_sendevents_config() {
    litest_for_each_device(LITEST_ANY, LITEST_TOUCHPAD | LITEST_TABLET, |dev| {
        let device = &dev.libinput_device();

        let modes = libinput_device_config_send_events_get_modes(device);
        litest_assert_int_eq!(modes, LIBINPUT_CONFIG_SEND_EVENTS_DISABLED);
    });
}

#[test]
fn device_sendevents_config_invalid() {
    litest_for_each_device(LITEST_ANY, LITEST_TABLET, |dev| {
        let device = &dev.libinput_device();

        let status = libinput_device_config_send_events_set_mode(
            device,
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED | bit(4),
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);
    });
}

#[test]
fn device_sendevents_config_touchpad() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_TABLET, |dev| {
        let mut expected = LIBINPUT_CONFIG_SEND_EVENTS_DISABLED;

        // The wacom devices in the test suite are external
        if dev.evdev().get_id_vendor() as u32 != VENDOR_ID_WACOM
            && !litest_touchpad_is_external(dev)
        {
            expected |= LIBINPUT_CONFIG_SEND_EVENTS_DISABLED_ON_EXTERNAL_MOUSE;
        }

        let device = &dev.libinput_device();

        let modes = libinput_device_config_send_events_get_modes(device);
        litest_assert_int_eq!(modes, expected);
    });
}

#[test]
fn device_sendevents_config_touchpad_superset() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_TABLET, |dev| {
        // The wacom devices in the test suite are external
        if dev.evdev().get_id_vendor() as u32 == VENDOR_ID_WACOM || litest_touchpad_is_external(dev)
        {
            litest_not_applicable!();
        }

        let device = &dev.libinput_device();

        let modes = LIBINPUT_CONFIG_SEND_EVENTS_DISABLED
            | LIBINPUT_CONFIG_SEND_EVENTS_DISABLED_ON_EXTERNAL_MOUSE;

        let status = libinput_device_config_send_events_set_mode(device, modes);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        // DISABLED supersedes the rest, expect the rest to be dropped
        let modes = libinput_device_config_send_events_get_mode(device);
        litest_assert_enum_eq!(modes, LIBINPUT_CONFIG_SEND_EVENTS_DISABLED);
    });
}

#[test]
fn device_sendevents_config_default() {
    litest_for_each_device(LITEST_ANY, LITEST_TABLET, |dev| {
        let device = &dev.libinput_device();

        let mode = libinput_device_config_send_events_get_mode(device);
        litest_assert_enum_eq!(mode, LIBINPUT_CONFIG_SEND_EVENTS_ENABLED);

        let mode = libinput_device_config_send_events_get_default_mode(device);
        litest_assert_enum_eq!(mode, LIBINPUT_CONFIG_SEND_EVENTS_ENABLED);
    });
}

#[test]
fn device_disable() {
    litest_for_each_device(LITEST_RELATIVE, LITEST_TABLET, |dev| {
        let li = &dev.libinput;
        let device = &dev.libinput_device();

        litest_drain_events(li);

        let status = libinput_device_config_send_events_set_mode(
            device,
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        // no event from disabling
        litest_assert_empty_queue(li);

        // no event from disabled device
        dev.event(EV_REL, REL_X, 10);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_assert_empty_queue(li);

        // create a new device so the resumed fd isn't the same as the suspended one
        let tmp = litest_add_device(&dev.context(), DeviceType::Keyboard);
        litest_drain_events(li);

        // no event from resuming
        let status = libinput_device_config_send_events_set_mode(
            device,
            LIBINPUT_CONFIG_SEND_EVENTS_ENABLED,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        litest_assert_empty_queue(li);

        // event from re-enabled device
        dev.event(EV_REL, REL_X, 10);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_dispatch(li);
        let event = litest_assert_notnull!(libinput_get_event(li));
        litest_assert_enum_eq!(
            libinput_event_get_type(&event),
            LibinputEventType::PointerMotion
        );
        drop(event);

        litest_device_destroy(tmp);
    });
}

#[test]
fn device_disable_tablet() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let device = &dev.libinput_device();
        let axes = [
            AxisReplacement {
                evcode: ABS_DISTANCE,
                value: 10.0,
            },
            AxisReplacement {
                evcode: ABS_PRESSURE,
                value: 0.0,
            },
        ];

        litest_drain_events(li);

        let status = libinput_device_config_send_events_set_mode(
            device,
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        // no event from disabling
        litest_assert_empty_queue(li);

        dev.tablet_proximity_in(60.0, 60.0, Some(&axes));
        for i in 60..70 {
            dev.tablet_motion(f64::from(i), f64::from(i), Some(&axes));
            litest_dispatch(li);
        }
        dev.tablet_proximity_out();

        litest_assert_empty_queue(li);

        // no event from resuming
        let status = libinput_device_config_send_events_set_mode(
            device,
            LIBINPUT_CONFIG_SEND_EVENTS_ENABLED,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn device_disable_touchpad() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_TABLET, |dev| {
        let li = &dev.libinput;
        let device = &dev.libinput_device();

        litest_drain_events(li);

        let status = libinput_device_config_send_events_set_mode(
            device,
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        // no event from disabling
        litest_assert_empty_queue(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 90.0, 90.0, 10);
        dev.touch_up(0);

        litest_assert_empty_queue(li);

        // no event from resuming
        let status = libinput_device_config_send_events_set_mode(
            device,
            LIBINPUT_CONFIG_SEND_EVENTS_ENABLED,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        litest_assert_empty_queue(li);
    });
}

fn disable_touch(dev: &LitestDevice) {
    let li = &dev.libinput;
    let device = &dev.libinput_device();

    litest_drain_events(li);

    let status =
        libinput_device_config_send_events_set_mode(device, LIBINPUT_CONFIG_SEND_EVENTS_DISABLED);
    litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

    // no event from disabling
    litest_assert_empty_queue(li);

    dev.touch_down(0, 50.0, 50.0);
    dev.touch_move_to(0, 50.0, 50.0, 90.0, 90.0, 10);
    dev.touch_up(0);

    litest_assert_empty_queue(li);

    // no event from resuming
    let status =
        libinput_device_config_send_events_set_mode(device, LIBINPUT_CONFIG_SEND_EVENTS_ENABLED);
    litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
    litest_assert_empty_queue(li);
}

#[test]
fn device_disable_touch() {
    litest_for_each_device(LITEST_TOUCH, LITEST_ANY, disable_touch);
    litest_for_each_device(LITEST_SINGLE_TOUCH, LITEST_TOUCHPAD, disable_touch);
}

fn disable_touch_during_touch(dev: &LitestDevice) {
    let li = &dev.libinput;
    let device = &dev.libinput_device();

    dev.touch_down(0, 50.0, 50.0);
    dev.touch_move_to(0, 50.0, 50.0, 90.0, 90.0, 10);
    litest_drain_events(li);

    let status =
        libinput_device_config_send_events_set_mode(device, LIBINPUT_CONFIG_SEND_EVENTS_DISABLED);
    litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

    // after disabling sendevents we require a touch up
    litest_dispatch(li);
    let event = libinput_get_event(li).expect("event");
    litest_is_touch_event(&event, Some(LibinputEventType::TouchCancel));
    drop(event);

    let event = libinput_get_event(li).expect("event");
    litest_is_touch_event(&event, Some(LibinputEventType::TouchFrame));
    drop(event);

    litest_assert_empty_queue(li);

    dev.touch_move_to(0, 90.0, 90.0, 50.0, 50.0, 10);
    dev.touch_up(0);

    dev.touch_down(0, 50.0, 50.0);
    dev.touch_move_to(0, 50.0, 50.0, 90.0, 90.0, 10);
    dev.touch_up(0);

    litest_assert_empty_queue(li);

    // no event from resuming
    let status =
        libinput_device_config_send_events_set_mode(device, LIBINPUT_CONFIG_SEND_EVENTS_ENABLED);
    litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
    litest_assert_empty_queue(li);
}

#[test]
fn device_disable_touch_during_touch() {
    litest_for_each_device(LITEST_TOUCH, LITEST_ANY, disable_touch_during_touch);
    litest_for_each_device(
        LITEST_SINGLE_TOUCH,
        LITEST_TOUCHPAD,
        disable_touch_during_touch,
    );
}

#[test]
fn device_disable_events_pending() {
    litest_for_each_device(LITEST_RELATIVE, LITEST_TOUCHPAD | LITEST_TABLET, |dev| {
        let li = &dev.libinput;
        let device = &dev.libinput_device();

        litest_drain_events(li);

        // put a couple of events in the queue, enough to feed the ptraccel trackers
        for _ in 0..10 {
            dev.event(EV_REL, REL_X, 10);
            dev.event(EV_SYN, SYN_REPORT, 0);
        }
        litest_dispatch(li);

        let status = libinput_device_config_send_events_set_mode(
            device,
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        // expect above events
        litest_wait_for_event(li);
        while let Some(event) = libinput_get_event(li) {
            litest_assert_enum_eq!(
                libinput_event_get_type(&event),
                LibinputEventType::PointerMotion
            );
            drop(event);
        }
    });
}

#[test]
fn device_double_disable() {
    litest_for_each_device(LITEST_ANY, LITEST_TABLET, |dev| {
        let li = &dev.libinput;
        let device = &dev.libinput_device();

        litest_drain_events(li);

        let status = libinput_device_config_send_events_set_mode(
            device,
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        let status = libinput_device_config_send_events_set_mode(
            device,
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn device_double_enable() {
    litest_for_each_device(LITEST_ANY, LITEST_TABLET, |dev| {
        let li = &dev.libinput;
        let device = &dev.libinput_device();

        litest_drain_events(li);

        let status = libinput_device_config_send_events_set_mode(
            device,
            LIBINPUT_CONFIG_SEND_EVENTS_ENABLED,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        let status = libinput_device_config_send_events_set_mode(
            device,
            LIBINPUT_CONFIG_SEND_EVENTS_ENABLED,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn device_reenable_syspath_changed() {
    let li = litest_create_context();
    let litest_device = litest_add_device(&li, DeviceType::Mouse);
    let device1 = libinput_device_ref(&litest_device.libinput_device());

    let status =
        libinput_device_config_send_events_set_mode(&device1, LIBINPUT_CONFIG_SEND_EVENTS_DISABLED);
    litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

    litest_drain_events(&li);

    litest_device_destroy(litest_device);
    litest_drain_events(&li);

    let litest_device = litest_add_device(&li, DeviceType::Mouse);

    let status =
        libinput_device_config_send_events_set_mode(&device1, LIBINPUT_CONFIG_SEND_EVENTS_ENABLED);
    litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

    // can't really check for much here, other than that if we pump events through libinput, none of them should be
    // from the first device
    litest_device.event(EV_REL, REL_X, 1);
    litest_device.event(EV_REL, REL_Y, 1);
    litest_device.event(EV_SYN, SYN_REPORT, 0);

    litest_dispatch(&li);
    while let Some(event) = libinput_get_event(&li) {
        litest_assert!(libinput_event_get_device(&event) != device1);
        drop(event);
    }

    litest_device_destroy(litest_device);
    libinput_device_unref(device1);
    litest_destroy_context(li);
}

#[test]
fn device_reenable_device_removed() {
    let li = litest_create_context();
    let litest_device = litest_add_device(&li, DeviceType::Mouse);
    let device = libinput_device_ref(&litest_device.libinput_device());

    let status =
        libinput_device_config_send_events_set_mode(&device, LIBINPUT_CONFIG_SEND_EVENTS_DISABLED);
    litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

    litest_drain_events(&li);

    litest_device_destroy(litest_device);
    litest_drain_events(&li);

    let status =
        libinput_device_config_send_events_set_mode(&device, LIBINPUT_CONFIG_SEND_EVENTS_ENABLED);
    litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

    // can't really check for much here, this really just exercises the code path.
    litest_assert_empty_queue(&li);

    libinput_device_unref(device);
    litest_destroy_context(li);
}

#[test]
fn device_disable_release_buttons() {
    litest_with_device(DeviceType::Mouse, |dev| {
        let li = &dev.libinput;
        let device = &dev.libinput_device();

        dev.button_click_debounced(li, BTN_LEFT, true);
        litest_drain_events(li);

        let status = libinput_device_config_send_events_set_mode(
            device,
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        litest_wait_for_event(li);
        let event = libinput_get_event(li).expect("event");

        litest_assert_enum_eq!(
            libinput_event_get_type(&event),
            LibinputEventType::PointerButton
        );
        let ptrevent = libinput_event_get_pointer_event(&event).expect("pointer event");
        litest_assert_int_eq!(
            libinput_event_pointer_get_button(ptrevent),
            u32::from(BTN_LEFT)
        );
        litest_assert_enum_eq!(
            libinput_event_pointer_get_button_state(ptrevent),
            LibinputButtonState::Released
        );

        drop(event);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn device_disable_release_keys() {
    litest_with_device(DeviceType::Keyboard, |dev| {
        let li = &dev.libinput;
        let device = &dev.libinput_device();

        dev.keyboard_key(KEY_A, true);
        litest_drain_events(li);

        let status = libinput_device_config_send_events_set_mode(
            device,
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        litest_wait_for_event(li);
        let event = libinput_get_event(li).expect("event");

        litest_assert_enum_eq!(
            libinput_event_get_type(&event),
            LibinputEventType::KeyboardKey
        );
        let kbdevent = libinput_event_get_keyboard_event(&event).expect("keyboard event");
        litest_assert_int_eq!(libinput_event_keyboard_get_key(kbdevent), u32::from(KEY_A));
        litest_assert_enum_eq!(
            libinput_event_keyboard_get_key_state(kbdevent),
            LibinputKeyState::Released
        );

        drop(event);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn device_disable_release_tap() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let device = &dev.libinput_device();

        libinput_device_config_tap_set_enabled(device, LibinputConfigTapState::Enabled);

        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_up(0);

        litest_dispatch(li);

        let status = libinput_device_config_send_events_set_mode(
            device,
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        // tap happened before suspending, so we still expect the event

        litest_timeout_tap(li);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);

        litest_assert_empty_queue(li);

        // resume, make sure we don't get anything
        let status = libinput_device_config_send_events_set_mode(
            device,
            LIBINPUT_CONFIG_SEND_EVENTS_ENABLED,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        litest_dispatch(li);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn device_disable_release_tap_n_drag() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let device = &dev.libinput_device();

        libinput_device_config_tap_set_enabled(device, LibinputConfigTapState::Enabled);

        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_up(0);
        dev.touch_down(0, 50.0, 50.0);
        litest_timeout_tap(li);

        let status = libinput_device_config_send_events_set_mode(
            device,
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        litest_dispatch(li);
        dev.touch_up(0);

        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
        litest_assert_button_event(li, u32::from(BTN_LEFT), LibinputButtonState::Released);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn device_disable_release_softbutton() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_APPLE_CLICKPAD, |dev| {
        let li = &dev.libinput;
        let device = &dev.libinput_device();

        litest_drain_events(li);

        dev.touch_down(0, 90.0, 90.0);
        dev.button_click_debounced(li, BTN_LEFT, true);

        // make sure softbutton works
        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Pressed);
        // disable
        let status = libinput_device_config_send_events_set_mode(
            device,
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        litest_assert_button_event(li, u32::from(BTN_RIGHT), LibinputButtonState::Released);

        litest_assert_empty_queue(li);

        dev.button_click_debounced(li, BTN_LEFT, false);
        dev.touch_up(0);

        litest_assert_empty_queue(li);

        // resume, make sure we don't get anything
        let status = libinput_device_config_send_events_set_mode(
            device,
            LIBINPUT_CONFIG_SEND_EVENTS_ENABLED,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        litest_dispatch(li);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn device_disable_topsoftbutton() {
    litest_for_each_device(LITEST_TOPBUTTONPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let device = &dev.libinput_device();

        let trackpoint = litest_add_device(&dev.context(), DeviceType::Trackpoint);

        let status = libinput_device_config_send_events_set_mode(
            device,
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        litest_drain_events(li);

        dev.touch_down(0, 90.0, 10.0);
        dev.button_click_debounced(li, BTN_LEFT, true);
        dev.button_click_debounced(li, BTN_LEFT, false);
        dev.touch_up(0);

        litest_wait_for_event(li);
        let event = libinput_get_event(li).expect("event");
        litest_assert_enum_eq!(
            libinput_event_get_type(&event),
            LibinputEventType::PointerButton
        );
        litest_assert_ptr_eq!(
            libinput_event_get_device(&event),
            trackpoint.libinput_device()
        );
        let ptrevent = libinput_event_get_pointer_event(&event).expect("pointer event");
        litest_assert_int_eq!(
            libinput_event_pointer_get_button(ptrevent),
            u32::from(BTN_RIGHT)
        );
        litest_assert_enum_eq!(
            libinput_event_pointer_get_button_state(ptrevent),
            LibinputButtonState::Pressed
        );
        drop(event);

        let event = libinput_get_event(li).expect("event");
        litest_assert_enum_eq!(
            libinput_event_get_type(&event),
            LibinputEventType::PointerButton
        );
        litest_assert_ptr_eq!(
            libinput_event_get_device(&event),
            trackpoint.libinput_device()
        );
        let ptrevent = libinput_event_get_pointer_event(&event).expect("pointer event");
        litest_assert_int_eq!(
            libinput_event_pointer_get_button(ptrevent),
            u32::from(BTN_RIGHT)
        );
        litest_assert_enum_eq!(
            libinput_event_pointer_get_button_state(ptrevent),
            LibinputButtonState::Released
        );
        drop(event);

        litest_assert_empty_queue(li);

        litest_device_destroy(trackpoint);
    });
}

#[test]
fn device_ids() {
    litest_for_each_device(LITEST_ANY, LITEST_ANY, |dev| {
        let (name, bus, pid, vid) = {
            let desc = dev.evdev();
            (
                desc.get_name().to_owned(),
                desc.get_id_bustype() as u32,
                desc.get_id_product() as u32,
                desc.get_id_vendor() as u32,
            )
        };

        litest_assert_str_eq!(name, libinput_device_get_name(&dev.libinput_device()));
        litest_assert_int_eq!(bus, libinput_device_get_id_bustype(&dev.libinput_device()));
        litest_assert_int_eq!(pid, libinput_device_get_id_product(&dev.libinput_device()));
        litest_assert_int_eq!(vid, libinput_device_get_id_vendor(&dev.libinput_device()));
    });
}

#[test]
fn device_get_udev_handle() {
    litest_for_each_device(LITEST_ANY, LITEST_ANY, |dev| {
        let udev_device = libinput_device_get_udev_device(&dev.libinput_device());
        litest_assert_notnull!(udev_device);
    });
}

#[test]
fn device_context() {
    litest_with_device(DeviceType::SynapticsClickpadX220, |dev| {
        litest_assert!(dev.libinput == libinput_device_get_context(&dev.libinput_device()));
        let seat = libinput_device_get_seat(&dev.libinput_device());
        litest_assert!(dev.libinput == libinput_seat_get_context(&seat));
    });
}

#[test]
fn device_user_data() {
    litest_with_device(DeviceType::SynapticsClickpadX220, |dev| {
        let device = &dev.libinput_device();
        let userdata = Rc::new(0i32); // not referenced

        litest_assert!(libinput_device_get_user_data(device).is_none());
        libinput_device_set_user_data(device, Some(userdata.clone() as Rc<dyn Any>));
        litest_assert!(is_same_data(
            &libinput_device_get_user_data(device),
            &userdata
        ));
        libinput_device_set_user_data(device, None);
        litest_assert!(libinput_device_get_user_data(device).is_none());
    });
}

#[test]
fn device_group_get() {
    litest_for_each_device(LITEST_ANY, LITEST_ANY, |dev| {
        let userdata = Rc::new(10i32);

        let group = libinput_device_get_device_group(&dev.libinput_device());
        litest_assert_notnull!(group.try_deref());

        let group_ref = libinput_device_group_ref(&group);

        libinput_device_group_set_user_data(&group, Some(userdata.clone() as Rc<dyn Any>));
        litest_assert!(is_same_data(
            &libinput_device_group_get_user_data(&group),
            &userdata
        ));

        libinput_device_group_unref(group_ref);
    });
}

#[test]
fn device_group_ref() {
    let li = litest_create_context();
    let dev = litest_add_device(&li, DeviceType::Mouse);

    // `group` is the reference that libinput_device_group_ref(group) takes in the C test
    let group = libinput_device_get_device_group(&dev.libinput_device());
    litest_assert_notnull!(group.try_deref());

    let device = libinput_device_ref(&dev.libinput_device());
    litest_drain_events(&li);
    litest_device_destroy(dev);
    litest_drain_events(&li);

    // make sure the device is dead but the group is still around
    litest_assert!(libinput_device_unref(device).expired());

    // PORT: each `Sp` is one counted reference: `group` is the one taken by the first libinput_device_group_ref(group).
    let group2 = libinput_device_group_ref(&group);
    litest_assert_notnull!(libinput_device_group_unref(group2).try_deref());
    litest_assert!(libinput_device_group_unref(group).is_null());

    litest_destroy_context(li);
}

#[test]
fn device_group_leak() {
    let li = litest_create_context();
    let uinput = pointer_device(&li);
    let device = add_uinput(&li, &uinput);

    let group = libinput_device_get_device_group(&device);
    let _group_ref = group.clone(); // libinput_device_group_ref(group)

    libinput_path_remove_device(&device);

    drop(uinput);

    // the device group leaks, check valgrind
    litest_destroy_context(li);
}

#[test]
fn abs_device_missing_one_abs() {
    let params = Parameters::new().named_i32(
        "axis",
        &[litest_named_i32!(ABS_X), litest_named_i32!(ABS_Y)],
    );
    litest_for_each_params(&params, |params| {
        let axis = params.get_i32("axis") as u16;

        let li = litest_create_context();
        let uinput = litest_create_uinput_device(
            &li.env,
            "test device",
            None,
            &[(EV_KEY, BTN_LEFT), (EV_KEY, BTN_RIGHT), (EV_ABS, axis)],
        );
        litest_disable_log_handler(&li);
        let device = add_uinput(&li, &uinput);
        litest_restore_log_handler(&li);
        litest_assert!(!device.valid());

        drop(uinput);
        litest_destroy_context(li);
    });
}

#[test]
fn abs_mt_device_missing_one_mt_abs() {
    let params = Parameters::new().named_i32(
        "axis",
        &[
            litest_named_i32!(ABS_MT_POSITION_X),
            litest_named_i32!(ABS_MT_POSITION_Y),
        ],
    );
    litest_for_each_params(&params, |params| {
        let axis = params.get_i32("axis") as u16;

        let li = litest_create_context();
        let uinput = litest_create_uinput_device(
            &li.env,
            "test device",
            None,
            &[
                (EV_KEY, BTN_LEFT),
                (EV_KEY, BTN_RIGHT),
                (EV_ABS, ABS_X),
                (EV_ABS, ABS_Y),
                (EV_ABS, ABS_MT_SLOT),
                (EV_ABS, axis),
            ],
        );
        litest_disable_log_handler(&li);
        let device = add_uinput(&li, &uinput);
        litest_restore_log_handler(&li);
        litest_assert!(!device.valid());

        drop(uinput);
        litest_destroy_context(li);
    });
}

fn assert_device_ignored(li: &Ctx, absinfo: &[AbsDef]) {
    let uinput = litest_create_uinput_abs_device(
        &li.env,
        "test device",
        None,
        absinfo,
        &[(EV_KEY, BTN_LEFT), (EV_KEY, BTN_RIGHT)],
    );
    let device = add_uinput(li, &uinput);
    litest_assert_ptr_null!(device);
    drop(uinput);
}

#[test]
fn abs_device_no_range() {
    litest_for_each_range(&range_init_exclusive(0, i32::from(ABS_MISC)), |code| {
        // set x/y so libinput doesn't just reject for missing axes
        let absinfo = [
            abs(ABS_X, 0, 10, 0, 0, 0),
            abs(ABS_Y, 0, 10, 0, 0, 0),
            abs(code as u16, 0, 0, 0, 0, 0),
        ];

        let li = litest_create_context();
        litest_disable_log_handler(&li);

        assert_device_ignored(&li, &absinfo);

        litest_restore_log_handler(&li);
        litest_destroy_context(li);
    });
}

#[test]
fn abs_mt_device_no_range() {
    litest_for_each_range(
        &range_init_exclusive(i32::from(ABS_MT_SLOT) + 1, i32::from(ABS_CNT)),
        |code| {
            // set x/y so libinput doesn't just reject for missing axes
            let absinfo = [
                abs(ABS_X, 0, 10, 0, 0, 0),
                abs(ABS_Y, 0, 10, 0, 0, 0),
                abs(ABS_MT_SLOT, 0, 10, 0, 0, 0),
                abs(ABS_MT_TRACKING_ID, 0, 255, 0, 0, 0),
                abs(ABS_MT_POSITION_X, 0, 10, 0, 0, 0),
                abs(ABS_MT_POSITION_Y, 0, 10, 0, 0, 0),
                abs(code as u16, 0, 0, 0, 0, 0),
            ];

            let li = litest_create_context();
            litest_disable_log_handler(&li);

            if code != i32::from(ABS_MT_TOOL_TYPE) && code != i32::from(ABS_MT_TRACKING_ID) {
                // kernel overrides it
                assert_device_ignored(&li, &absinfo);
            }

            litest_restore_log_handler(&li);
            litest_destroy_context(li);
        },
    );
}

#[test]
fn abs_device_missing_res() {
    let params = Parameters::new().named_i32(
        "axis",
        &[litest_named_i32!(ABS_X), litest_named_i32!(ABS_Y)],
    );
    litest_for_each_params(&params, |params| {
        let mut absinfo = [abs(ABS_X, 0, 10, 0, 0, 10), abs(ABS_Y, 0, 10, 0, 0, 10)];
        let axis = params.get_i32("axis");

        match axis {
            a if a == i32::from(ABS_X) => absinfo[0].resolution = 0,
            a if a == i32::from(ABS_Y) => absinfo[1].resolution = 0,
            _ => litest_abort_msg!("Invalid test parameter {}", axis),
        }

        let li = litest_create_context();
        litest_disable_log_handler(&li);

        assert_device_ignored(&li, &absinfo);

        litest_restore_log_handler(&li);
        litest_destroy_context(li);
    });
}

#[test]
fn abs_mt_device_missing_res() {
    let params = Parameters::new().named_i32(
        "axis",
        &[
            litest_named_i32!(ABS_MT_POSITION_X),
            litest_named_i32!(ABS_MT_POSITION_Y),
        ],
    );
    litest_for_each_params(&params, |params| {
        let mut absinfo = [
            abs(ABS_X, 0, 10, 0, 0, 10),
            abs(ABS_Y, 0, 10, 0, 0, 10),
            abs(ABS_MT_SLOT, 0, 2, 0, 0, 0),
            abs(ABS_MT_TRACKING_ID, 0, 255, 0, 0, 0),
            abs(ABS_MT_POSITION_X, 0, 10, 0, 0, 10),
            abs(ABS_MT_POSITION_Y, 0, 10, 0, 0, 10),
        ];

        let axis = params.get_i32("axis");

        match axis {
            a if a == i32::from(ABS_MT_POSITION_X) => absinfo[4].resolution = 0,
            a if a == i32::from(ABS_MT_POSITION_Y) => absinfo[5].resolution = 0,
            _ => litest_abort_msg!("Invalid test parameter {}", axis),
        }

        let li = litest_create_context();
        litest_disable_log_handler(&li);
        assert_device_ignored(&li, &absinfo);

        litest_restore_log_handler(&li);
        litest_destroy_context(li);
    });
}

#[test]
fn ignore_joystick() {
    let absinfo = [
        abs(ABS_X, 0, 10, 0, 0, 10),
        abs(ABS_Y, 0, 10, 0, 0, 10),
        abs(ABS_RX, 0, 10, 0, 0, 10),
        abs(ABS_RY, 0, 10, 0, 0, 10),
        abs(ABS_THROTTLE, 0, 2, 0, 0, 0),
        abs(ABS_RUDDER, 0, 255, 0, 0, 0),
    ];

    let li = litest_create_context();
    litest_disable_log_handler(&li);
    litest_drain_events(&li);

    let uinput = litest_create_uinput_abs_device(
        &li.env,
        "joystick test device",
        None,
        &absinfo,
        &[(EV_KEY, BTN_TRIGGER), (EV_KEY, BTN_A)],
    );
    let device = add_uinput(&li, &uinput);
    litest_assert_ptr_null!(device);
    drop(uinput);
    litest_restore_log_handler(&li);
    litest_destroy_context(li);
}

#[test]
fn device_wheel_only() {
    litest_for_each_device(
        LITEST_WHEEL,
        LITEST_RELATIVE | LITEST_ABSOLUTE | LITEST_TABLET,
        |dev| {
            let device = &dev.libinput_device();

            litest_assert!(
                libinput_device_has_capability(device, LibinputDeviceCapability::Pointer) != 0
            );
        },
    );
}

#[test]
fn device_accelerometer() {
    let absinfo = [
        abs(ABS_X, 0, 10, 0, 0, 10),
        abs(ABS_Y, 0, 10, 0, 0, 10),
        abs(ABS_Z, 0, 10, 0, 0, 10),
    ];

    let li = litest_create_context();
    litest_disable_log_handler(&li);

    let uinput = litest_create_uinput_abs_device(&li.env, "test device", None, &absinfo, &[]);
    let device = add_uinput(&li, &uinput);
    litest_assert_ptr_null!(device);
    drop(uinput);
    litest_restore_log_handler(&li);
    litest_destroy_context(li);
}

#[test]
fn device_udev_tag_wacom_tablet() {
    litest_for_each_device(LITEST_TABLET, LITEST_TOTEM, |dev| {
        let device = &dev.libinput_device();

        let d = libinput_device_get_udev_device(device).expect("udev device");
        let prop = d.property_value("ID_INPUT_TABLET");

        litest_assert_notnull!(prop);
    });
}

#[test]
fn device_nonpointer_rel() {
    let li = litest_create_context();
    let uinput = litest_create_uinput_device(
        &li.env,
        "test device",
        None,
        &[
            (EV_KEY, KEY_A),
            (EV_KEY, KEY_B),
            (EV_REL, REL_X),
            (EV_REL, REL_Y),
        ],
    );
    let device = add_uinput(&li, &uinput);
    litest_assert!(device.valid());

    litest_disable_log_handler(&li);
    for _ in 0..100 {
        uinput.write_event(EV_REL, REL_X, 1);
        uinput.write_event(EV_REL, REL_Y, -1);
        uinput.write_event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(&li);
    }
    litest_restore_log_handler(&li);

    drop(uinput);
    litest_destroy_context(li);
}

#[test]
fn device_touchpad_rel() {
    let abs_events = [
        abs(ABS_X, 0, 10, 0, 0, 10),
        abs(ABS_Y, 0, 10, 0, 0, 10),
        abs(ABS_MT_SLOT, 0, 2, 0, 0, 0),
        abs(ABS_MT_TRACKING_ID, 0, 255, 0, 0, 0),
        abs(ABS_MT_POSITION_X, 0, 10, 0, 0, 10),
        abs(ABS_MT_POSITION_Y, 0, 10, 0, 0, 10),
    ];

    let li = litest_create_context();
    let uinput = litest_create_uinput_abs_device(
        &li.env,
        "test device",
        None,
        &abs_events,
        &[
            (EV_KEY, BTN_TOOL_FINGER),
            (EV_KEY, BTN_TOUCH),
            (EV_REL, REL_X),
            (EV_REL, REL_Y),
        ],
    );
    let device = add_uinput(&li, &uinput);
    litest_assert!(device.valid());

    for _ in 0..100 {
        uinput.write_event(EV_REL, REL_X, 1);
        uinput.write_event(EV_REL, REL_Y, -1);
        uinput.write_event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(&li);
    }

    drop(uinput);
    litest_destroy_context(li);
}

#[test]
fn device_touch_rel() {
    let abs_events = [
        abs(ABS_X, 0, 10, 0, 0, 10),
        abs(ABS_Y, 0, 10, 0, 0, 10),
        abs(ABS_MT_SLOT, 0, 2, 0, 0, 0),
        abs(ABS_MT_TRACKING_ID, 0, 255, 0, 0, 0),
        abs(ABS_MT_POSITION_X, 0, 10, 0, 0, 10),
        abs(ABS_MT_POSITION_Y, 0, 10, 0, 0, 10),
    ];

    let li = litest_create_context();
    let uinput = litest_create_uinput_abs_device(
        &li.env,
        "test device",
        None,
        &abs_events,
        &[(EV_KEY, BTN_TOUCH), (EV_REL, REL_X), (EV_REL, REL_Y)],
    );
    let device = add_uinput(&li, &uinput);
    litest_assert!(device.valid());

    litest_disable_log_handler(&li);
    for _ in 0..100 {
        uinput.write_event(EV_REL, REL_X, 1);
        uinput.write_event(EV_REL, REL_Y, -1);
        uinput.write_event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(&li);
    }
    litest_restore_log_handler(&li);

    drop(uinput);
    litest_destroy_context(li);
}

#[test]
fn device_abs_rel() {
    let abs_events = [abs(ABS_X, 0, 10, 0, 0, 10), abs(ABS_Y, 0, 10, 0, 0, 10)];

    let li = litest_create_context();
    let uinput = litest_create_uinput_abs_device(
        &li.env,
        "test device",
        None,
        &abs_events,
        &[
            (EV_KEY, BTN_TOUCH),
            (EV_KEY, BTN_LEFT),
            (EV_REL, REL_X),
            (EV_REL, REL_Y),
        ],
    );
    let device = add_uinput(&li, &uinput);
    litest_assert!(device.valid());

    for _ in 0..100 {
        uinput.write_event(EV_REL, REL_X, 1);
        uinput.write_event(EV_REL, REL_Y, -1);
        uinput.write_event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(&li);
    }

    drop(uinput);
    litest_destroy_context(li);
}

#[test]
fn device_quirks_no_abs_mt_y() {
    litest_with_device(DeviceType::AnkerMouseKbd, |dev| {
        let li = &dev.libinput;
        let mut hi_res_event_found = false;
        let mut low_res_event_found = false;

        litest_drain_events(li);

        dev.event(EV_REL, REL_HWHEEL, 1);
        dev.event(EV_REL, REL_HWHEEL_HI_RES, 120);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        // both high and low scroll end events must be sent
        for _ in 0..2 {
            let event = libinput_get_event(li).expect("event");
            litest_is_axis_event(
                &event,
                LibinputEventType::PointerScrollWheel,
                LibinputPointerAxis::ScrollHorizontal,
                Some(LibinputPointerAxisSource::Wheel),
            );

            if litest_is_high_res_axis_event(&event) {
                litest_assert!(!hi_res_event_found);
                hi_res_event_found = true;
            } else {
                litest_assert!(!low_res_event_found);
                low_res_event_found = true;
            }

            drop(event);
        }

        litest_assert!(low_res_event_found);
        litest_assert!(hi_res_event_found);

        for code in (ABS_MISC + 1)..ABS_MAX {
            dev.event(EV_ABS, code, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_assert_empty_queue(li);
        }
    });
}

#[test]
fn device_quirks_cyborg_rat_mode_button() {
    litest_with_device(DeviceType::CyborgRat, |dev| {
        let device = &dev.libinput_device();
        let li = &dev.libinput;

        litest_assert!(libinput_device_pointer_has_button(device, 0x118) == 0);
        litest_assert!(libinput_device_pointer_has_button(device, 0x119) == 0);
        litest_assert!(libinput_device_pointer_has_button(device, 0x11a) == 0);

        litest_drain_events(li);

        dev.event(EV_KEY, 0x118, 0);
        dev.event(EV_KEY, 0x119, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_assert_empty_queue(li);

        dev.event(EV_KEY, 0x119, 0);
        dev.event(EV_KEY, 0x11a, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_assert_empty_queue(li);

        dev.event(EV_KEY, 0x11a, 0);
        dev.event(EV_KEY, 0x118, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn device_quirks_apple_magicmouse() {
    litest_with_device(DeviceType::Magicmouse, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        // ensure we get no events from the touch
        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 80.0, 80.0, 10);
        dev.touch_up(0);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn device_quirks_logitech_marble_mouse() {
    litest_with_device(DeviceType::LogitechTrackball, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        litest_assert!(
            libinput_device_pointer_has_button(&dev.libinput_device(), u32::from(BTN_MIDDLE)) == 0
        );
    });
}

#[test]
fn device_quirks() {
    let debug_messages: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let (mut disable_key_f1, mut enable_btn_left, mut disable_pointingstick, mut enable_buttonpad) =
        (false, false, false, false);
    let (mut enable_direct, mut disable_direct, mut enable_semi_mt, mut disable_semi_mt) =
        (false, false, false, false);

    let li = litest_create_context();
    libinput_log_set_priority(&li, LibinputLogPriority::Debug);
    let messages = debug_messages.clone();
    // debug_log_handler
    libinput_log_set_handler(
        &li,
        Some(Rc::new(
            move |_li: &Libinput, priority: LibinputLogPriority, message: &str| {
                if priority != LibinputLogPriority::Debug {
                    return;
                }

                let mut messages = messages.borrow_mut();
                if messages.len() >= 64 {
                    litest_abort_msg!("Out of space for debug messages");
                }
                messages.push(message.to_owned());
            },
        )),
    );
    let dev = litest_add_device(&li, DeviceType::KeyboardQuirked);
    let device = &dev.libinput_device();

    litest_assert!(libinput_device_pointer_has_button(device, u32::from(BTN_LEFT)) != 0);
    litest_assert!(
        libinput_device_pointer_has_button(&dev.libinput_device(), u32::from(BTN_RIGHT)) != 0
    );
    litest_assert!(libinput_device_pointer_has_button(device, u32::from(BTN_MIDDLE)) == 0);
    litest_assert!(
        libinput_device_keyboard_has_key(&dev.libinput_device(), u32::from(KEY_F1)) == 0
    );
    litest_assert!(
        libinput_device_keyboard_has_key(&dev.libinput_device(), u32::from(KEY_F2)) == 0
    );
    litest_assert!(
        libinput_device_keyboard_has_key(&dev.libinput_device(), u32::from(KEY_F3)) == 0
    );

    // Scrape the debug messages for confirmation that our quirks are triggered, the above checks cannot work
    // non-key codes
    for message in debug_messages.borrow().iter() {
        if message.contains("disabling EV_KEY KEY_F1") {
            disable_key_f1 = true;
        }
        if message.contains("enabling EV_KEY BTN_LEFT") {
            enable_btn_left = true;
        }
        if message.contains("enabling INPUT_PROP_BUTTONPAD") {
            enable_buttonpad = true;
        }
        if message.contains("disabling INPUT_PROP_POINTING_STICK") {
            disable_pointingstick = true;
        }
        if message.contains("enabling INPUT_PROP_DIRECT") {
            litest_assert!(!disable_direct);
            enable_direct = true;
        }
        if message.contains("disabling INPUT_PROP_DIRECT") {
            litest_assert!(enable_direct);
            disable_direct = true;
        }
        if message.contains("enabling INPUT_PROP_SEMI_MT") {
            litest_assert!(disable_semi_mt);
            enable_semi_mt = true;
        }
        if message.contains("disabling INPUT_PROP_SEMI_MT") {
            litest_assert!(!enable_semi_mt);
            disable_semi_mt = true;
        }
    }

    litest_assert!(disable_key_f1);
    litest_assert!(enable_btn_left);
    litest_assert!(enable_buttonpad);
    litest_assert!(disable_pointingstick);
    litest_assert!(enable_direct);
    litest_assert!(disable_direct);
    litest_assert!(enable_semi_mt);
    litest_assert!(disable_semi_mt);

    litest_disable_log_handler(&li);

    litest_device_destroy(dev);
    litest_destroy_context(li);
}

#[test]
fn device_capability_at_least_one() {
    litest_for_each_device(LITEST_ANY, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();
        let caps = [
            LibinputDeviceCapability::Keyboard,
            LibinputDeviceCapability::Pointer,
            LibinputDeviceCapability::Touch,
            LibinputDeviceCapability::TabletTool,
            LibinputDeviceCapability::TabletPad,
            LibinputDeviceCapability::Gesture,
            LibinputDeviceCapability::Switch,
        ];
        let mut ncaps = 0;

        for cap in caps {
            if libinput_device_has_capability(device, cap) != 0 {
                ncaps += 1;
            }
        }
        litest_assert_int_gt!(ncaps, 0);
    });
}

#[test]
fn device_capability_check_invalid() {
    litest_for_each_device(LITEST_ANY, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        litest_assert!(libinput_device_has_capability_raw(device, -1) == 0);
        litest_assert!(libinput_device_has_capability_raw(device, 7) == 0);
        litest_assert!(libinput_device_has_capability_raw(device, 0xffff) == 0);
    });
}

#[test]
fn device_capability_nocaps_ignored() {
    // SW_PEN_INSERTED isn't handled in libinput so the device is processed but ends up without seat capabilities
    // and is ignored.
    let li = litest_create_context();
    let uinput =
        litest_create_uinput_device(&li.env, "test device", None, &[(EV_SW, SW_PEN_INSERTED)]);
    let device = add_uinput(&li, &uinput);
    litest_assert_ptr_null!(device);

    drop(uinput);
    litest_destroy_context(li);
}

#[test]
fn device_has_size() {
    fn has_size(dev: &LitestDevice) {
        let device = &dev.libinput_device();

        let size = libinput_device_get_size(device);
        litest_assert!(size.is_some());
        let (w, h) = size.unwrap();
        // This matches the current set of test devices but may fail if newer ones are added
        litest_assert_double_gt!(w, 30);
        litest_assert_double_gt!(h, 20);
    }

    litest_for_each_device(LITEST_TOUCHPAD, LITEST_ANY, has_size);
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, has_size);
}

#[test]
fn device_has_no_size() {
    litest_for_each_device(
        LITEST_ANY,
        LITEST_TOUCHPAD
            | LITEST_TABLET
            | LITEST_TOUCH
            | LITEST_ABSOLUTE
            | LITEST_SINGLE_TOUCH
            | LITEST_TOTEM,
        |dev| {
            let device = &dev.libinput_device();
            let (w, h) = (45.0, 67.0);

            let rc = if libinput_device_get_size(device).is_some() {
                0
            } else {
                -1
            };
            litest_assert_int_eq!(rc, -1);
            litest_assert_double_eq!(w, 45);
            litest_assert_double_eq!(h, 67);
        },
    );
}

#[test]
fn device_get_output() {
    litest_with_device(DeviceType::CalibratedTouchscreen, |dev| {
        let device = &dev.libinput_device();

        let output_name = libinput_device_get_output_name(device);
        litest_assert_str_eq!(output_name.expect("output name"), "myOutput");
    });
}

#[test]
fn device_no_output() {
    fn no_output(dev: &LitestDevice) {
        let device = &dev.libinput_device();

        let output_name = libinput_device_get_output_name(device);
        litest_assert!(output_name.is_none());
    }

    litest_for_each_device(LITEST_RELATIVE, LITEST_ANY, no_output);
    litest_for_each_device(LITEST_KEYS, LITEST_ANY, no_output);
}

#[test]
fn device_seat_phys_name() {
    litest_for_each_device(LITEST_ANY, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();
        let seat = libinput_device_get_seat(device);

        let seat_name = libinput_seat_get_physical_name(&seat);
        litest_assert!(seat_name == "seat0");
    });
}

#[test]
fn device_button_down_remove() {
    litest_for_each_device(LITEST_BUTTON, LITEST_ANY, |lidev| {
        for code in 0..KEY_MAX {
            let (mut have_down, mut have_up) = (false, false);
            let (mut button_down, mut button_up) = (0u32, 0u32);

            let Some(keyname) = event_code_get_name(EV_KEY, code) else {
                continue;
            };
            if !strstartswith(keyname, "BTN_") || strstartswith(keyname, "BTN_TOOL_") {
                continue;
            }

            if !lidev.evdev().has_event_code(EV_KEY, code) {
                continue;
            }

            let li = litest_create_context();
            let dev = litest_add_device(&li, lidev.which);
            litest_drain_events(&li);

            // Clickpads require a touch down to trigger the button press
            if lidev.evdev().has_property(INPUT_PROP_BUTTONPAD) {
                dev.touch_down(0, 20.0, 90.0);
                litest_dispatch(&li);
            }

            dev.event(EV_KEY, code, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(&li);

            litest_device_destroy(dev);
            litest_dispatch(&li);

            while let Some(event) = libinput_get_event(&li) {
                if libinput_event_get_type(&event) != LibinputEventType::PointerButton {
                    continue;
                }

                let p = libinput_event_get_pointer_event(&event).expect("pointer event");
                if libinput_event_pointer_get_button_state(p) == LibinputButtonState::Pressed {
                    litest_assert!(button_down == 0);
                    button_down = libinput_event_pointer_get_button(p);
                } else {
                    litest_assert!(button_up == 0);
                    button_up = libinput_event_pointer_get_button(p);
                    litest_assert_int_eq!(button_down, button_up);
                }
            }

            // upstream never sets have_down and have_up
            litest_assert_int_eq!(have_down, have_up);
            have_down = false;
            have_up = false;
            let _ = (have_down, have_up);

            litest_destroy_context(li);
        }
    });
}

const EXTREME_RANGE_0_TO_INT32MAX: i32 = 0;
const EXTREME_RANGE_INT32MIN_TO_0: i32 = 1;
const EXTREME_RANGE_NEGHALF_TO_POSHALF: i32 = 2;

#[test]
fn abs_device_extreme_axis_range() {
    let params = Parameters::new().named_i32(
        "range",
        &[
            litest_named_i32!(EXTREME_RANGE_0_TO_INT32MAX, "0-to-INT32MAX"),
            litest_named_i32!(EXTREME_RANGE_INT32MIN_TO_0, "INT32MIN-to-0"),
            litest_named_i32!(
                EXTREME_RANGE_NEGHALF_TO_POSHALF,
                "-INT32MAX/2-to-INT32MAX/2"
            ),
        ],
    );
    litest_for_each_params(&params, |params| {
        let idx = params.get_i32("range");
        // All ranges exceed INT32_MAX/2, device should be rejected
        let (min, max) = match idx {
            EXTREME_RANGE_0_TO_INT32MAX => (0, i32::MAX),
            EXTREME_RANGE_INT32MIN_TO_0 => (i32::MIN, 0),
            EXTREME_RANGE_NEGHALF_TO_POSHALF => (-(i32::MAX / 2), i32::MAX / 2),
            _ => unreachable!(),
        };
        let absinfo = [abs(ABS_X, min, max, 0, 0, 0), abs(ABS_Y, 0, 1000, 0, 0, 0)];

        let li = litest_create_context();
        litest_disable_log_handler(&li);
        let uinput = litest_create_uinput_abs_device(
            &li.env,
            "test device",
            None,
            &absinfo,
            &[(EV_KEY, BTN_LEFT), (EV_KEY, BTN_RIGHT)],
        );
        let device = add_uinput(&li, &uinput);
        litest_restore_log_handler(&li);
        litest_assert_ptr_null!(device);

        drop(uinput);
        litest_destroy_context(li);
    });
}

#[test]
fn abs_device_negative_resolution() {
    let absinfo = [
        abs(ABS_X, 0, 1000, 0, 0, -1), // negative resolution
        abs(ABS_Y, 0, 1000, 0, 0, -1), // negative resolution
    ];

    let li = litest_create_context();
    litest_disable_log_handler(&li);
    let uinput = litest_create_uinput_abs_device(
        &li.env,
        "test device",
        None,
        &absinfo,
        &[(EV_KEY, BTN_LEFT), (EV_KEY, BTN_RIGHT)],
    );
    let device = add_uinput(&li, &uinput);
    litest_restore_log_handler(&li);
    // Device should be rejected
    litest_assert_ptr_null!(device);

    drop(uinput);
    litest_destroy_context(li);
}
