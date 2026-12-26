// Ported from libinput 1.31.3 (MIT):
//   test/test-trackball.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `litest_add(func, required, excluded)` is `litest_for_each_device(required, excluded, ...)`.

mod support;

use hypertk_evdev::*;
use hypertk_libinput::libinput::*;
use support::*;

#[test]
fn trackball_rotation_config_defaults() {
    litest_for_each_device(LITEST_TRACKBALL, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        litest_assert!(libinput_device_config_rotation_is_available(device) != 0);

        let angle = libinput_device_config_rotation_get_angle(device);
        litest_assert_int_eq!(angle, 0);
        let angle = libinput_device_config_rotation_get_default_angle(device);
        litest_assert_int_eq!(angle, 0);
    });
}

#[test]
fn trackball_rotation_config_invalid_range() {
    litest_for_each_device(LITEST_TRACKBALL, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        let status = libinput_device_config_rotation_set_angle(device, 360);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
        let status = libinput_device_config_rotation_set_angle(device, 361);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
        // the C test passes -1 to an unsigned parameter
        let status = libinput_device_config_rotation_set_angle(device, -1i32 as u32);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Invalid);
    });
}

#[test]
fn trackball_rotation_config_no_rotation() {
    litest_for_each_device(LITEST_POINTINGSTICK, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        litest_assert!(libinput_device_config_rotation_is_available(device) == 0);

        let angle = libinput_device_config_rotation_get_angle(device);
        litest_assert_int_eq!(angle, 0);
        let angle = libinput_device_config_rotation_get_default_angle(device);
        litest_assert_int_eq!(angle, 0);

        // 0 always succeeds
        let status = libinput_device_config_rotation_set_angle(device, 0);
        litest_assert_enum_eq!(status, LibinputConfigStatus::Success);

        for angle in 1..360 {
            let status = libinput_device_config_rotation_set_angle(device, angle);
            litest_assert_enum_eq!(status, LibinputConfigStatus::Unsupported);
        }
    });
}

#[test]
fn trackball_rotation_config_right_angle() {
    litest_for_each_device(LITEST_TRACKBALL, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        litest_assert!(libinput_device_config_rotation_is_available(device) != 0);

        for angle in (0..360).step_by(90) {
            let status = libinput_device_config_rotation_set_angle(device, angle);
            litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        }
    });
}

#[test]
fn trackball_rotation_config_odd_angle() {
    litest_for_each_device(LITEST_TRACKBALL, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        litest_assert!(libinput_device_config_rotation_is_available(device) != 0);

        for angle in 0..360 {
            let status = libinput_device_config_rotation_set_angle(device, angle);
            litest_assert_enum_eq!(status, LibinputConfigStatus::Success);
        }
    });
}

#[test]
fn trackball_rotation_x() {
    litest_for_each_device(LITEST_TRACKBALL, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let device = &dev.libinput_device();

        litest_drain_events(li);

        for angle in 0..360 {
            libinput_device_config_rotation_set_angle(device, angle);

            dev.event(EV_REL, REL_X, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);

            let event = libinput_get_event(li).expect("event");
            let ptrev = litest_is_motion_event(&event);

            // Test unaccelerated because pointer accel may mangle the other coords
            let dx = libinput_event_pointer_get_dx_unaccelerated(ptrev);
            let dy = libinput_event_pointer_get_dy_unaccelerated(ptrev);

            match angle {
                0 => {
                    litest_assert_double_eq!(dx, 1.0);
                    litest_assert_double_eq!(dy, 0.0);
                }
                90 => {
                    litest_assert_double_eq!(dx, 0.0);
                    litest_assert_double_eq!(dy, 1.0);
                }
                180 => {
                    litest_assert_double_eq!(dx, -1.0);
                    litest_assert_double_eq!(dy, 0.0);
                }
                270 => {
                    litest_assert_double_eq!(dx, 0.0);
                    litest_assert_double_eq!(dy, -1.0);
                }
                _ => {}
            }
            drop(event);
        }
    });
}

#[test]
fn trackball_rotation_y() {
    litest_for_each_device(LITEST_TRACKBALL, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let device = &dev.libinput_device();

        litest_drain_events(li);

        for angle in 0..360 {
            libinput_device_config_rotation_set_angle(device, angle);

            dev.event(EV_REL, REL_Y, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);

            let event = libinput_get_event(li).expect("event");
            let ptrev = litest_is_motion_event(&event);

            // Test unaccelerated because pointer accel may mangle the other coords
            let dx = libinput_event_pointer_get_dx_unaccelerated(ptrev);
            let dy = libinput_event_pointer_get_dy_unaccelerated(ptrev);

            match angle {
                0 => {
                    litest_assert_double_eq!(dx, 0.0);
                    litest_assert_double_eq!(dy, 1.0);
                }
                90 => {
                    litest_assert_double_eq!(dx, -1.0);
                    litest_assert_double_eq!(dy, 0.0);
                }
                180 => {
                    litest_assert_double_eq!(dx, 0.0);
                    litest_assert_double_eq!(dy, -1.0);
                }
                270 => {
                    litest_assert_double_eq!(dx, 1.0);
                    litest_assert_double_eq!(dy, 0.0);
                }
                _ => {}
            }
            drop(event);
        }
    });
}

#[test]
fn trackball_rotation_accel() {
    litest_for_each_device(LITEST_TRACKBALL, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let device = &dev.libinput_device();

        litest_drain_events(li);

        // Pointer accel mangles the coordinates, so we only test one angle and rely on the unaccelerated tests
        // above to warn us when something's off
        libinput_device_config_rotation_set_angle(device, 90);

        dev.event(EV_REL, REL_Y, 1);
        dev.event(EV_REL, REL_X, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        let event = libinput_get_event(li).expect("event");
        let ptrev = litest_is_motion_event(&event);

        let dx = libinput_event_pointer_get_dx(ptrev);
        let dy = libinput_event_pointer_get_dy(ptrev);

        litest_assert_double_lt!(dx, 0.0);
        litest_assert_double_gt!(dy, 0.0);
        drop(event);
    });
}
