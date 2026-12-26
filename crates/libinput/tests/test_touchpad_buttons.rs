// Ported from libinput 1.31.3 (MIT):
//   test/test-touchpad-buttons.c (all 58 tests)
// See LICENSES/libinput-MIT.txt.
//
// PORT: `litest_add(func, required, excluded)` is `litest_for_each_device(required, excluded, ...)`,
// PORT: `litest_add_for_device` is `litest_with_device`, `litest_add_parametrized` loops over the parameters inside
// PORT: the one test; `LITEST_NOT_APPLICABLE` is an early return from the per-device closure.
// PORT: touchpad_click_defaults_none is registered twice upstream (two device matrices); here one test runs both.
// PORT: tests run on simulated devices (see support/), never on uinput.

mod support;

use hypertk_evdev::*;
use hypertk_libinput::libinput::*;
use hypertk_libinput::libinput_private::Libinput;
use hypertk_libinput::path_seat::libinput_path_remove_device;
use support::*;

/// `PRODUCT_ID_APPLE_APPLETOUCH` of libinput-util.h.
const PRODUCT_ID_APPLE_APPLETOUCH: i32 = 0x21a;

/// The `"map"` parameter of the clickfinger tests.
fn clickfinger_map_params() -> Parameters {
    Parameters::new().named_i32(
        "map",
        &[
            litest_named_i32!(LibinputConfigClickfingerButtonMap::Lrm as i32, "LRM"),
            litest_named_i32!(LibinputConfigClickfingerButtonMap::Lmr as i32, "LMR"),
        ],
    )
}

/// `enum libinput_config_clickfinger_button_map map = litest_test_param_get_i32(test_env->params, "map")`
fn clickfinger_map(params: &TestParams) -> LibinputConfigClickfingerButtonMap {
    let map = params.get_i32("map");
    if map == LibinputConfigClickfingerButtonMap::Lrm as i32 {
        LibinputConfigClickfingerButtonMap::Lrm
    } else if map == LibinputConfigClickfingerButtonMap::Lmr as i32 {
        LibinputConfigClickfingerButtonMap::Lmr
    } else {
        litest_abort_msg!("Invalid map range {}", map)
    }
}

/// The physical button click every test spells out: BTN_LEFT down, SYN_REPORT, BTN_LEFT up, SYN_REPORT.
fn left_click(dev: &LitestDevice) {
    dev.event(EV_KEY, BTN_LEFT, 1);
    dev.event(EV_SYN, SYN_REPORT, 0);
    dev.event(EV_KEY, BTN_LEFT, 0);
    dev.event(EV_SYN, SYN_REPORT, 0);
}

fn left_press(dev: &LitestDevice) {
    dev.event(EV_KEY, BTN_LEFT, 1);
    dev.event(EV_SYN, SYN_REPORT, 0);
}

fn left_release(dev: &LitestDevice) {
    dev.event(EV_KEY, BTN_LEFT, 0);
    dev.event(EV_SYN, SYN_REPORT, 0);
}

fn assert_click(li: &Libinput, button: u32) {
    litest_assert_button_event(li, button, LibinputButtonState::Pressed);
    litest_assert_button_event(li, button, LibinputButtonState::Released);
}

const BTN_LEFT_U32: u32 = BTN_LEFT as u32;
const BTN_RIGHT_U32: u32 = BTN_RIGHT as u32;
const BTN_MIDDLE_U32: u32 = BTN_MIDDLE as u32;

#[test]
fn touchpad_button() {
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_CLICKPAD, |dev| {
        let li = &dev.libinput;

        if !dev.evdev().has_event_code(EV_KEY, BTN_LEFT) {
            litest_not_applicable!();
        }

        litest_drain_events(li);

        dev.button_click(BTN_LEFT, true);
        litest_dispatch(li);
        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Pressed);
        dev.button_click(BTN_LEFT, false);
        litest_dispatch(li);
        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Released);
    });
}

#[test]
fn touchpad_click_defaults_clickfinger() {
    litest_for_each_device(LITEST_APPLE_CLICKPAD, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        // call this test for apple touchpads

        let methods = libinput_device_config_click_get_methods(device);
        litest_assert!(methods & LibinputConfigClickMethod::ButtonAreas as u32 != 0);
        litest_assert!(methods & LibinputConfigClickMethod::Clickfinger as u32 != 0);

        let method = libinput_device_config_click_get_method(device);
        litest_assert_enum_eq!(method, LibinputConfigClickMethod::Clickfinger);
        let method = libinput_device_config_click_get_default_method(device);
        litest_assert_enum_eq!(method, LibinputConfigClickMethod::Clickfinger);

        let status =
            libinput_device_config_click_set_method(device, LibinputConfigClickMethod::ButtonAreas);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        let status =
            libinput_device_config_click_set_method(device, LibinputConfigClickMethod::None);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
    });
}

#[test]
fn touchpad_click_default_clickfinger_map() {
    litest_for_each_device(LITEST_APPLE_CLICKPAD, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        let map = libinput_device_config_click_get_clickfinger_button_map(device);
        litest_assert_enum_eq!(map, LibinputConfigClickfingerButtonMap::Lrm);
        let map = libinput_device_config_click_get_default_clickfinger_button_map(device);
        litest_assert_enum_eq!(map, LibinputConfigClickfingerButtonMap::Lrm);
    });
}

#[test]
fn touchpad_click_set_clickfinger_map() {
    litest_for_each_device(LITEST_APPLE_CLICKPAD, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        let map = LibinputConfigClickfingerButtonMap::Lrm;
        let status = libinput_device_config_click_set_clickfinger_button_map(device, map);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        let map = libinput_device_config_click_get_clickfinger_button_map(&dev.libinput_device());
        litest_assert_enum_eq!(map, LibinputConfigClickfingerButtonMap::Lrm);

        let map = LibinputConfigClickfingerButtonMap::Lmr;
        let status = libinput_device_config_click_set_clickfinger_button_map(device, map);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        let map = libinput_device_config_click_get_clickfinger_button_map(&dev.libinput_device());
        litest_assert_enum_eq!(map, LibinputConfigClickfingerButtonMap::Lmr);

        // Out-of-range values go through the raw-integer entry point, since the enum API cannot express them.
        let map = (LibinputConfigClickfingerButtonMap::Lrm as u32).wrapping_sub(1);
        let status = libinput_device_config_click_set_clickfinger_button_map_raw(device, map);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);

        let map = LibinputConfigClickfingerButtonMap::Lmr as u32 + 1;
        let status = libinput_device_config_click_set_clickfinger_button_map_raw(device, map);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
    });
}

#[test]
fn touchpad_click_defaults_btnarea() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_APPLE_CLICKPAD, |dev| {
        let device = &dev.libinput_device();

        // call this test for non-apple clickpads

        let methods = libinput_device_config_click_get_methods(device);
        litest_assert!(methods & LibinputConfigClickMethod::Clickfinger as u32 != 0);
        litest_assert!(methods & LibinputConfigClickMethod::ButtonAreas as u32 != 0);

        let method = libinput_device_config_click_get_method(device);
        litest_assert_enum_eq!(method, LibinputConfigClickMethod::ButtonAreas);
        let method = libinput_device_config_click_get_default_method(device);
        litest_assert_enum_eq!(method, LibinputConfigClickMethod::ButtonAreas);

        let status =
            libinput_device_config_click_set_method(device, LibinputConfigClickMethod::Clickfinger);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        let status =
            libinput_device_config_click_set_method(device, LibinputConfigClickMethod::None);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
    });
}

#[test]
fn touchpad_click_defaults_none() {
    let body = |dev: &LitestDevice| {
        let device = &dev.libinput_device();

        if dev.evdev().get_id_vendor() == VENDOR_ID_APPLE as i32
            && dev.evdev().get_id_product() == PRODUCT_ID_APPLE_APPLETOUCH
        {
            litest_not_applicable!();
        }

        // call this test for non-clickpads and non-touchpads

        let methods = libinput_device_config_click_get_methods(device);
        litest_assert_int_eq!(methods, 0u32);

        let method = libinput_device_config_click_get_method(device);
        litest_assert_enum_eq!(method, LibinputConfigClickMethod::None);
        let method = libinput_device_config_click_get_default_method(device);
        litest_assert_enum_eq!(method, LibinputConfigClickMethod::None);

        let status =
            libinput_device_config_click_set_method(device, LibinputConfigClickMethod::Clickfinger);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);
        let status =
            libinput_device_config_click_set_method(device, LibinputConfigClickMethod::ButtonAreas);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);
    };
    litest_for_each_device(LITEST_TOUCHPAD, LITEST_CLICKPAD, body);
    litest_for_each_device(LITEST_ANY, LITEST_TOUCHPAD, body);
}

#[test]
fn touchpad_1fg_clickfinger() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_enable_clickfinger(dev);

        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        left_click(dev);
        dev.touch_up(0);

        litest_dispatch(li);

        assert_click(li, BTN_LEFT_U32);
    });
}

#[test]
fn touchpad_1fg_clickfinger_no_touch() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if dev.which == DeviceType::SynapticsPhantomclicks {
            // The XPS 15 9500 touchpad has the ModelTouchpadPhantomClicks quirk enabled and doesn't generate events
            // without touches.
            litest_not_applicable!();
        }

        litest_enable_clickfinger(dev);

        litest_drain_events(li);

        left_click(dev);

        litest_dispatch(li);

        assert_click(li, BTN_LEFT_U32);
    });
}

#[test]
fn touchpad_1fg_clickfinger_no_touch_phantomclicks() {
    litest_with_device(DeviceType::SynapticsPhantomclicks, |dev| {
        let li = &dev.libinput;

        litest_enable_clickfinger(dev);

        litest_drain_events(li);

        left_click(dev);

        litest_dispatch(li);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_2fg_clickfinger() {
    litest_for_each_device_params(
        LITEST_CLICKPAD,
        LITEST_ANY,
        &clickfinger_map_params(),
        |dev, params| {
            let li = &dev.libinput;
            let map = clickfinger_map(params);

            litest_enable_clickfinger(dev);
            litest_set_clickfinger_map(dev, map);

            let button = match map {
                LibinputConfigClickfingerButtonMap::Lrm => BTN_RIGHT_U32,
                LibinputConfigClickfingerButtonMap::Lmr => BTN_MIDDLE_U32,
            };

            litest_drain_events(li);

            dev.touch_down(0, 50.0, 50.0);
            dev.touch_down(1, 70.0, 70.0);
            left_click(dev);
            dev.touch_up(0);
            dev.touch_up(1);

            litest_dispatch(li);

            assert_click(li, button);
        },
    );
}

#[test]
fn touchpad_3fg_clickfinger() {
    litest_for_each_device_params(
        LITEST_CLICKPAD,
        LITEST_ANY,
        &clickfinger_map_params(),
        |dev, params| {
            let li = &dev.libinput;
            let map = clickfinger_map(params);

            if litest_slot_count(dev) < 3 {
                litest_not_applicable!();
            }

            litest_enable_clickfinger(dev);
            litest_set_clickfinger_map(dev, map);

            let button = match map {
                LibinputConfigClickfingerButtonMap::Lrm => BTN_MIDDLE_U32,
                LibinputConfigClickfingerButtonMap::Lmr => BTN_RIGHT_U32,
            };

            litest_drain_events(li);

            dev.touch_down(0, 50.0, 50.0);
            dev.touch_down(1, 60.0, 70.0);
            dev.touch_down(2, 70.0, 70.0);
            left_click(dev);
            dev.touch_up(0);
            dev.touch_up(1);
            dev.touch_up(2);

            litest_dispatch(li);

            assert_click(li, button);
        },
    );
}

#[test]
fn touchpad_3fg_clickfinger_btntool() {
    litest_for_each_device_params(
        LITEST_CLICKPAD,
        LITEST_ANY,
        &clickfinger_map_params(),
        |dev, params| {
            let li = &dev.libinput;
            let map = clickfinger_map(params);

            if litest_slot_count(dev) >= 3
                || !dev.evdev().has_event_code(EV_KEY, BTN_TOOL_TRIPLETAP)
            {
                litest_not_applicable!();
            }

            litest_enable_clickfinger(dev);
            litest_set_clickfinger_map(dev, map);

            let button = match map {
                LibinputConfigClickfingerButtonMap::Lrm => BTN_MIDDLE_U32,
                LibinputConfigClickfingerButtonMap::Lmr => BTN_RIGHT_U32,
            };

            litest_drain_events(li);

            dev.touch_down(0, 50.0, 50.0);
            dev.touch_down(1, 60.0, 70.0);
            dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
            dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            left_click(dev);
            dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 1);
            dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);
            dev.touch_up(0);
            dev.touch_up(1);

            litest_dispatch(li);

            assert_click(li, button);
        },
    );
}

#[test]
fn touchpad_4fg_clickfinger() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if litest_slot_count(dev) < 4 {
            litest_not_applicable!();
        }

        litest_enable_clickfinger(dev);

        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_down(1, 60.0, 70.0);
        dev.touch_down(2, 70.0, 70.0);
        dev.touch_down(3, 80.0, 70.0);
        left_click(dev);
        dev.touch_up(0);
        dev.touch_up(1);
        dev.touch_up(2);
        dev.touch_up(3);

        litest_dispatch(li);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_4fg_clickfinger_btntool_2slots() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if litest_slot_count(dev) >= 3 || !dev.evdev().has_event_code(EV_KEY, BTN_TOOL_QUADTAP) {
            litest_not_applicable!();
        }

        litest_enable_clickfinger(dev);

        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_down(1, 60.0, 70.0);
        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
        dev.event(EV_KEY, BTN_TOOL_QUADTAP, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        left_click(dev);
        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 1);
        dev.event(EV_KEY, BTN_TOOL_QUADTAP, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        dev.touch_up(0);
        dev.touch_up(1);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_4fg_clickfinger_btntool_3slots() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if litest_slot_count(dev) != 3 || !dev.evdev().has_event_code(EV_KEY, BTN_TOOL_TRIPLETAP) {
            litest_not_applicable!();
        }

        litest_enable_clickfinger(dev);

        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_down(1, 60.0, 70.0);
        dev.touch_down(2, 70.0, 70.0);
        dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 0);
        dev.event(EV_KEY, BTN_TOOL_QUADTAP, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        left_click(dev);
        dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 1);
        dev.event(EV_KEY, BTN_TOOL_QUADTAP, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        dev.touch_up(0);
        dev.touch_up(1);
        dev.touch_up(2);

        litest_dispatch(li);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_2fg_clickfinger_distance() {
    litest_for_each_device_params(
        LITEST_CLICKPAD,
        LITEST_ANY,
        &clickfinger_map_params(),
        |dev, params| {
            let li = &dev.libinput;
            let map = clickfinger_map(params);
            let mut small_touchpad = false;

            if let Some((_w, h)) = libinput_device_get_size(&dev.libinput_device())
                && h < 50.0
            {
                small_touchpad = true;
            }

            litest_enable_clickfinger(dev);
            litest_set_clickfinger_map(dev, map);

            litest_drain_events(li);

            dev.touch_down(0, 90.0, 50.0);
            dev.touch_down(1, 10.0, 50.0);
            left_click(dev);
            dev.touch_up(0);
            dev.touch_up(1);

            assert_click(li, BTN_LEFT_U32);

            litest_assert_empty_queue(li);

            dev.touch_down(0, 50.0, 5.0);
            dev.touch_down(1, 50.0, 95.0);
            left_click(dev);
            dev.touch_up(0);
            dev.touch_up(1);

            // if the touchpad is small enough, we expect all fingers to count for clickfinger
            let expected_button = if small_touchpad {
                match map {
                    LibinputConfigClickfingerButtonMap::Lrm => BTN_RIGHT_U32,
                    LibinputConfigClickfingerButtonMap::Lmr => BTN_MIDDLE_U32,
                }
            } else {
                BTN_LEFT_U32
            };

            assert_click(li, expected_button);
        },
    );
}

#[test]
fn touchpad_3fg_clickfinger_distance() {
    litest_for_each_device_params(
        LITEST_CLICKPAD,
        LITEST_ANY,
        &clickfinger_map_params(),
        |dev, params| {
            let li = &dev.libinput;
            let map = clickfinger_map(params);

            if litest_slot_count(dev) < 3 {
                litest_not_applicable!();
            }

            litest_enable_clickfinger(dev);
            litest_set_clickfinger_map(dev, map);

            let button = match map {
                LibinputConfigClickfingerButtonMap::Lrm => BTN_MIDDLE_U32,
                LibinputConfigClickfingerButtonMap::Lmr => BTN_RIGHT_U32,
            };

            litest_drain_events(li);

            dev.touch_down(0, 90.0, 20.0);
            dev.touch_down(1, 10.0, 15.0);
            dev.touch_down(2, 10.0, 15.0);

            left_click(dev);
            dev.touch_up(0);
            dev.touch_up(1);
            dev.touch_up(2);

            assert_click(li, button);
        },
    );
}

#[test]
fn touchpad_3fg_clickfinger_distance_btntool() {
    litest_for_each_device_params(
        LITEST_CLICKPAD,
        LITEST_ANY,
        &clickfinger_map_params(),
        |dev, params| {
            let li = &dev.libinput;
            let map = clickfinger_map(params);

            if litest_slot_count(dev) > 2 {
                litest_not_applicable!();
            }

            litest_enable_clickfinger(dev);
            litest_set_clickfinger_map(dev, map);

            let button = match map {
                LibinputConfigClickfingerButtonMap::Lrm => BTN_MIDDLE_U32,
                LibinputConfigClickfingerButtonMap::Lmr => BTN_RIGHT_U32,
            };

            litest_drain_events(li);

            dev.touch_down(0, 90.0, 15.0);
            dev.touch_down(1, 10.0, 15.0);
            litest_dispatch(li);
            dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
            dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
            left_click(dev);
            dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 1);
            dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);
            dev.touch_up(0);
            dev.touch_up(1);

            assert_click(li, button);
        },
    );
}

#[test]
fn touchpad_2fg_clickfinger_bottom() {
    litest_with_device(DeviceType::SynapticsTopbuttonpad, |dev| {
        let li = &dev.libinput;

        // this test is run for the T440s touchpad only, makes getting the mm correct easier

        libinput_device_config_click_set_method(
            &dev.libinput_device(),
            LibinputConfigClickMethod::Clickfinger,
        );
        litest_drain_events(li);

        // one above, one below the magic line, vert spread ca 27mm
        dev.touch_down(0, 40.0, 60.0);
        dev.touch_down(1, 60.0, 100.0);
        left_click(dev);
        dev.touch_up(0);
        dev.touch_up(1);

        assert_click(li, BTN_LEFT_U32);

        litest_assert_empty_queue(li);

        // both below the magic line
        dev.touch_down(0, 40.0, 100.0);
        dev.touch_down(1, 60.0, 95.0);
        left_click(dev);
        dev.touch_up(0);
        dev.touch_up(1);

        assert_click(li, BTN_RIGHT_U32);

        // one above, one below the magic line, vert spread 17mm
        dev.touch_down(0, 50.0, 75.0);
        dev.touch_down(1, 55.0, 100.0);
        left_click(dev);
        dev.touch_up(0);
        dev.touch_up(1);

        assert_click(li, BTN_RIGHT_U32);
    });
}

#[test]
fn touchpad_clickfinger_to_area_method() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        litest_enable_buttonareas(dev);

        dev.touch_down(0, 95.0, 95.0);
        left_click(dev);
        dev.touch_up(0);
        litest_dispatch(li);

        assert_click(li, BTN_RIGHT_U32);

        litest_enable_clickfinger(dev);

        litest_drain_events(li);

        // use bottom right corner to catch accidental softbutton right
        dev.touch_down(0, 95.0, 95.0);
        left_click(dev);
        dev.touch_up(0);
        litest_dispatch(li);

        assert_click(li, BTN_LEFT_U32);
    });
}

#[test]
fn touchpad_clickfinger_to_area_method_while_down() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        litest_enable_buttonareas(dev);

        dev.touch_down(0, 95.0, 95.0);
        left_press(dev);
        litest_dispatch(li);
        litest_assert_button_event(li, BTN_RIGHT_U32, LibinputButtonState::Pressed);

        litest_enable_clickfinger(dev);

        left_release(dev);
        dev.touch_up(0);
        litest_dispatch(li);

        litest_assert_button_event(li, BTN_RIGHT_U32, LibinputButtonState::Released);

        litest_drain_events(li);

        // use bottom right corner to catch accidental softbutton right
        dev.touch_down(0, 95.0, 95.0);
        left_click(dev);
        dev.touch_up(0);
        litest_dispatch(li);

        assert_click(li, BTN_LEFT_U32);
    });
}

#[test]
fn touchpad_area_to_clickfinger_method() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_enable_clickfinger(dev);

        litest_drain_events(li);

        // use bottom right corner to catch accidental softbutton right
        dev.touch_down(0, 95.0, 95.0);
        left_click(dev);
        dev.touch_up(0);
        litest_dispatch(li);

        assert_click(li, BTN_LEFT_U32);

        litest_enable_buttonareas(dev);

        dev.touch_down(0, 95.0, 95.0);
        left_click(dev);
        dev.touch_up(0);
        litest_dispatch(li);

        assert_click(li, BTN_RIGHT_U32);
    });
}

#[test]
fn touchpad_area_to_clickfinger_method_while_down() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_enable_clickfinger(dev);

        litest_drain_events(li);

        // use bottom right corner to catch accidental softbutton right
        dev.touch_down(0, 95.0, 95.0);
        left_press(dev);
        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Pressed);

        litest_enable_buttonareas(dev);

        left_release(dev);
        dev.touch_up(0);
        litest_dispatch(li);

        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Released);

        dev.touch_down(0, 95.0, 95.0);
        left_click(dev);
        dev.touch_up(0);
        litest_dispatch(li);

        assert_click(li, BTN_RIGHT_U32);
    });
}

#[test]
fn touchpad_clickfinger_3fg_tool_position() {
    litest_with_device(DeviceType::SynapticsTopbuttonpad, |dev| {
        let li = &dev.libinput;

        litest_enable_clickfinger(dev);
        litest_drain_events(li);

        // one in thumb area, one in normal area + TRIPLETAP. spread is wide but any non-palm 3fg touch+click counts
        // as middle
        dev.touch_down(0, 20.0, 99.0);
        dev.touch_down(1, 90.0, 15.0);
        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
        dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        left_click(dev);
        litest_dispatch(li);

        assert_click(li, BTN_RIGHT_U32);
    });
}

#[test]
fn touchpad_clickfinger_4fg_tool_position() {
    litest_with_device(DeviceType::SynapticsTopbuttonpad, |dev| {
        let li = &dev.libinput;

        litest_enable_clickfinger(dev);
        litest_drain_events(li);

        dev.touch_down(0, 5.0, 99.0);
        dev.touch_down(1, 90.0, 15.0);
        dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
        dev.event(EV_KEY, BTN_TOOL_QUADTAP, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        left_click(dev);
        litest_dispatch(li);

        assert_click(li, BTN_MIDDLE_U32);
    });
}

#[test]
fn touchpad_clickfinger_appletouch_config() {
    litest_with_device(DeviceType::Appletouch, |dev| {
        let device = &dev.libinput_device();

        let methods = libinput_device_config_click_get_methods(device);
        litest_assert!(methods & LibinputConfigClickMethod::ButtonAreas as u32 == 0);
        litest_assert!(methods & LibinputConfigClickMethod::Clickfinger as u32 != 0);

        let method = libinput_device_config_click_get_method(device);
        litest_assert_enum_eq!(method, LibinputConfigClickMethod::Clickfinger);

        let status =
            libinput_device_config_click_set_method(device, LibinputConfigClickMethod::ButtonAreas);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);
        let status =
            libinput_device_config_click_set_method(device, LibinputConfigClickMethod::None);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
    });
}

#[test]
fn touchpad_clickfinger_appletouch_1fg() {
    litest_with_device(DeviceType::Appletouch, |dev| {
        let li = &dev.libinput;

        litest_enable_clickfinger(dev);

        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        left_click(dev);
        dev.touch_up(0);

        litest_dispatch(li);

        assert_click(li, BTN_LEFT_U32);
    });
}

#[test]
fn touchpad_clickfinger_appletouch_2fg() {
    litest_with_device(DeviceType::Appletouch, |dev| {
        let li = &dev.libinput;

        litest_enable_clickfinger(dev);

        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_down(1, 50.0, 50.0);
        left_click(dev);
        dev.touch_up(0);
        dev.touch_up(1);

        litest_dispatch(li);

        assert_click(li, BTN_RIGHT_U32);
    });
}

#[test]
fn touchpad_clickfinger_appletouch_3fg() {
    litest_with_device(DeviceType::Appletouch, |dev| {
        let li = &dev.libinput;

        litest_enable_clickfinger(dev);

        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_down(1, 50.0, 50.0);
        dev.touch_down(2, 50.0, 50.0);
        left_click(dev);
        dev.touch_up(0);
        dev.touch_up(1);
        dev.touch_up(2);

        litest_dispatch(li);

        assert_click(li, BTN_MIDDLE_U32);
    });
}

#[test]
fn touchpad_clickfinger_click_drag() {
    let params = Parameters::new().i32("fingers", &[1, 2, 3]);
    litest_for_each_device_params(LITEST_CLICKPAD, LITEST_ANY, &params, |dev, params| {
        let li = &dev.libinput;
        let nfingers = params.get_i32("fingers");
        let nslots = litest_slot_count(dev);

        litest_enable_clickfinger(dev);
        litest_drain_events(li);

        dev.touch_down(0, 40.0, 50.0);
        let mut button = BTN_LEFT_U32;

        if nfingers > 1 {
            if nslots > 1 {
                dev.touch_down(1, 50.0, 50.0);
            } else {
                dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 1);
            }
            button = BTN_RIGHT_U32;
        }

        if nfingers > 2 {
            if nslots > 2 {
                dev.touch_down(2, 60.0, 50.0);
            } else {
                dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
                dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 1);
            }
            button = BTN_MIDDLE_U32;
        }

        dev.button_click(BTN_LEFT, true);

        litest_dispatch(li);
        litest_assert_button_event(li, button, LibinputButtonState::Pressed);

        for i in 0..20 {
            let y = 50.0 + f64::from(i);
            dev.push_event_frame();
            // the fallthrough switch of upstream
            if nfingers == 3 && nslots >= nfingers {
                dev.touch_move(2, 60.0, y);
            }
            if nfingers >= 2 && nslots >= nfingers {
                dev.touch_move(1, 50.0, y);
            }
            dev.touch_move(0, 40.0, y);
            dev.pop_event_frame();
            litest_dispatch(li);
        }

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        dev.button_click(BTN_LEFT, false);
        litest_assert_button_event(li, button, LibinputButtonState::Released);

        if nfingers > 3 {
            if nslots > 3 {
                dev.touch_up(2);
            } else {
                dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 1);
                dev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 0);
            }
        }

        if nfingers > 2 {
            if nslots > 2 {
                dev.touch_up(1);
            } else {
                dev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
            }
        }

        dev.touch_up(0);

        litest_dispatch(li);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn touchpad_btn_left() {
    litest_for_each_device(LITEST_TOUCHPAD | LITEST_BUTTON, LITEST_CLICKPAD, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        left_click(dev);

        litest_dispatch(li);

        assert_click(li, BTN_LEFT_U32);
    });
}

#[test]
fn clickpad_btn_left() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_enable_buttonareas(dev);

        litest_drain_events(li);

        // A clickpad always needs a finger down to tell where the click happens
        left_click(dev);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn clickpad_click_n_drag() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        left_press(dev);

        litest_dispatch(li);
        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Pressed);

        litest_assert_empty_queue(li);

        // now put a second finger down
        dev.touch_down(1, 70.0, 70.0);
        dev.touch_move_to(1, 70.0, 70.0, 80.0, 50.0, 5);
        dev.touch_up(1);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        left_release(dev);
        dev.touch_up(0);

        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Released);
    });
}

#[test]
fn clickpad_finger_pin() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        let abs = litest_assert_notnull!(dev.evdev().get_abs_info(ABS_MT_POSITION_X).copied());
        if abs.resolution == 0 {
            litest_not_applicable!();
        }

        let Some((w, h)) = libinput_device_get_size(&dev.libinput_device()) else {
            litest_not_applicable!();
        };

        let dist = 100.0 / w.max(h);

        litest_drain_events(li);

        // make sure the movement generates pointer events when not pinned
        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 54.0, 54.0, 10);
        dev.touch_move_to(0, 54.0, 54.0, 46.0, 46.0, 10);
        dev.touch_move_to(0, 46.0, 46.0, 50.0, 50.0, 10);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);

        dev.button_click(BTN_LEFT, true);
        litest_drain_events(li);

        dev.touch_move_to(0, 50.0, 50.0, 50.0 + dist, 50.0 + dist, 10);
        dev.touch_move_to(0, 50.0 + dist, 50.0 + dist, 50.0, 50.0, 10);
        dev.touch_move_to(0, 50.0, 50.0, 50.0 - dist, 50.0 - dist, 10);

        litest_assert_empty_queue(li);

        dev.button_click(BTN_LEFT, false);
        litest_assert_only_typed_events(li, LibinputEventType::PointerButton);

        // still pinned after release
        dev.touch_move_to(0, 50.0, 50.0, 50.0 + dist, 50.0 + dist, 10);
        dev.touch_move_to(0, 50.0 + dist, 50.0 + dist, 50.0, 50.0, 10);
        dev.touch_move_to(0, 50.0, 50.0, 50.0 - dist, 50.0 - dist, 10);

        litest_assert_empty_queue(li);

        // move to unpin
        dev.touch_move_to(0, 50.0, 50.0, 70.0, 70.0, 10);
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    });
}

#[test]
fn clickpad_softbutton_left() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_APPLE_CLICKPAD, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        dev.touch_down(0, 10.0, 90.0);
        left_press(dev);

        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Pressed);

        left_release(dev);
        dev.touch_up(0);

        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Released);

        litest_dispatch(li);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn clickpad_softbutton_middle() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_APPLE_CLICKPAD, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        dev.touch_down(0, 50.0, 90.0);
        left_press(dev);

        litest_assert_button_event(li, BTN_MIDDLE_U32, LibinputButtonState::Pressed);

        left_release(dev);
        dev.touch_up(0);

        litest_assert_button_event(li, BTN_MIDDLE_U32, LibinputButtonState::Released);

        litest_dispatch(li);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn clickpad_softbutton_right() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_APPLE_CLICKPAD, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        dev.touch_down(0, 90.0, 90.0);
        left_press(dev);

        litest_assert_button_event(li, BTN_RIGHT_U32, LibinputButtonState::Pressed);

        left_release(dev);
        dev.touch_up(0);

        litest_assert_button_event(li, BTN_RIGHT_U32, LibinputButtonState::Released);

        litest_dispatch(li);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn clickpad_softbutton_left_tap_n_drag() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_APPLE_CLICKPAD, |dev| {
        let li = &dev.libinput;

        litest_enable_tap(&dev.libinput_device());

        litest_drain_events(li);

        // Tap in left button area, then finger down, button click
        //     -> expect left button press/release and left button press
        // Release button, finger up
        //     -> expect right button release
        dev.touch_down(0, 20.0, 90.0);
        dev.touch_up(0);
        dev.touch_down(0, 20.0, 90.0);
        left_press(dev);

        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Pressed);
        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Released);
        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Pressed);
        litest_assert_empty_queue(li);

        left_release(dev);
        dev.touch_up(0);

        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Released);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn clickpad_softbutton_right_tap_n_drag() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_APPLE_CLICKPAD, |dev| {
        let li = &dev.libinput;

        litest_enable_tap(&dev.libinput_device());

        litest_drain_events(li);

        // Tap in right button area, then finger down, button click
        //     -> expect left button press/release and right button press
        // Release button, finger up
        //     -> expect right button release
        dev.touch_down(0, 90.0, 90.0);
        dev.touch_up(0);
        dev.touch_down(0, 90.0, 90.0);
        left_press(dev);

        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Pressed);
        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Released);
        litest_assert_button_event(li, BTN_RIGHT_U32, LibinputButtonState::Pressed);
        litest_assert_empty_queue(li);

        left_release(dev);
        dev.touch_up(0);

        litest_assert_button_event(li, BTN_RIGHT_U32, LibinputButtonState::Released);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn clickpad_softbutton_left_1st_fg_move() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_APPLE_CLICKPAD, |dev| {
        let li = &dev.libinput;
        let mut x = 0.0;
        let mut y = 0.0;
        let mut nevents = 0;

        litest_drain_events(li);

        // One finger down in the left button area, button press
        //     -> expect a button event
        // Move finger up out of the area, wait for timeout
        // Move finger around diagonally down left
        //     -> expect motion events down left
        // Release finger
        //     -> expect a button event

        // finger down, press in left button
        dev.touch_down(0, 20.0, 90.0);
        left_press(dev);

        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Pressed);
        litest_assert_empty_queue(li);

        // move out of the area, then wait for softbutton timer
        dev.touch_move_to(0, 20.0, 90.0, 50.0, 50.0, 20);
        litest_timeout_softbuttons(li);
        litest_drain_events(li);

        // move down left, expect motion
        dev.touch_move_to(0, 50.0, 50.0, 20.0, 90.0, 20);

        litest_dispatch(li);
        let mut event = libinput_get_event(li);
        litest_assert!(event.is_some());
        while let Some(ev) = event {
            litest_assert_event_type(&ev, LibinputEventType::PointerMotion);
            let p = libinput_event_get_pointer_event(&ev).expect("pointer event");

            // we moved up/right, now down/left so the pointer accel code may lag behind with the dx/dy vectors.
            // Hence, add up the x/y movements and expect that on average we moved left and down
            x += libinput_event_pointer_get_dx(p);
            y += libinput_event_pointer_get_dy(p);
            nevents += 1;

            libinput_event_destroy(ev);
            litest_dispatch(li);
            event = libinput_get_event(li);
        }

        // PORT: litest_assert(x / nevents < 0) as an exact (epsilon 0) double comparison.
        litest_assert_double_lt_epsilon!(x / f64::from(nevents), 0.0, 0.0);
        litest_assert_double_gt_epsilon!(y / f64::from(nevents), 0.0, 0.0);

        left_release(dev);
        dev.touch_up(0);

        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Released);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn clickpad_softbutton_left_2nd_fg_move() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_APPLE_CLICKPAD, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        // One finger down in the left button area, button press
        //     -> expect a button event
        // Put a second finger down in the area, move it right, release
        //     -> expect motion events right
        // Put a second finger down in the area, move it down, release
        //     -> expect motion events down
        // Release second finger, release first finger
        //     -> expect a button event
        dev.touch_down(0, 20.0, 90.0);
        left_press(dev);

        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Pressed);
        litest_assert_empty_queue(li);

        dev.touch_down(1, 20.0, 20.0);
        dev.touch_move_to(1, 20.0, 20.0, 80.0, 20.0, 25);

        litest_dispatch(li);
        let mut event = libinput_get_event(li);
        litest_assert!(event.is_some());
        while let Some(ev) = event {
            litest_assert_event_type(&ev, LibinputEventType::PointerMotion);
            let p = libinput_event_get_pointer_event(&ev).expect("pointer event");

            let x = libinput_event_pointer_get_dx(p);
            let y = libinput_event_pointer_get_dy(p);

            // Ignore events only containing an unaccelerated motion vector.
            if x != 0.0 || y != 0.0 {
                litest_assert_double_gt_epsilon!(x, 0.0, 0.0);
                litest_assert!(y == 0.0);
            }

            libinput_event_destroy(ev);
            litest_dispatch(li);
            event = libinput_get_event(li);
        }
        dev.touch_up(1);

        // second finger down
        dev.touch_down(1, 20.0, 20.0);
        dev.touch_move_to(1, 20.0, 20.0, 20.0, 80.0, 15);

        litest_dispatch(li);
        let mut event = libinput_get_event(li);
        litest_assert!(event.is_some());
        while let Some(ev) = event {
            litest_assert_event_type(&ev, LibinputEventType::PointerMotion);
            let p = libinput_event_get_pointer_event(&ev).expect("pointer event");

            let x = libinput_event_pointer_get_dx(p);
            let y = libinput_event_pointer_get_dy(p);

            litest_assert!(x == 0.0);
            litest_assert_double_gt_epsilon!(y, 0.0, 0.0);

            libinput_event_destroy(ev);
            litest_dispatch(li);
            event = libinput_get_event(li);
        }

        dev.touch_up(1);

        left_release(dev);
        dev.touch_up(0);

        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Released);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn clickpad_softbutton_left_to_right() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_APPLE_CLICKPAD, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        // One finger down in left software button area, move to right button area immediately, click
        //     -> expect right button event

        dev.touch_down(0, 30.0, 90.0);
        dev.touch_move_to(0, 30.0, 90.0, 90.0, 90.0, 25);
        litest_drain_events(li);

        left_press(dev);

        litest_assert_button_event(li, BTN_RIGHT_U32, LibinputButtonState::Pressed);
        litest_assert_empty_queue(li);

        left_release(dev);
        dev.touch_up(0);

        litest_assert_button_event(li, BTN_RIGHT_U32, LibinputButtonState::Released);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn clickpad_softbutton_right_to_left() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_APPLE_CLICKPAD, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        // One finger down in right software button area, move to left button area immediately, click
        //     -> expect left button event

        dev.touch_down(0, 80.0, 90.0);
        dev.touch_move_to(0, 80.0, 90.0, 30.0, 90.0, 25);
        litest_drain_events(li);

        left_press(dev);

        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Pressed);
        litest_assert_empty_queue(li);

        left_release(dev);
        dev.touch_up(0);

        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Released);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn clickpad_softbutton_hover_into_buttons() {
    litest_for_each_device(
        LITEST_CLICKPAD | LITEST_HOVER,
        LITEST_APPLE_CLICKPAD,
        |dev| {
            let li = &dev.libinput;

            litest_drain_events(li);

            dev.hover_start(0, 50.0, 50.0);
            litest_dispatch(li);
            dev.hover_move_to(0, 50.0, 50.0, 90.0, 90.0, 20);
            litest_dispatch(li);

            dev.touch_move_to(0, 90.0, 90.0, 91.0, 91.0, 1);

            dev.button_click(BTN_LEFT, true);
            litest_dispatch(li);

            litest_assert_button_event(li, BTN_RIGHT_U32, LibinputButtonState::Pressed);
            litest_assert_empty_queue(li);

            dev.button_click(BTN_LEFT, false);
            dev.touch_up(0);

            litest_assert_button_event(li, BTN_RIGHT_U32, LibinputButtonState::Released);
        },
    );
}

#[test]
fn clickpad_topsoftbuttons_left() {
    litest_for_each_device(LITEST_TOPBUTTONPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        dev.touch_down(0, 10.0, 5.0);
        left_press(dev);

        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Pressed);
        litest_assert_empty_queue(li);

        left_release(dev);
        dev.touch_up(0);

        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Released);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn clickpad_topsoftbuttons_right() {
    litest_for_each_device(LITEST_TOPBUTTONPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        dev.touch_down(0, 90.0, 5.0);
        left_press(dev);

        litest_assert_button_event(li, BTN_RIGHT_U32, LibinputButtonState::Pressed);
        litest_assert_empty_queue(li);

        left_release(dev);
        dev.touch_up(0);

        litest_assert_button_event(li, BTN_RIGHT_U32, LibinputButtonState::Released);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn clickpad_topsoftbuttons_middle() {
    litest_for_each_device(LITEST_TOPBUTTONPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        dev.touch_down(0, 50.0, 5.0);
        left_press(dev);

        litest_assert_button_event(li, BTN_MIDDLE_U32, LibinputButtonState::Pressed);
        litest_assert_empty_queue(li);

        left_release(dev);
        dev.touch_up(0);

        litest_assert_button_event(li, BTN_MIDDLE_U32, LibinputButtonState::Released);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn clickpad_topsoftbuttons_move_out_leftclick_before_timeout() {
    litest_for_each_device(LITEST_TOPBUTTONPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        // Finger down in top right button area, wait past enter timeout
        // Move into main area, wait past leave timeout
        // Click
        //   -> expect left click

        litest_drain_events(li);

        dev.touch_down(0, 80.0, 5.0);
        litest_timeout_softbuttons(li);
        litest_assert_empty_queue(li);

        dev.touch_move_to(0, 80.0, 5.0, 80.0, 90.0, 20);
        litest_dispatch(li);

        left_click(dev);

        dev.touch_up(0);

        assert_click(li, BTN_RIGHT_U32);
    });
}

#[test]
fn clickpad_topsoftbuttons_move_out_leftclick() {
    litest_for_each_device(LITEST_TOPBUTTONPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        // Finger down in top right button area, wait past enter timeout
        // Move into main area, wait past leave timeout
        // Click
        //   -> expect left click

        litest_drain_events(li);

        dev.touch_down(0, 80.0, 5.0);
        litest_timeout_softbuttons(li);
        litest_assert_empty_queue(li);

        dev.touch_move_to(0, 80.0, 5.0, 80.0, 90.0, 20);
        litest_timeout_softbuttons(li);

        left_click(dev);

        dev.touch_up(0);

        assert_click(li, BTN_LEFT_U32);
    });
}

#[test]
fn clickpad_topsoftbuttons_clickfinger() {
    litest_for_each_device(LITEST_TOPBUTTONPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_enable_clickfinger(dev);

        litest_drain_events(li);

        dev.touch_down(0, 90.0, 5.0);
        left_click(dev);
        dev.touch_up(0);

        assert_click(li, BTN_LEFT_U32);

        litest_assert_empty_queue(li);

        dev.touch_down(0, 90.0, 5.0);
        dev.touch_down(1, 80.0, 5.0);
        left_click(dev);
        dev.touch_up(0);
        dev.touch_up(1);

        assert_click(li, BTN_RIGHT_U32);
    });
}

#[test]
fn clickpad_topsoftbuttons_clickfinger_dev_disabled() {
    litest_for_each_device(LITEST_TOPBUTTONPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let trackpoint = litest_add_device(&dev.context(), DeviceType::Trackpoint);

        libinput_device_config_send_events_set_mode(
            &dev.libinput_device(),
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED,
        );
        litest_enable_clickfinger(dev);
        litest_drain_events(li);

        dev.touch_down(0, 90.0, 5.0);
        left_click(dev);
        dev.touch_up(0);

        assert_click(li, BTN_RIGHT_U32);

        litest_assert_empty_queue(li);

        dev.touch_down(0, 90.0, 5.0);
        dev.touch_down(1, 10.0, 5.0);
        left_click(dev);
        dev.touch_up(0);
        dev.touch_up(1);

        assert_click(li, BTN_MIDDLE_U32);

        litest_device_destroy(trackpoint);
    });
}

#[test]
fn clickpad_middleemulation_config_delayed() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();
        let li = &dev.libinput;

        let enabled = libinput_device_config_middle_emulation_get_enabled(device);
        litest_assert!(enabled == LibinputConfigMiddleEmulationState::Disabled);

        dev.touch_down(0, 30.0, 95.0);
        left_press(dev);
        litest_dispatch(li);

        // actual config is delayed, but status is immediate
        let status = libinput_device_config_middle_emulation_set_enabled(
            device,
            LibinputConfigMiddleEmulationState::Enabled,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        let enabled = libinput_device_config_middle_emulation_get_enabled(device);
        litest_assert!(enabled == LibinputConfigMiddleEmulationState::Enabled);

        let status = libinput_device_config_middle_emulation_set_enabled(
            device,
            LibinputConfigMiddleEmulationState::Disabled,
        );
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        let enabled = libinput_device_config_middle_emulation_get_enabled(device);
        litest_assert!(enabled == LibinputConfigMiddleEmulationState::Disabled);
    });
}

#[test]
fn clickpad_middleemulation_click() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_enable_buttonareas(dev);
        litest_enable_middleemu(dev);
        litest_drain_events(li);

        dev.touch_down(0, 30.0, 95.0);
        dev.touch_down(1, 80.0, 95.0);
        left_press(dev);

        litest_assert_button_event(li, BTN_MIDDLE_U32, LibinputButtonState::Pressed);

        left_release(dev);
        dev.touch_up(0);
        dev.touch_up(1);

        litest_assert_button_event(li, BTN_MIDDLE_U32, LibinputButtonState::Released);

        litest_dispatch(li);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn clickpad_middleemulation_click_middle_left() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_enable_buttonareas(dev);
        litest_enable_middleemu(dev);
        litest_drain_events(li);

        dev.touch_down(0, 49.0, 95.0);
        left_press(dev);

        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Pressed);

        left_release(dev);
        dev.touch_up(0);

        litest_assert_button_event(li, BTN_LEFT_U32, LibinputButtonState::Released);

        litest_dispatch(li);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn clickpad_middleemulation_click_middle_right() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_enable_buttonareas(dev);
        litest_enable_middleemu(dev);
        litest_drain_events(li);

        dev.touch_down(0, 51.0, 95.0);
        left_press(dev);

        litest_assert_button_event(li, BTN_RIGHT_U32, LibinputButtonState::Pressed);

        left_release(dev);
        dev.touch_up(0);

        litest_assert_button_event(li, BTN_RIGHT_U32, LibinputButtonState::Released);

        litest_dispatch(li);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn clickpad_middleemulation_click_enable_while_down() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_enable_buttonareas(dev);
        litest_drain_events(li);

        dev.touch_down(0, 49.0, 95.0);
        left_press(dev);

        litest_assert_button_event(li, BTN_MIDDLE_U32, LibinputButtonState::Pressed);

        litest_enable_middleemu(dev);

        left_release(dev);
        dev.touch_up(0);

        litest_assert_button_event(li, BTN_MIDDLE_U32, LibinputButtonState::Released);

        litest_dispatch(li);

        litest_assert_empty_queue(li);

        dev.touch_down(0, 49.0, 95.0);
        left_click(dev);
        dev.touch_up(0);

        assert_click(li, BTN_LEFT_U32);

        litest_dispatch(li);
    });
}

#[test]
fn clickpad_middleemulation_click_disable_while_down() {
    litest_for_each_device(LITEST_CLICKPAD, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_enable_buttonareas(dev);
        litest_enable_middleemu(dev);

        litest_drain_events(li);

        dev.touch_down(0, 30.0, 95.0);
        dev.touch_down(1, 70.0, 95.0);
        left_press(dev);

        litest_assert_button_event(li, BTN_MIDDLE_U32, LibinputButtonState::Pressed);

        litest_disable_middleemu(dev);

        left_release(dev);
        dev.touch_up(0);
        dev.touch_up(1);

        litest_assert_button_event(li, BTN_MIDDLE_U32, LibinputButtonState::Released);
        litest_dispatch(li);

        litest_assert_empty_queue(li);

        dev.touch_down(0, 49.0, 95.0);
        left_click(dev);
        dev.touch_up(0);

        assert_click(li, BTN_MIDDLE_U32);

        litest_dispatch(li);
    });
}

#[test]
fn touchpad_non_clickpad_detection() {
    let absinfo = [
        AbsDef {
            code: ABS_X,
            minimum: 1472,
            maximum: 5472,
            fuzz: 0,
            flat: 0,
            resolution: 75,
        },
        AbsDef {
            code: ABS_Y,
            minimum: 1408,
            maximum: 4448,
            fuzz: 0,
            flat: 0,
            resolution: 129,
        },
        AbsDef {
            code: ABS_PRESSURE,
            minimum: 0,
            maximum: 255,
            fuzz: 0,
            flat: 0,
            resolution: 0,
        },
        AbsDef {
            code: ABS_TOOL_WIDTH,
            minimum: 0,
            maximum: 15,
            fuzz: 0,
            flat: 0,
            resolution: 0,
        },
        AbsDef {
            code: ABS_MT_SLOT,
            minimum: 0,
            maximum: 1,
            fuzz: 0,
            flat: 0,
            resolution: 0,
        },
        AbsDef {
            code: ABS_MT_POSITION_X,
            minimum: 1472,
            maximum: 5472,
            fuzz: 0,
            flat: 0,
            resolution: 75,
        },
        AbsDef {
            code: ABS_MT_POSITION_Y,
            minimum: 1408,
            maximum: 4448,
            fuzz: 0,
            flat: 0,
            resolution: 129,
        },
        AbsDef {
            code: ABS_MT_TRACKING_ID,
            minimum: 0,
            maximum: 65535,
            fuzz: 0,
            flat: 0,
            resolution: 0,
        },
        AbsDef {
            code: ABS_MT_PRESSURE,
            minimum: 0,
            maximum: 255,
            fuzz: 0,
            flat: 0,
            resolution: 0,
        },
    ];

    // Create a touchpad with only a left button but missing INPUT_PROP_BUTTONPAD. We should treat this as clickpad.
    let li = litest_create_context();
    let uinput = litest_create_uinput_abs_device(
        &li.env,
        "litest NonClickpad",
        None,
        &absinfo,
        &[
            (EV_KEY, BTN_LEFT),
            (EV_KEY, BTN_TOOL_FINGER),
            (EV_KEY, BTN_TOUCH),
        ],
    );

    let device = litest_path_add_devnode(&li, uinput.devnode());
    litest_assert!(device.valid());

    let methods = libinput_device_config_click_get_methods(&device);
    litest_assert!(methods & LibinputConfigClickMethod::ButtonAreas as u32 != 0);
    litest_assert!(methods & LibinputConfigClickMethod::Clickfinger as u32 != 0);

    libinput_path_remove_device(&device);
    drop(uinput);
    litest_destroy_context(li);
}
