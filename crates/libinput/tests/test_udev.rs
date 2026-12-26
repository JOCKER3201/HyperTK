// Ported from libinput 1.31.3 (MIT):
//   test/test-udev.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `litest_add_no_device` is a plain test and `litest_add_for_device(func, which)` is `litest_with_device`.
// PORT: the C tests run libinput on the udev database and the devices of the machine; here the context sees the
// PORT: fixture tree of the test (`litest_create_udev_context`) and `simple_interface` is `litest_interface(env)`.
// PORT: the fixture tree starts out empty, while the C tests rely on "at least one device" existing on the system
// PORT: (udev_create_seat0, udev_double_suspend, udev_double_resume, udev_suspend_resume, udev_ignore_device); those
// PORT: tests create one plain device in the tree first (`add_system_device`).
// PORT: udev_create_NULL: a Rust `Rc<dyn LibinputInterface>`, a `&Udev` and a `&str` cannot be NULL, so the NULL
// PORT: arguments go through `libinput_udev_create_context_opt` and `libinput_udev_assign_seat_opt`, which take
// PORT: `Option`s and check them as upstream does.
// PORT: `libinput_path_add_device(li, "/dev/input/event0")` in udev_path_add_device is the same call with a path
// PORT: that the fixture does not know, which the backend check rejects first.

mod support;

use hypertk_libinput::evdev::EvdevDevice;
use hypertk_libinput::libinput::*;
use hypertk_libinput::libinput_private::{Libinput, UserData};
use hypertk_libinput::path_seat::{libinput_path_add_device, libinput_path_remove_device};
use hypertk_libinput::udev_seat::{
    libinput_udev_assign_seat, libinput_udev_assign_seat_opt, libinput_udev_create_context_opt,
};
use hypertk_libinput::util_strings::{strendswith, strstartswith};
use hyperwm_utils::memory::Sp;
use std::any::Any;
use std::rc::Rc;
use support::*;

/// The `litest_create_udev_context` of a test that has no device of its own.
fn udev_context(env: &Rc<Env>) -> Sp<Libinput> {
    litest_create_udev_context(env, None, None)
}

/// A device that exists on the "system" before the context looks: what the machine's own devices are upstream.
fn add_system_device(env: &Rc<Env>) -> LitestDevice {
    litest_create(env, DeviceType::Mouse, None, None, &[], &[])
}

fn is_same_data(data: &UserData, expected: &Rc<impl Any>) -> bool {
    data.as_ref()
        .is_some_and(|d| std::ptr::addr_eq(Rc::as_ptr(d), Rc::as_ptr(expected)))
}

#[test]
#[allow(non_snake_case)]
fn udev_create_NULL() {
    let env = litest_env_new();

    let li = libinput_udev_create_context_opt(None, None, None);
    litest_assert!(li.is_none());

    let li = libinput_udev_create_context_opt(Some(litest_interface(&env)), None, None);
    litest_assert!(li.is_none());

    let li = libinput_udev_create_context_opt(None, None, Some(env.udev()));
    litest_assert!(li.is_none());

    let li = libinput_udev_create_context_opt(Some(litest_interface(&env)), None, Some(env.udev()));
    let li = litest_assert_notnull!(li);
    litest_assert_int_eq!(libinput_udev_assign_seat_opt(&li, None), -1);
}

#[test]
fn udev_create_seat0() {
    let env = litest_env_new();
    let _device = add_system_device(&env);

    let li = udev_context(&env);
    litest_assert_int_eq!(libinput_udev_assign_seat(&li, "seat0"), 0);

    let fd = libinput_get_fd(&li);
    litest_assert_int_ge!(fd, 0);

    // expect at least one event
    litest_dispatch(&li);
    let event = litest_assert_notnull!(libinput_get_event(&li));
    drop(event);
}

#[test]
fn udev_create_empty_seat() {
    let env = litest_env_new();

    // expect a libinput reference, but no events
    let li = udev_context(&env);
    litest_assert_int_eq!(libinput_udev_assign_seat(&li, "seatdoesntexist"), 0);

    let fd = libinput_get_fd(&li);
    litest_assert_int_ge!(fd, 0);

    litest_dispatch(&li);
    let event = libinput_get_event(&li);
    litest_assert!(event.is_none());
}

#[test]
fn udev_create_seat_too_long() {
    let env = litest_env_new();
    let seatname = "a".repeat(257);

    let li = udev_context(&env);
    litest_set_log_handler_bug(&li);

    litest_assert_int_eq!(libinput_udev_assign_seat(&li, &seatname), -1);

    litest_assert_empty_queue(&li);
}

#[test]
fn udev_set_user_data() {
    let env = litest_env_new();
    let data1 = Rc::new(0i32);
    let data2 = Rc::new(0i32);

    let li = litest_create_udev_context(&env, None, Some(data1.clone() as Rc<dyn Any>));
    litest_assert!(is_same_data(&libinput_get_user_data(&li), &data1));
    libinput_set_user_data(&li, Some(data2.clone() as Rc<dyn Any>));
    litest_assert!(is_same_data(&libinput_get_user_data(&li), &data2));
}

#[test]
fn udev_added_seat_default() {
    let env = litest_env_new();

    let li = udev_context(&env);
    litest_assert_int_eq!(libinput_udev_assign_seat(&li, "seat0"), 0);
    litest_dispatch(&li);

    // Drop any events from other devices
    litest_drain_events(&li);

    // Now create our own device, it should be in the "default" logical seat. This test may fail if there is a local
    // rule changing that, but it'll be fine for the 99% case.
    let _dev = litest_create(&env, DeviceType::Mouse, None, None, &[], &[]);
    litest_wait_for_event_of_type(&li, &[LibinputEventType::DeviceAdded]);
    let event = libinput_get_event(&li).expect("event");
    let device = libinput_event_get_device(&event);
    let seat = libinput_device_get_seat(&device);
    litest_assert!(seat.valid());

    let seat_name = libinput_seat_get_logical_name(&seat);
    litest_assert_str_eq!(seat_name, "default");
    drop(event);
}

#[test]
fn udev_change_seat() {
    let env = litest_env_new();
    let seat2_name = "new seat";

    let li = udev_context(&env);
    litest_assert_int_eq!(libinput_udev_assign_seat(&li, "seat0"), 0);
    litest_dispatch(&li);

    // Drop any events from other devices
    litest_drain_events(&li);

    let devname = "udev-change-seat device";

    // Now create our own device, it should be in the "default" logical seat. This test may fail if there is a local
    // rule changing that, but it'll be fine for the 99% case.
    let _dev = litest_create(&env, DeviceType::Mouse, Some(devname), None, &[], &[]);

    let device;
    let seat1_name;
    loop {
        litest_wait_for_event_of_type(&li, &[LibinputEventType::DeviceAdded]);

        let event = libinput_get_event(&li).expect("event");
        let d = libinput_event_get_device(&event);
        let name = libinput_device_get_name(&d);
        if strendswith(&name, devname) {
            device = libinput_device_ref(&d);
            let seat = libinput_device_get_seat(&device);
            seat1_name = libinput_seat_get_logical_name(&seat).to_owned();
            break;
        }
    }
    litest_drain_events(&li);

    // Changing the logical seat name will remove and re-add the device
    let rc = libinput_device_set_seat_logical_name(&device, seat2_name);
    litest_assert_int_eq!(rc, 0);

    loop {
        litest_wait_for_event_of_type(&li, &[LibinputEventType::DeviceRemoved]);
        let event = libinput_get_event(&li).expect("event");
        litest_assert_event_type(&event, LibinputEventType::DeviceRemoved);
        if libinput_event_get_device(&event) == device {
            break;
        }
    }

    let seat2;
    loop {
        litest_wait_for_event_of_type(&li, &[LibinputEventType::DeviceAdded]);

        let event = libinput_get_event(&li).expect("event");
        litest_assert_event_type(&event, LibinputEventType::DeviceAdded);
        let d = libinput_event_get_device(&event);
        let name = libinput_device_get_name(&d);
        if strendswith(&name, devname) {
            seat2 = libinput_seat_ref(&libinput_device_get_seat(&d));
            break;
        }
    }

    litest_assert_str_ne!(libinput_seat_get_logical_name(&seat2), seat1_name);
    litest_assert_str_eq!(libinput_seat_get_logical_name(&seat2), seat2_name);
}

#[test]
fn udev_double_suspend() {
    litest_with_device(DeviceType::SynapticsClickpadX220, |dev| {
        let li = udev_context(&dev.env);
        litest_assert_int_eq!(libinput_udev_assign_seat(&li, "seat0"), 0);

        let fd = libinput_get_fd(&li);
        litest_assert_int_ge!(fd, 0);

        // expect at least one event
        litest_assert_int_ge!(litest_dispatch(&li), 0);
        let event = litest_assert_notnull!(libinput_get_event(&li));

        libinput_suspend(&li);
        libinput_suspend(&li);
        libinput_resume(&li);

        drop(event);
    });
}

#[test]
fn udev_double_resume() {
    litest_with_device(DeviceType::SynapticsClickpadX220, |dev| {
        let li = udev_context(&dev.env);
        litest_assert_int_eq!(libinput_udev_assign_seat(&li, "seat0"), 0);

        let fd = libinput_get_fd(&li);
        litest_assert_int_ge!(fd, 0);

        // expect at least one event
        litest_assert_int_ge!(litest_dispatch(&li), 0);
        let event = litest_assert_notnull!(libinput_get_event(&li));

        libinput_suspend(&li);
        libinput_resume(&li);
        libinput_resume(&li);

        drop(event);
    });
}

fn process_events_count_devices(li: &Libinput, device_count: &mut i32) {
    while let Some(event) = libinput_get_event(li) {
        match libinput_event_get_type(&event) {
            LibinputEventType::DeviceAdded => *device_count += 1,
            LibinputEventType::DeviceRemoved => *device_count -= 1,
            _ => {}
        }
        drop(event);
    }
}

#[test]
fn udev_suspend_resume() {
    litest_with_device(DeviceType::SynapticsClickpadX220, |dev| {
        let mut num_devices = 0;

        let li = udev_context(&dev.env);
        litest_assert_int_eq!(libinput_udev_assign_seat(&li, "seat0"), 0);

        let fd = libinput_get_fd(&li);
        litest_assert_int_ge!(fd, 0);

        // Check that at least one device was discovered after creation.
        litest_assert_int_ge!(litest_dispatch(&li), 0);
        process_events_count_devices(&li, &mut num_devices);
        litest_assert_int_gt!(num_devices, 0);

        // Check that after a suspend, no devices are left.
        libinput_suspend(&li);
        litest_assert_int_ge!(litest_dispatch(&li), 0);
        process_events_count_devices(&li, &mut num_devices);
        litest_assert_int_eq!(num_devices, 0);

        // Check that after a resume, at least one device is discovered.
        libinput_resume(&li);
        litest_assert_int_ge!(litest_dispatch(&li), 0);
        process_events_count_devices(&li, &mut num_devices);
        litest_assert_int_gt!(num_devices, 0);
    });
}

#[test]
fn udev_resume_before_seat() {
    litest_with_device(DeviceType::SynapticsClickpadX220, |dev| {
        let li = udev_context(&dev.env);

        let rc = libinput_resume(&li);
        litest_assert_int_eq!(rc, 0);
    });
}

#[test]
fn udev_suspend_resume_before_seat() {
    litest_with_device(DeviceType::SynapticsClickpadX220, |dev| {
        let li = udev_context(&dev.env);

        libinput_suspend(&li);
        let rc = libinput_resume(&li);
        litest_assert_int_eq!(rc, 0);
    });
}

#[test]
fn udev_device_sysname() {
    litest_with_device(DeviceType::SynapticsClickpadX220, |dev| {
        let li = udev_context(&dev.env);
        litest_assert_int_eq!(libinput_udev_assign_seat(&li, "seat0"), 0);

        litest_dispatch(&li);

        while let Some(ev) = libinput_get_event(&li) {
            if libinput_event_get_type(&ev) != LibinputEventType::DeviceAdded {
                continue;
            }

            let device = libinput_event_get_device(&ev);
            let sysname = libinput_device_get_sysname(&device);
            litest_assert_int_gt!(sysname.len(), 1);
            litest_assert!(!sysname.contains('/'));
            litest_assert!(strstartswith(&sysname, "event"));
        }
    });
}

#[test]
fn udev_seat_recycle() {
    litest_with_device(DeviceType::SynapticsClickpadX220, |dev| {
        let data = Rc::new(0i32);

        let li = udev_context(&dev.env);
        litest_assert_int_eq!(libinput_udev_assign_seat(&li, "seat0"), 0);

        let mut saved_seat: Option<Sp<_>> = None;
        litest_dispatch(&li);
        while let Some(ev) = libinput_get_event(&li) {
            if libinput_event_get_type(&ev) == LibinputEventType::DeviceAdded
                && saved_seat.is_none()
            {
                let device = libinput_event_get_device(&ev);
                litest_assert!(device.valid());
                let seat = libinput_device_get_seat(&device);
                libinput_seat_set_user_data(&seat, Some(data.clone() as Rc<dyn Any>));
                saved_seat = Some(libinput_seat_ref(&seat));
            }

            drop(ev);
        }

        litest_assert!(saved_seat.is_some());
        let saved_seat = saved_seat.unwrap();

        libinput_suspend(&li);

        litest_drain_events(&li);

        libinput_resume(&li);

        let mut found = 0;
        litest_dispatch(&li);
        while let Some(ev) = libinput_get_event(&li) {
            if libinput_event_get_type(&ev) == LibinputEventType::DeviceAdded {
                let device = libinput_event_get_device(&ev);
                litest_assert!(device.valid());

                let seat = libinput_device_get_seat(&device);
                let user_data = libinput_seat_get_user_data(&seat);
                if is_same_data(&user_data, &data) {
                    found = 1;
                    litest_assert!(seat == saved_seat);
                }
            }

            drop(ev);
        }

        litest_assert!(found == 1);
    });
}

#[test]
fn udev_path_add_device() {
    let env = litest_env_new();

    let li = udev_context(&env);
    litest_assert_int_eq!(libinput_udev_assign_seat(&li, "seat0"), 0);

    litest_set_log_handler_bug(&li);
    let device = libinput_path_add_device(&li, "/dev/input/event0");
    litest_assert!(!device.valid());
    litest_restore_log_handler(&li);
}

#[test]
fn udev_path_remove_device() {
    litest_with_device(DeviceType::SynapticsClickpadX220, |dev| {
        let li = udev_context(&dev.env);
        litest_assert_int_eq!(libinput_udev_assign_seat(&li, "seat0"), 0);
        litest_dispatch(&li);

        litest_wait_for_event_of_type(&li, &[LibinputEventType::DeviceAdded]);
        let event = libinput_get_event(&li).expect("event");
        let device: Sp<EvdevDevice> = libinput_event_get_device(&event);
        litest_assert!(device.valid());

        // no effect bug a bug log msg
        litest_set_log_handler_bug(&li);
        libinput_path_remove_device(&device);
        litest_restore_log_handler(&li);

        drop(event);
    });
}

#[test]
fn udev_ignore_device() {
    let env = litest_env_new();
    let _system_device = add_system_device(&env);
    let dev = litest_create(&env, DeviceType::IgnoredMouse, None, None, &[], &[]);
    let devname = dev.evdev().get_name().to_owned();

    let li = udev_context(&env);
    litest_restore_log_handler(&li);

    litest_assert_int_eq!(libinput_udev_assign_seat(&li, "seat0"), 0);
    litest_dispatch(&li);

    let mut event = libinput_get_event(&li);
    litest_assert_notnull!(event.as_ref());
    while let Some(ev) = event {
        if libinput_event_get_type(&ev) == LibinputEventType::DeviceAdded {
            let device = libinput_event_get_device(&ev);
            let name = libinput_device_get_name(&device);
            litest_assert_str_ne!(devname, name);
        }
        drop(ev);
        litest_dispatch(&li);
        event = libinput_get_event(&li);
    }
}
