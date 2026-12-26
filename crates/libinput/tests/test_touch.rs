// Ported from libinput 1.31.3 (MIT):
//   test/test-touch.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `litest_add(func, required, excluded)` is `litest_for_each_device(required, excluded, ...)`,
// PORT: `litest_add_for_device(func, which)` is `litest_with_device(which, ...)` and `litest_add_no_device(func)` is a
// PORT: plain test body; a test the C file registers twice (touch_downup_no_motion and the touch_calibration_*
// PORT: tests) runs both device matrices in one Rust test.
// PORT: `LITEST_NOT_APPLICABLE` is an early return from the closure of one device.
// PORT: the `{ -1, 0 }` terminator of a C `struct axis_replacement` array does not exist: a slice has a length.
// PORT: mtdev (protocol A devices) is not ported (libinput-plugin-mtdev.c): touch_protocol_a_init,
// PORT: touch_protocol_a_touch, touch_protocol_a_2fg_touch and touch_count_mtdev are registered by upstream only
// PORT: with HAVE_MTDEV, need a protocol A device, and are `#[ignore]`d. touch_count_invalid is registered under
// PORT: HAVE_MTDEV too but needs no mtdev; it is ported.

mod support;

use hypertk_evdev::*;
use hypertk_libinput::libinput::*;
use hypertk_libinput::libinput_private::Libinput;
use hypertk_libinput::udev_seat::libinput_udev_assign_seat;
use hypertk_libinput::util_strings::safe_atoi;
use support::*;

fn axis(evcode: u16, value: i32) -> AxisReplacement {
    AxisReplacement {
        evcode,
        value: f64::from(value),
    }
}

fn touch_view<'a>(event: &'a LibinputEvent, type_: LibinputEventType) -> LibinputEventTouch<'a> {
    litest_is_touch_event(event, Some(type_))
}

#[test]
fn touch_frame_events() {
    litest_for_each_device(LITEST_TOUCH, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut have_frame_event = 0;

        litest_drain_events(&dev.libinput);

        dev.touch_down(0, 10.0, 10.0);
        litest_dispatch(li);

        while let Some(event) = libinput_get_event(li) {
            if libinput_event_get_type(&event) == LibinputEventType::TouchFrame {
                have_frame_event += 1;
            }
        }
        litest_assert_int_eq!(have_frame_event, 1);

        dev.touch_down(1, 10.0, 10.0);
        litest_dispatch(li);

        while let Some(event) = libinput_get_event(li) {
            if libinput_event_get_type(&event) == LibinputEventType::TouchFrame {
                have_frame_event += 1;
            }
        }
        litest_assert_int_eq!(have_frame_event, 2);
    });
}

#[test]
fn touch_downup_no_motion() {
    let body = |dev: &LitestDevice| {
        let li = &dev.libinput;

        litest_drain_events(li);

        dev.touch_down(0, 10.0, 10.0);
        litest_dispatch(li);

        litest_assert_touch_down_frame(li);

        dev.touch_up(0);
        litest_dispatch(li);

        litest_assert_touch_up_frame(li);
    };
    litest_for_each_device(LITEST_TOUCH, LITEST_ANY, body);
    litest_for_each_device(LITEST_SINGLE_TOUCH, LITEST_TOUCHPAD, body);
}

#[test]
fn touch_abs_transform() {
    let mut tested = false;

    let abs = [
        AbsDef {
            code: ABS_X,
            minimum: 0,
            maximum: 32767,
            fuzz: 75,
            flat: 0,
            resolution: 10,
        },
        AbsDef {
            code: ABS_Y,
            minimum: 0,
            maximum: 32767,
            fuzz: 129,
            flat: 0,
            resolution: 9,
        },
        AbsDef {
            code: ABS_MT_POSITION_X,
            minimum: 0,
            maximum: 32767,
            fuzz: 0,
            flat: 0,
            resolution: 10,
        },
        AbsDef {
            code: ABS_MT_POSITION_Y,
            minimum: 0,
            maximum: 32767,
            fuzz: 0,
            flat: 0,
            resolution: 9,
        },
    ];

    let dev = litest_create_device_with_overrides(
        DeviceType::WacomIsdv4E6Finger,
        Some("litest Highres touch device"),
        None,
        &abs,
        &[],
    );

    let libinput = &dev.libinput;

    dev.touch_down(0, 100.0, 100.0);

    litest_dispatch(libinput);

    while let Some(ev) = libinput_get_event(libinput) {
        if libinput_event_get_type(&ev) != LibinputEventType::TouchDown {
            continue;
        }

        let tev = libinput_event_get_touch_event(&ev).expect("a touch event");
        let fx = libinput_event_touch_get_x_transformed(tev, 1920);
        litest_assert_double_eq_epsilon!(fx, 1920.0, 0.1);
        litest_assert_double_lt!(fx, 1920.0);
        let fy = libinput_event_touch_get_y_transformed(tev, 720);
        litest_assert_double_eq_epsilon!(fy, 720.0, 0.1);
        litest_assert_double_lt!(fy, 720.0);

        tested = true;
    }

    litest_assert!(tested);

    litest_device_destroy(dev);
}

fn touch_assert_seat_slot(li: &Libinput, type_: LibinputEventType, slot: i32, seat_slot: i32) {
    litest_dispatch(li);
    let ev = libinput_get_event(li).expect("an event");
    let tev = touch_view(&ev, type_);
    // upstream compares the slot with itself, after reading it back into the argument
    let slot_read = libinput_event_touch_get_slot(tev);
    litest_assert_int_eq!(slot_read, slot_read);
    let _ = slot;
    let slot_read = libinput_event_touch_get_seat_slot(tev);
    litest_assert_int_eq!(slot_read, seat_slot);
    drop(ev);

    let ev = libinput_get_event(li).expect("an event");
    litest_assert_event_type(&ev, LibinputEventType::TouchFrame);
}

#[test]
fn touch_seat_slot() {
    litest_for_each_device(LITEST_TOUCH, LITEST_TOUCHPAD, |dev1| {
        let li = &dev1.libinput;

        let dev2 = litest_add_device(&dev1.context(), DeviceType::WacomIsdv4E6Finger);

        litest_drain_events(li);

        dev1.touch_down(0, 50.0, 50.0);
        touch_assert_seat_slot(li, LibinputEventType::TouchDown, 0, 0);

        dev2.touch_down(0, 50.0, 50.0);
        touch_assert_seat_slot(li, LibinputEventType::TouchDown, 0, 1);

        dev2.touch_down(1, 60.0, 50.0);
        touch_assert_seat_slot(li, LibinputEventType::TouchDown, 1, 2);

        dev1.touch_down(1, 60.0, 50.0);
        touch_assert_seat_slot(li, LibinputEventType::TouchDown, 1, 3);

        dev1.touch_move_to(0, 50.0, 50.0, 60.0, 70.0, 10);
        touch_assert_seat_slot(li, LibinputEventType::TouchMotion, 0, 0);
        litest_drain_events(li);

        dev2.touch_move_to(1, 50.0, 50.0, 60.0, 70.0, 10);
        touch_assert_seat_slot(li, LibinputEventType::TouchMotion, 1, 2);
        litest_drain_events(li);

        dev1.touch_up(0);
        touch_assert_seat_slot(li, LibinputEventType::TouchUp, 0, 0);

        dev2.touch_up(0);
        touch_assert_seat_slot(li, LibinputEventType::TouchUp, 0, 1);

        dev2.touch_up(1);
        touch_assert_seat_slot(li, LibinputEventType::TouchUp, 1, 2);

        dev1.touch_up(1);
        touch_assert_seat_slot(li, LibinputEventType::TouchUp, 1, 3);

        litest_device_destroy(dev2);
    });
}

#[test]
fn touch_many_slots() {
    let num_tps = 100;
    let mut slot_count = 0;

    let abs = [AbsDef {
        code: ABS_MT_SLOT,
        minimum: 0,
        maximum: num_tps - 1,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    }];

    let dev = litest_create_device_with_overrides(
        DeviceType::WacomIsdv4E6Finger,
        Some("litest Multi-touch device"),
        None,
        &abs,
        &[],
    );
    let libinput = &dev.libinput;

    for slot in 0..num_tps {
        dev.touch_down(slot as u32, 0.0, 0.0);
    }
    for slot in 0..num_tps {
        dev.touch_up(slot as u32);
    }

    litest_dispatch(libinput);
    let mut ev;
    loop {
        ev = libinput_get_event(libinput);
        let Some(e) = &ev else { break };
        let type_ = libinput_event_get_type(e);

        if type_ == LibinputEventType::TouchDown {
            slot_count += 1;
        } else if type_ == LibinputEventType::TouchUp {
            break;
        }

        drop(ev);
        litest_dispatch(libinput);
    }

    litest_assert!(ev.is_some());
    litest_assert_int_gt!(slot_count, 0);

    litest_dispatch(libinput);
    loop {
        let type_ = libinput_event_get_type(ev.as_ref().expect("an event"));
        litest_assert_enum_ne!(type_, LibinputEventType::TouchDown);
        if type_ == LibinputEventType::TouchUp {
            slot_count -= 1;
        }

        drop(ev);
        litest_dispatch(libinput);
        ev = libinput_get_event(libinput);
        if ev.is_none() {
            break;
        }
    }

    litest_assert_int_eq!(slot_count, 0);

    litest_device_destroy(dev);
}

#[test]
fn touch_double_touch_down_up() {
    litest_for_each_device(LITEST_TOUCH, LITEST_PROTOCOL_A, |dev| {
        let libinput = &dev.libinput;
        let mut got_down = false;
        let mut got_up = false;

        litest_disable_log_handler(libinput);
        // note: this test is a false negative, libevdev will filter tracking IDs re-used in the same slot.
        dev.touch_down(0, 0.0, 0.0);
        dev.touch_down(0, 0.0, 0.0);
        dev.touch_up(0);
        dev.touch_up(0);
        litest_dispatch(libinput);
        litest_restore_log_handler(libinput);

        while let Some(ev) = libinput_get_event(libinput) {
            match libinput_event_get_type(&ev) {
                LibinputEventType::TouchDown => {
                    litest_assert!(!got_down);
                    got_down = true;
                }
                LibinputEventType::TouchUp => {
                    litest_assert!(got_down);
                    litest_assert!(!got_up);
                    got_up = true;
                }
                _ => {}
            }

            drop(ev);
            litest_dispatch(libinput);
        }

        litest_assert!(got_down);
        litest_assert!(got_up);
    });
}

#[test]
fn touch_calibration_scale() {
    let body = |dev: &LitestDevice| {
        let li = &dev.libinput;
        let mut matrix: [f32; 6] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];

        let (width, height) = (640, 480);

        let mut calibration: f32 = 0.1;
        while calibration < 1.0 {
            libinput_device_config_calibration_set_matrix(&dev.libinput_device(), &matrix);
            litest_drain_events(li);

            dev.touch_down(0, 100.0, 100.0);
            dev.touch_up(0);
            litest_dispatch(li);

            let ev = libinput_get_event(li).expect("an event");
            let tev = touch_view(&ev, LibinputEventType::TouchDown);

            let x = libinput_event_touch_get_x_transformed(tev, width);
            let y = libinput_event_touch_get_y_transformed(tev, height);

            litest_assert_int_eq!(x.round(), f64::from(width as f32 * matrix[0]).round());
            litest_assert_int_eq!(y.round(), f64::from(height as f32 * matrix[4]).round());

            drop(ev);
            litest_drain_events(li);

            matrix[0] = calibration;
            matrix[4] = 1.0 - calibration;
            calibration += 0.1;
        }
    };
    litest_for_each_device(LITEST_TOUCH, LITEST_TOUCHPAD, body);
    litest_for_each_device(LITEST_SINGLE_TOUCH, LITEST_TOUCHPAD, body);
}

#[test]
fn touch_calibration_rotation() {
    let body = |dev: &LitestDevice| {
        let li = &dev.libinput;
        let mut matrix = [0f32; 6];
        let (width, height) = (1024, 480);

        for i in 0..4 {
            let angle = (f64::from(i) * std::f64::consts::PI / 2.0) as f32;

            // [ cos -sin  tx ]
            // [ sin  cos  ty ]
            // [  0    0   1  ]
            matrix[0] = f64::from(angle).cos() as f32;
            matrix[1] = -(f64::from(angle).sin() as f32);
            matrix[3] = f64::from(angle).sin() as f32;
            matrix[4] = f64::from(angle).cos() as f32;

            match i {
                0 => {
                    // 0 deg
                    matrix[2] = 0.0;
                    matrix[5] = 0.0;
                }
                1 => {
                    // 90 deg cw
                    matrix[2] = 1.0;
                    matrix[5] = 0.0;
                }
                2 => {
                    // 180 deg cw
                    matrix[2] = 1.0;
                    matrix[5] = 1.0;
                }
                3 => {
                    // 270 deg cw
                    matrix[2] = 0.0;
                    matrix[5] = 1.0;
                }
                _ => unreachable!(),
            }

            libinput_device_config_calibration_set_matrix(&dev.libinput_device(), &matrix);
            litest_drain_events(li);

            dev.touch_down(0, 80.0, 20.0);
            dev.touch_up(0);
            litest_dispatch(li);
            let ev = libinput_get_event(li).expect("an event");
            let tev = touch_view(&ev, LibinputEventType::TouchDown);

            let x = libinput_event_touch_get_x_transformed(tev, width);
            let y = libinput_event_touch_get_y_transformed(tev, height);
            let (w, h) = (f64::from(width), f64::from(height));

            // rounding errors...
            match i {
                0 => {
                    // 0 deg
                    litest_assert_double_eq_epsilon!(x, w * 0.8, 1.0);
                    litest_assert_double_eq_epsilon!(y, h * 0.2, 1.0);
                }
                1 => {
                    // 90 deg cw
                    litest_assert_double_eq_epsilon!(x, w * 0.8, 1.0);
                    litest_assert_double_eq_epsilon!(y, h * 0.8, 1.0);
                }
                2 => {
                    // 180 deg cw
                    litest_assert_double_eq_epsilon!(x, w * 0.2, 1.0);
                    litest_assert_double_eq_epsilon!(y, h * 0.8, 1.0);
                }
                3 => {
                    // 270 deg cw
                    litest_assert_double_eq_epsilon!(x, w * 0.2, 1.0);
                    litest_assert_double_eq_epsilon!(y, h * 0.2, 1.0);
                }
                _ => unreachable!(),
            }

            drop(ev);
            litest_drain_events(li);
        }
    };
    litest_for_each_device(LITEST_TOUCH, LITEST_TOUCHPAD, body);
    litest_for_each_device(LITEST_SINGLE_TOUCH, LITEST_TOUCHPAD, body);
}

#[test]
fn touch_calibration_translation() {
    let body = |dev: &LitestDevice| {
        let li = &dev.libinput;
        let mut matrix: [f32; 6] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let (width, height) = (640, 480);

        // translating from 0 up to 1 device width/height
        let mut translate: f32 = 0.1;
        while translate <= 1.0 {
            libinput_device_config_calibration_set_matrix(&dev.libinput_device(), &matrix);
            litest_drain_events(li);

            dev.touch_down(0, 100.0, 100.0);
            dev.touch_up(0);

            litest_dispatch(li);
            let ev = libinput_get_event(li).expect("an event");
            let tev = touch_view(&ev, LibinputEventType::TouchDown);

            let x = libinput_event_touch_get_x_transformed(tev, width);
            let y = libinput_event_touch_get_y_transformed(tev, height);

            let (w, h) = (f64::from(width), f64::from(height));

            // sigh. rounding errors
            litest_assert_int_ge!(
                x.round(),
                w + f64::from(width as f32 * matrix[2]).round() - 1.0
            );
            litest_assert_int_ge!(
                y.round(),
                h + f64::from(height as f32 * matrix[5]).round() - 1.0
            );
            litest_assert_int_le!(
                x.round(),
                w + f64::from(width as f32 * matrix[2]).round() + 1.0
            );
            litest_assert_int_le!(
                y.round(),
                h + f64::from(height as f32 * matrix[5]).round() + 1.0
            );

            drop(ev);
            litest_drain_events(li);

            matrix[2] = translate;
            matrix[5] = 1.0 - translate;
            translate += 0.1;
        }
    };
    litest_for_each_device(LITEST_TOUCH, LITEST_TOUCHPAD, body);
    litest_for_each_device(LITEST_SINGLE_TOUCH, LITEST_TOUCHPAD, body);
}

#[test]
fn touch_calibrated_screen_path() {
    litest_with_device(DeviceType::CalibratedTouchscreen, |dev| {
        let mut matrix = [0f32; 6];

        let rc = libinput_device_config_calibration_has_matrix(&dev.libinput_device());
        litest_assert_int_eq!(rc, 1);

        let rc = libinput_device_config_calibration_get_matrix(&dev.libinput_device(), &mut matrix);
        litest_assert_int_eq!(rc, 1);

        litest_assert_double_eq!(matrix[0], 1.2);
        litest_assert_double_eq!(matrix[1], 3.4);
        litest_assert_double_eq!(matrix[2], 5.6);
        litest_assert_double_eq!(matrix[3], 7.8);
        litest_assert_double_eq!(matrix[4], 9.10);
        litest_assert_double_eq!(matrix[5], 11.12);
    });
}

#[test]
fn touch_calibration_config() {
    litest_for_each_device(LITEST_TOUCH, LITEST_ANY, |dev| {
        let identity: [f32; 6] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let nonidentity: [f32; 6] = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
        let mut matrix = [0f32; 6];

        let rc = libinput_device_config_calibration_has_matrix(&dev.libinput_device());
        litest_assert_int_eq!(rc, 1);

        // Twice so we have every to-fro combination
        for _i in 0..2 {
            let status =
                libinput_device_config_calibration_set_matrix(&dev.libinput_device(), &identity);
            litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
            libinput_device_config_calibration_get_matrix(&dev.libinput_device(), &mut matrix);
            litest_assert_int_eq!(matrix == identity, true);

            let status =
                libinput_device_config_calibration_set_matrix(&dev.libinput_device(), &nonidentity);
            litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
            libinput_device_config_calibration_get_matrix(&dev.libinput_device(), &mut matrix);
            litest_assert_int_eq!(matrix == nonidentity, true);
        }
    });
}

#[test]
fn touch_calibrated_screen_udev() {
    litest_with_device(DeviceType::CalibratedTouchscreen, |dev| {
        let mut matrix = [0f32; 6];
        let mut device = None;

        // PORT: the context runs on the fixture tree of the device instead of the machine's udev database
        let li = litest_create_udev_context(&dev.env, None, None);
        litest_assert_int_eq!(libinput_udev_assign_seat(&li, "seat0"), 0);

        litest_dispatch(&li);

        while let Some(ev) = libinput_get_event(&li) {
            if libinput_event_get_type(&ev) != LibinputEventType::DeviceAdded {
                continue;
            }

            let d = libinput_event_get_device(&ev);

            if libinput_device_get_id_vendor(&d) == 0x22
                && libinput_device_get_id_product(&d) == 0x33
            {
                device = Some(d);
                litest_drain_events(&li);
            }
        }

        litest_drain_events(&li);

        let device = litest_assert_notnull!(device);
        let rc = libinput_device_config_calibration_has_matrix(&device);
        litest_assert_int_eq!(rc, 1);

        let rc = libinput_device_config_calibration_get_matrix(&device, &mut matrix);
        litest_assert_int_eq!(rc, 1);

        litest_assert_double_eq!(matrix[0], 1.2);
        litest_assert_double_eq!(matrix[1], 3.4);
        litest_assert_double_eq!(matrix[2], 5.6);
        litest_assert_double_eq!(matrix[3], 7.8);
        litest_assert_double_eq!(matrix[4], 9.10);
        litest_assert_double_eq!(matrix[5], 11.12);
    });
}

#[test]
fn touch_no_left_handed() {
    litest_for_each_device(LITEST_TOUCH, LITEST_ANY, |dev| {
        let d = &dev.libinput_device();

        let rc = libinput_device_config_left_handed_is_available(d);
        litest_assert_int_eq!(rc, 0);

        let rc = libinput_device_config_left_handed_get(d);
        litest_assert_int_eq!(rc, 0);

        let rc = libinput_device_config_left_handed_get_default(d);
        litest_assert_int_eq!(rc, 0);

        let status = libinput_device_config_left_handed_set(d, 0);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);
    });
}

#[test]
fn fake_mt_exists() {
    litest_for_each_device(LITEST_FAKE_MT, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_dispatch(li);

        let event = libinput_get_event(li).expect("an event");
        let device = libinput_event_get_device(&event);

        litest_assert!(
            libinput_device_has_capability(&device, LibinputDeviceCapability::Touch) == 0
        );

        // This test may need fixing if we add other fake-mt devices that have different capabilities
        litest_assert!(
            libinput_device_has_capability(&device, LibinputDeviceCapability::Pointer) != 0
        );
    });
}

#[test]
fn fake_mt_no_touch_events() {
    litest_for_each_device(LITEST_FAKE_MT, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 70.0, 70.0, 5);
        dev.touch_up(0);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_down(1, 70.0, 70.0);
        dev.touch_move_to(0, 50.0, 50.0, 90.0, 40.0, 10);
        dev.touch_move_to(0, 70.0, 70.0, 40.0, 50.0, 10);
        dev.touch_up(0);
        dev.touch_up(1);

        litest_assert_only_typed_events(li, LibinputEventType::PointerMotionAbsolute);
    });
}

#[test]
#[ignore = "excluded: needs mtdev (protocol A devices), which is not ported; upstream registers it only with HAVE_MTDEV"]
fn touch_protocol_a_init() {}

#[test]
#[ignore = "excluded: needs mtdev (protocol A devices), which is not ported; upstream registers it only with HAVE_MTDEV"]
fn touch_protocol_a_touch() {}

#[test]
#[ignore = "excluded: needs mtdev (protocol A devices), which is not ported; upstream registers it only with HAVE_MTDEV"]
fn touch_protocol_a_2fg_touch() {}

#[test]
fn touch_initial_state() {
    let params = Parameters::new().named_i32(
        "axis",
        &[litest_named_i32!(ABS_X), litest_named_i32!(ABS_Y)],
    );
    litest_for_each_device_params(LITEST_TOUCH, LITEST_PROTOCOL_A, &params, |dev, params| {
        let axis = params.get_i32("axis");

        let device1 = &dev.libinput_device();
        libinput_device_config_tap_set_enabled(device1, LibinputConfigTapState::Disabled);

        let libinput1 = &dev.libinput;
        dev.touch_down(0, 40.0, 60.0);
        dev.touch_up(0);

        // device is now on some x/y value
        litest_drain_events(libinput1);

        let libinput2 = litest_create_context_sharing(&dev.context());
        let device2 = litest_path_add_device(&libinput2, dev);
        libinput_device_config_tap_set_enabled(&device2, LibinputConfigTapState::Disabled);
        litest_drain_events(&libinput2);

        if axis == i32::from(ABS_X) {
            dev.touch_down(0, 40.0, 70.0);
        } else {
            dev.touch_down(0, 70.0, 60.0);
        }
        dev.touch_up(0);

        litest_dispatch(libinput1);
        litest_dispatch(&libinput2);

        let mut ev1 = None;
        let mut ev2 = None;
        while libinput_next_event_type(libinput1) != LibinputEventType::None {
            let e1 = libinput_get_event(libinput1).expect("an event");
            let e2 = libinput_get_event(&libinput2).expect("an event");

            let t1 = litest_is_touch_event(&e1, None);
            let t2 = litest_is_touch_event(&e2, None);

            litest_assert_int_eq!(
                libinput_event_get_type(&e1) as u32,
                libinput_event_get_type(&e2) as u32
            );

            if libinput_event_get_type(&e1) == LibinputEventType::TouchUp
                || libinput_event_get_type(&e1) == LibinputEventType::TouchFrame
            {
                ev1 = Some(e1);
                ev2 = Some(e2);
                break;
            }

            litest_assert_double_eq!(
                libinput_event_touch_get_x(t1),
                libinput_event_touch_get_x(t2)
            );
            litest_assert_double_eq!(
                libinput_event_touch_get_y(t1),
                libinput_event_touch_get_y(t2)
            );
        }

        drop(ev1);
        drop(ev2);
    });
}

#[test]
fn touch_time_usec() {
    litest_for_each_device(LITEST_TOUCH, LITEST_TOUCHPAD, |dev| {
        let li = &dev.libinput;

        litest_drain_events(&dev.libinput);

        dev.touch_down(0, 10.0, 10.0);
        litest_dispatch(li);

        let event = libinput_get_event(li).expect("an event");
        let tev = touch_view(&event, LibinputEventType::TouchDown);
        let time_usec = libinput_event_touch_get_time_usec(tev);
        litest_assert_int_eq!(
            libinput_event_touch_get_time(tev),
            (time_usec / 1000) as u32
        );
    });
}

#[test]
fn touch_fuzz() {
    litest_with_device(DeviceType::MultitouchFuzzScreen, |dev| {
        let li = &dev.libinput;
        let (mut x, mut y) = (700, 300);

        litest_drain_events(&dev.libinput);

        dev.event(EV_ABS, ABS_MT_TRACKING_ID, 30);
        dev.event(EV_ABS, ABS_MT_SLOT, 0);
        dev.event(EV_ABS, ABS_MT_POSITION_X, x);
        dev.event(EV_ABS, ABS_MT_POSITION_Y, y);
        dev.event(EV_KEY, BTN_TOUCH, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        let event = libinput_get_event(li).expect("an event");
        touch_view(&event, LibinputEventType::TouchDown);
        drop(event);
        let event = libinput_get_event(li).expect("an event");
        touch_view(&event, LibinputEventType::TouchFrame);
        drop(event);

        litest_drain_events(li);

        for i in 0..50 {
            if i % 2 != 0 {
                x += 1;
                y -= 1;
            } else {
                x -= 1;
                y += 1;
            }
            dev.event(EV_ABS, ABS_MT_POSITION_X, x);
            dev.event(EV_ABS, ABS_MT_POSITION_Y, y);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
            litest_assert_empty_queue(li);
        }
    });
}

#[test]
fn touch_fuzz_property() {
    litest_with_device(DeviceType::MultitouchFuzzScreen, |dev| {
        litest_assert_int_eq!(dev.evdev().get_abs_fuzz(ABS_X), 0);
        litest_assert_int_eq!(dev.evdev().get_abs_fuzz(ABS_Y), 0);

        let d = libinput_device_get_udev_device(&dev.libinput_device()).expect("a udev device");
        let prop = litest_assert_notnull!(d.property_value("LIBINPUT_FUZZ_00"));
        let fuzz = litest_assert_notnull!(safe_atoi(prop));
        litest_assert_int_eq!(fuzz, 10); // device-specific

        let prop = litest_assert_notnull!(d.property_value("LIBINPUT_FUZZ_01"));
        let fuzz = litest_assert_notnull!(safe_atoi(prop));
        litest_assert_int_eq!(fuzz, 12); // device-specific
    });
}

#[test]
fn touch_release_on_unplug() {
    let li = litest_create_context();
    let dev = litest_add_device(&li, DeviceType::GenericMultitouchScreen);
    litest_drain_events(&li);

    dev.touch_down(0, 50.0, 50.0);
    dev.touch_move_to(0, 50.0, 50.0, 70.0, 70.0, 10);
    litest_drain_events(&li);

    // Touch is still down when device is removed, expect a release
    litest_device_destroy(dev);
    litest_dispatch(&li);

    let ev = libinput_get_event(&li).expect("an event");
    touch_view(&ev, LibinputEventType::TouchCancel);
    drop(ev);

    let ev = libinput_get_event(&li).expect("an event");
    touch_view(&ev, LibinputEventType::TouchFrame);
    drop(ev);

    let ev = libinput_get_event(&li).expect("an event");
    litest_assert_event_type(&ev, LibinputEventType::DeviceRemoved);
}

#[test]
fn touch_invalid_range_over() {
    litest_with_device(DeviceType::TouchscreenInvalidRange, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        // Touch outside the valid area
        dev.event(EV_ABS, ABS_MT_SLOT, 0);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, 1);
        dev.event(EV_ABS, ABS_X, 4000);
        dev.event(EV_ABS, ABS_Y, 5000);
        dev.event(EV_ABS, ABS_MT_POSITION_X, 4000);
        dev.event(EV_ABS, ABS_MT_POSITION_Y, 5000);
        dev.event(EV_KEY, BTN_TOUCH, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        // Expect the mm to be correct regardless
        let ev = libinput_get_event(li).expect("an event");
        let t = touch_view(&ev, LibinputEventType::TouchDown);
        let x = libinput_event_touch_get_x(t);
        let y = libinput_event_touch_get_y(t);
        litest_assert_double_eq!(x, 300.0); // device has resolution 10
        litest_assert_double_eq!(y, 300.0); // device has resolution 10

        // Expect the percentage to be correct too, even if > 100%
        let x = libinput_event_touch_get_x_transformed(t, 100);
        let y = libinput_event_touch_get_y_transformed(t, 100);
        litest_assert_double_eq!(x.round(), 200.0);
        litest_assert_double_eq!(y.round(), 120.0);
    });
}

#[test]
fn touch_invalid_range_under() {
    litest_with_device(DeviceType::TouchscreenInvalidRange, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        // Touch outside the valid area
        dev.event(EV_ABS, ABS_MT_SLOT, 0);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, 1);
        dev.event(EV_ABS, ABS_X, -500);
        dev.event(EV_ABS, ABS_Y, 1000);
        dev.event(EV_ABS, ABS_MT_POSITION_X, -500);
        dev.event(EV_ABS, ABS_MT_POSITION_Y, 1000);
        dev.event(EV_KEY, BTN_TOUCH, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        // Expect the mm to be correct regardless
        let ev = libinput_get_event(li).expect("an event");
        let t = touch_view(&ev, LibinputEventType::TouchDown);
        let x = libinput_event_touch_get_x(t);
        let y = libinput_event_touch_get_y(t);
        litest_assert_double_eq!(x, -150.0); // device has resolution 10
        litest_assert_double_eq!(y, -100.0); // device has resolution 10

        // Expect the percentage to be correct too, even if > 100%
        let x = libinput_event_touch_get_x_transformed(t, 100);
        let y = libinput_event_touch_get_y_transformed(t, 100);
        litest_assert_double_eq!(x.round(), -100.0);
        litest_assert_double_eq!(y.round(), -40.0);
    });
}

#[test]
fn touch_count_st() {
    litest_for_each_device(LITEST_SINGLE_TOUCH, LITEST_TOUCHPAD, |dev| {
        let device = &dev.libinput_device();

        litest_assert_int_eq!(libinput_device_touch_get_touch_count(device), 1);
    });
}

#[test]
fn touch_count_mt() {
    litest_for_each_device(
        LITEST_TOUCH,
        LITEST_SINGLE_TOUCH | LITEST_PROTOCOL_A,
        |dev| {
            let device = &dev.libinput_device();

            litest_assert_int_eq!(
                libinput_device_touch_get_touch_count(device),
                dev.evdev().get_num_slots()
            );
        },
    );
}

#[test]
#[ignore = "excluded: needs mtdev (protocol A devices), which is not ported; upstream registers it only with HAVE_MTDEV"]
fn touch_count_mtdev() {}

#[test]
fn touch_count_invalid() {
    litest_for_each_device(
        LITEST_ANY,
        LITEST_TOUCH | LITEST_SINGLE_TOUCH | LITEST_PROTOCOL_A,
        |dev| {
            let device = &dev.libinput_device();

            litest_assert_int_eq!(libinput_device_touch_get_touch_count(device), -1);
        },
    );
}

fn touch_has_tool_palm(dev: &LitestDevice) -> bool {
    dev.evdev().has_event_code(EV_ABS, ABS_MT_TOOL_TYPE)
}

#[test]
fn touch_palm_detect_tool_palm() {
    litest_for_each_device(LITEST_TOUCH, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let axes = [axis(ABS_MT_TOOL_TYPE, MT_TOOL_PALM)];

        if !touch_has_tool_palm(dev) {
            litest_not_applicable!();
        }

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 70.0, 70.0, 10);
        litest_drain_events(li);

        dev.touch_move_to_extended(0, 50.0, 50.0, 70.0, 70.0, Some(&axes), 10);
        litest_dispatch(li);
        litest_assert_touch_cancel(li);

        dev.touch_move_to(0, 70.0, 70.0, 50.0, 40.0, 10);
        dev.touch_up(0);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touch_palm_detect_tool_palm_on_off() {
    litest_for_each_device(LITEST_TOUCH, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut axes = [axis(ABS_MT_TOOL_TYPE, MT_TOOL_PALM)];

        if !touch_has_tool_palm(dev) {
            litest_not_applicable!();
        }

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 70.0, 70.0, 10);
        litest_drain_events(li);

        dev.touch_move_to_extended(0, 50.0, 50.0, 70.0, 70.0, Some(&axes), 10);
        litest_dispatch(li);
        litest_assert_touch_cancel(li);

        dev.touch_move_to(0, 70.0, 70.0, 50.0, 40.0, 10);
        litest_assert_empty_queue(li);

        litest_axis_set_value(&mut axes, ABS_MT_TOOL_TYPE, f64::from(MT_TOOL_FINGER));
        dev.touch_move_to_extended(0, 50.0, 40.0, 70.0, 70.0, Some(&axes), 10);
        dev.touch_up(0);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touch_palm_detect_tool_palm_keep_type() {
    litest_for_each_device(LITEST_TOUCH, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut axes = [axis(ABS_MT_TOOL_TYPE, MT_TOOL_PALM)];

        if !touch_has_tool_palm(dev) {
            litest_not_applicable!();
        }

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 70.0, 70.0, 10);
        dev.touch_move_to_extended(0, 50.0, 50.0, 70.0, 70.0, Some(&axes), 10);
        dev.touch_up(0);
        litest_drain_events(li);

        // ABS_MT_TOOL_TYPE never reset to finger, so a new touch should be ignored outright
        dev.touch_down_extended(0, 50.0, 50.0, &axes);

        // Test the revert to finger case too
        litest_axis_set_value(&mut axes, ABS_MT_TOOL_TYPE, f64::from(MT_TOOL_FINGER));
        dev.touch_move_to(0, 70.0, 70.0, 50.0, 40.0, 10);
        dev.touch_up(0);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touch_palm_detect_tool_palm_2fg() {
    litest_for_each_device(LITEST_TOUCH, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;
        let axes = [axis(ABS_MT_TOOL_TYPE, MT_TOOL_PALM)];

        if !touch_has_tool_palm(dev) {
            litest_not_applicable!();
        }

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_down(1, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 70.0, 70.0, 10);
        litest_drain_events(li);

        dev.touch_move_to_extended(0, 50.0, 50.0, 70.0, 70.0, Some(&axes), 10);
        litest_dispatch(li);
        litest_assert_touch_cancel(li);

        dev.touch_move_to(1, 50.0, 50.0, 70.0, 70.0, 10);
        litest_dispatch(li);
        litest_assert_touch_motion_frame(li);

        dev.touch_up(1);
        litest_dispatch(li);
        litest_assert_touch_up_frame(li);

        dev.touch_move_to(0, 70.0, 70.0, 50.0, 40.0, 10);
        dev.touch_up(0);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touch_palm_detect_tool_palm_on_off_2fg() {
    litest_for_each_device(LITEST_TOUCH, LITEST_SINGLE_TOUCH, |dev| {
        let li = &dev.libinput;
        let mut axes = [axis(ABS_MT_TOOL_TYPE, MT_TOOL_PALM)];

        if !touch_has_tool_palm(dev) {
            litest_not_applicable!();
        }

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_down(1, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 70.0, 70.0, 10);
        litest_drain_events(li);

        dev.touch_move_to_extended(0, 50.0, 50.0, 70.0, 70.0, Some(&axes), 10);
        litest_dispatch(li);
        litest_assert_touch_cancel(li);

        dev.touch_move_to(1, 50.0, 50.0, 70.0, 70.0, 10);
        litest_dispatch(li);
        litest_assert_touch_motion_frame(li);

        litest_axis_set_value(&mut axes, ABS_MT_TOOL_TYPE, f64::from(MT_TOOL_FINGER));
        dev.touch_move_to_extended(0, 50.0, 40.0, 70.0, 70.0, Some(&axes), 10);
        litest_assert_empty_queue(li);

        dev.touch_move_to(1, 70.0, 70.0, 50.0, 40.0, 10);
        litest_dispatch(li);
        litest_assert_touch_motion_frame(li);

        dev.touch_up(1);
        litest_dispatch(li);
        litest_assert_touch_up_frame(li);

        dev.touch_move_to(0, 70.0, 70.0, 50.0, 40.0, 10);
        dev.touch_up(0);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn touch_palm_detect_tool_palm_keep_type_2fg() {
    litest_for_each_device(LITEST_TOUCH, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut axes = [axis(ABS_MT_TOOL_TYPE, MT_TOOL_PALM)];

        if !touch_has_tool_palm(dev) {
            litest_not_applicable!();
        }

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_down(1, 50.0, 50.0);
        dev.touch_move_to(0, 50.0, 50.0, 70.0, 70.0, 10);
        dev.touch_move_to_extended(0, 50.0, 50.0, 70.0, 70.0, Some(&axes), 10);
        dev.touch_up(0);
        litest_drain_events(li);

        dev.touch_move_to(1, 50.0, 50.0, 70.0, 70.0, 10);
        litest_dispatch(li);
        litest_assert_touch_motion_frame(li);

        // ABS_MT_TOOL_TYPE never reset to finger, so a new touch should be ignored outright
        dev.touch_down_extended(0, 50.0, 50.0, &axes);

        // Test the revert to finger case too
        litest_axis_set_value(&mut axes, ABS_MT_TOOL_TYPE, f64::from(MT_TOOL_FINGER));
        dev.touch_move_to(0, 70.0, 70.0, 50.0, 40.0, 10);
        dev.touch_up(0);

        litest_assert_empty_queue(li);

        dev.touch_up(1);
        litest_dispatch(li);
        litest_assert_touch_up_frame(li);
    });
}
