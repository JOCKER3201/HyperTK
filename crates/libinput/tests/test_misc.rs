// Ported from libinput 1.31.3 (MIT):
//   test/test-misc.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `litest_add_for_device(func, which)` is `litest_with_device(which, ...)`; two registrations of one test
// PORT: (event_conversion_switch) are two calls in the one #[test]. `litest_add_no_device` and `litest_add_deviceless`
// PORT: tests build their own contexts.
// PORT: the simple test devices of `create_simple_test_device()` are simulated devices of the harness instead of
// PORT: devices of /dev/uinput (`litest_create_uinput_device`); the interface of the C file that opens the device
// PORT: node with open(2) is the harness interface that hands out the fd of the simulated device.
// PORT: `libinput_unref()` of the C API returns NULL when the context is destroyed; the Rust function returns the
// PORT: weak reference of the context, which is expired then (context_ref_counting checks `!weak.valid()` where
// PORT: upstream compares with NULL, and `weak == li` where it compares with `li`).
// PORT: config_status_string passes `INVALID + 1` and `SUCCESS - 1`, values that are no variants of the Rust enum, to
// PORT: `libinput_config_status_to_str_raw`, which returns None where the C function returns NULL.

mod support;

use hypertk_evdev::*;
use hypertk_libinput::libinput::*;
use hypertk_libinput::libinput_private::Libinput;
use hypertk_libinput::path_seat::{libinput_path_create_context, libinput_path_remove_device};
use std::cell::Cell;
use std::os::fd::{AsRawFd, RawFd};
use std::rc::Rc;
use support::*;

/// The `simple_interface` of test-misc.c. Nothing in these tests opens a device through it.
struct SimpleInterface;

impl LibinputInterface for SimpleInterface {
    fn open_restricted(&self, path: &str, _flags: i32) -> RawFd {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
        {
            Ok(file) => std::os::fd::IntoRawFd::into_raw_fd(file),
            Err(e) => -e.raw_os_error().unwrap_or(1),
        }
    }

    fn close_restricted(&self, fd: RawFd) {
        // SAFETY: `fd` is what `open_restricted` returned and libinput closes it once.
        drop(unsafe { <std::os::fd::OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(fd) });
    }
}

/// `create_simple_test_device`: a simulated device with the given `(type, code)` events.
fn create_simple_test_device(env: &Rc<Env>, name: &str, events: &[(u16, u16)]) -> UinputDevice {
    litest_create_uinput_device(env, name, None, events)
}

const SIMPLE_MOUSE_EVENTS: [(u16, u16); 5] = [
    (EV_REL, REL_X),
    (EV_REL, REL_Y),
    (EV_KEY, BTN_LEFT),
    (EV_KEY, BTN_MIDDLE),
    (EV_KEY, BTN_LEFT),
];

/// The checks of the event conversion tests: `event` is not an event of any of the other kinds. The caller names the
/// kinds that the event must *not* convert to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    DeviceNotify,
    Pointer,
    Keyboard,
    Touch,
    Gesture,
    TabletTool,
    TabletPad,
    Switch,
}

/// Every `litest_assert(libinput_event_get_*_event(event) == NULL)` of the tests, for the kinds in `others`.
fn assert_not_event_of_kind(li: &Libinput, event: &LibinputEvent, others: &[Kind]) {
    litest_disable_log_handler(li);
    for kind in others {
        let none = match kind {
            Kind::DeviceNotify => libinput_event_get_device_notify_event(event).is_none(),
            Kind::Pointer => libinput_event_get_pointer_event(event).is_none(),
            Kind::Keyboard => libinput_event_get_keyboard_event(event).is_none(),
            Kind::Touch => libinput_event_get_touch_event(event).is_none(),
            Kind::Gesture => libinput_event_get_gesture_event(event).is_none(),
            Kind::TabletTool => libinput_event_get_tablet_tool_event(event).is_none(),
            Kind::TabletPad => libinput_event_get_tablet_pad_event(event).is_none(),
            Kind::Switch => libinput_event_get_switch_event(event).is_none(),
        };
        litest_assert!(none);
    }
    litest_restore_log_handler(li);
}

#[test]
fn event_conversion_device_notify() {
    let env = litest_env_new();
    let uinput = create_simple_test_device(&env, "litest test device", &SIMPLE_MOUSE_EVENTS);
    let li = litest_create_context_in(&env);
    litest_restore_log_handler(&li); // use the default litest handler
    litest_path_add_devnode(&li, uinput.devnode());

    let (mut device_added, mut device_removed) = (0, 0);

    litest_dispatch(&li);
    libinput_suspend(&li);
    libinput_resume(&li);

    while let Some(event) = libinput_get_event(&li) {
        let type_ = libinput_event_get_type(&event);

        if type_ == LibinputEventType::DeviceAdded || type_ == LibinputEventType::DeviceRemoved {
            let dn = libinput_event_get_device_notify_event(&event).expect("device notify event");
            let base = libinput_event_device_notify_get_base_event(dn).expect("base event");
            litest_assert!(std::ptr::eq(&*event, base));

            if type_ == LibinputEventType::DeviceAdded {
                device_added += 1;
            } else if type_ == LibinputEventType::DeviceRemoved {
                device_removed += 1;
            }

            assert_not_event_of_kind(
                &li,
                &event,
                &[
                    Kind::Pointer,
                    Kind::Keyboard,
                    Kind::Touch,
                    Kind::Gesture,
                    Kind::TabletTool,
                    Kind::TabletPad,
                    Kind::Switch,
                ],
            );
        }

        libinput_event_destroy(event);
    }

    drop(uinput);

    litest_assert_int_gt!(device_added, 0);
    litest_assert_int_gt!(device_removed, 0);
}

#[test]
fn event_conversion_pointer() {
    litest_with_device(DeviceType::Mouse, |dev| {
        let li = &dev.libinput;
        let (mut motion, mut button) = (0, 0);

        // Queue at least two relative motion events as the first one may be absorbed by the pointer acceleration
        // filter.
        dev.event(EV_REL, REL_X, -1);
        dev.event(EV_REL, REL_Y, -1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        dev.event(EV_REL, REL_X, -1);
        dev.event(EV_REL, REL_Y, -1);
        dev.event(EV_KEY, BTN_LEFT, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_dispatch(li);

        while let Some(event) = libinput_get_event(li) {
            let type_ = libinput_event_get_type(&event);

            if type_ == LibinputEventType::PointerMotion
                || type_ == LibinputEventType::PointerButton
            {
                let p = libinput_event_get_pointer_event(&event).expect("pointer event");
                let base = libinput_event_pointer_get_base_event(p).expect("base event");
                litest_assert!(std::ptr::eq(&*event, base));

                if type_ == LibinputEventType::PointerMotion {
                    motion += 1;
                } else if type_ == LibinputEventType::PointerButton {
                    button += 1;
                }

                assert_not_event_of_kind(
                    li,
                    &event,
                    &[
                        Kind::DeviceNotify,
                        Kind::Keyboard,
                        Kind::Touch,
                        Kind::Gesture,
                        Kind::TabletTool,
                        Kind::TabletPad,
                        Kind::Switch,
                    ],
                );
            }
            libinput_event_destroy(event);
        }

        litest_assert_int_gt!(motion, 0);
        litest_assert_int_gt!(button, 0);
    });
}

#[test]
fn event_conversion_pointer_abs() {
    litest_with_device(DeviceType::XenVirtualPointer, |dev| {
        let li = &dev.libinput;
        let (mut motion, mut button) = (0, 0);

        dev.event(EV_ABS, ABS_X, 10);
        dev.event(EV_ABS, ABS_Y, 50);
        dev.event(EV_KEY, BTN_LEFT, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        dev.event(EV_ABS, ABS_X, 30);
        dev.event(EV_ABS, ABS_Y, 30);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_dispatch(li);

        while let Some(event) = libinput_get_event(li) {
            let type_ = libinput_event_get_type(&event);

            if type_ == LibinputEventType::PointerMotionAbsolute
                || type_ == LibinputEventType::PointerButton
            {
                let p = libinput_event_get_pointer_event(&event).expect("pointer event");
                let base = libinput_event_pointer_get_base_event(p).expect("base event");
                litest_assert!(std::ptr::eq(&*event, base));

                if type_ == LibinputEventType::PointerMotionAbsolute {
                    motion += 1;
                } else if type_ == LibinputEventType::PointerButton {
                    button += 1;
                }

                assert_not_event_of_kind(
                    li,
                    &event,
                    &[
                        Kind::DeviceNotify,
                        Kind::Keyboard,
                        Kind::Touch,
                        Kind::Gesture,
                        Kind::TabletTool,
                        Kind::TabletPad,
                        Kind::Switch,
                    ],
                );
            }
            libinput_event_destroy(event);
        }

        litest_assert_int_gt!(motion, 0);
        litest_assert_int_gt!(button, 0);
    });
}

#[test]
fn event_conversion_key() {
    litest_with_device(DeviceType::Keyboard, |dev| {
        let li = &dev.libinput;
        let mut key = 0;

        dev.event(EV_KEY, KEY_A, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        dev.event(EV_KEY, KEY_A, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_dispatch(li);

        while let Some(event) = libinput_get_event(li) {
            let type_ = libinput_event_get_type(&event);

            if type_ == LibinputEventType::KeyboardKey {
                let k = libinput_event_get_keyboard_event(&event).expect("keyboard event");
                let base = libinput_event_keyboard_get_base_event(k).expect("base event");
                litest_assert!(std::ptr::eq(&*event, base));

                key += 1;

                assert_not_event_of_kind(
                    li,
                    &event,
                    &[
                        Kind::DeviceNotify,
                        Kind::Pointer,
                        Kind::Touch,
                        Kind::Gesture,
                        Kind::TabletTool,
                        Kind::TabletPad,
                        Kind::Switch,
                    ],
                );
            }
            libinput_event_destroy(event);
        }

        litest_assert_int_gt!(key, 0);
    });
}

#[test]
fn event_conversion_touch() {
    litest_with_device(DeviceType::WacomIsdv4E6Finger, |dev| {
        let li = &dev.libinput;
        let mut touch = 0;

        litest_dispatch(li);

        dev.event(EV_KEY, BTN_TOOL_FINGER, 1);
        dev.event(EV_KEY, BTN_TOUCH, 1);
        dev.event(EV_ABS, ABS_X, 10);
        dev.event(EV_ABS, ABS_Y, 10);
        dev.event(EV_ABS, ABS_MT_SLOT, 0);
        dev.event(EV_ABS, ABS_MT_TRACKING_ID, 1);
        dev.event(EV_ABS, ABS_MT_POSITION_X, 10);
        dev.event(EV_ABS, ABS_MT_POSITION_Y, 10);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_dispatch(li);

        while let Some(event) = libinput_get_event(li) {
            let type_ = libinput_event_get_type(&event);

            if (type_ as u32) >= (LibinputEventType::TouchDown as u32)
                && (type_ as u32) <= (LibinputEventType::TouchFrame as u32)
            {
                let t = libinput_event_get_touch_event(&event).expect("touch event");
                let base = libinput_event_touch_get_base_event(t).expect("base event");
                litest_assert!(std::ptr::eq(&*event, base));

                touch += 1;

                assert_not_event_of_kind(
                    li,
                    &event,
                    &[
                        Kind::DeviceNotify,
                        Kind::Pointer,
                        Kind::Keyboard,
                        Kind::Gesture,
                        Kind::TabletTool,
                        Kind::TabletPad,
                        Kind::Switch,
                    ],
                );
            }
            libinput_event_destroy(event);
        }

        litest_assert_int_gt!(touch, 0);
    });
}

#[test]
fn event_conversion_gesture() {
    litest_with_device(DeviceType::Bcm5974, |dev| {
        let li = &dev.libinput;
        let mut gestures = 0;

        litest_dispatch(li);

        dev.touch_down(0, 70.0, 30.0);
        dev.touch_down(1, 30.0, 70.0);
        litest_timeout_gesture_hold(li);

        for i in 0..8 {
            let i = f64::from(i);
            dev.push_event_frame();
            dev.touch_move(0, 70.0 - i * 5.0, 30.0 + i * 5.0);
            dev.touch_move(1, 30.0 + i * 5.0, 70.0 - i * 5.0);
            dev.pop_event_frame();
            litest_dispatch(li);
        }

        while let Some(event) = libinput_get_event(li) {
            let type_ = libinput_event_get_type(&event);

            if (type_ as u32) >= (LibinputEventType::GestureSwipeBegin as u32)
                && (type_ as u32) <= (LibinputEventType::GestureHoldEnd as u32)
            {
                let g = libinput_event_get_gesture_event(&event).expect("gesture event");
                let base = libinput_event_gesture_get_base_event(g).expect("base event");
                litest_assert!(std::ptr::eq(&*event, base));

                gestures += 1;

                assert_not_event_of_kind(
                    li,
                    &event,
                    &[
                        Kind::DeviceNotify,
                        Kind::Pointer,
                        Kind::Keyboard,
                        Kind::Touch,
                        Kind::TabletPad,
                        Kind::Switch,
                    ],
                );
            }
            libinput_event_destroy(event);
        }

        litest_assert_int_gt!(gestures, 0);
    });
}

#[test]
fn event_conversion_tablet() {
    litest_with_device(DeviceType::WacomCintiq12wxPen, |dev| {
        let li = &dev.libinput;
        let mut events = 0;
        let axes = [AxisReplacement {
            evcode: ABS_DISTANCE,
            value: 10.0,
        }];

        dev.tablet_proximity_in(50.0, 50.0, Some(&axes));
        dev.tablet_motion(60.0, 50.0, Some(&axes));
        dev.button_click(BTN_STYLUS, true);
        dev.button_click(BTN_STYLUS, false);

        litest_dispatch(li);

        while let Some(event) = libinput_get_event(li) {
            let type_ = libinput_event_get_type(&event);

            if (type_ as u32) >= (LibinputEventType::TabletToolAxis as u32)
                && (type_ as u32) <= (LibinputEventType::TabletToolButton as u32)
            {
                let t = libinput_event_get_tablet_tool_event(&event).expect("tablet tool event");
                let base = libinput_event_tablet_tool_get_base_event(t).expect("base event");
                litest_assert!(std::ptr::eq(&*event, base));

                events += 1;

                assert_not_event_of_kind(
                    li,
                    &event,
                    &[
                        Kind::DeviceNotify,
                        Kind::Pointer,
                        Kind::Keyboard,
                        Kind::Touch,
                        Kind::TabletPad,
                        Kind::Switch,
                    ],
                );
            }
            libinput_event_destroy(event);
        }

        litest_assert_int_gt!(events, 0);
    });
}

#[test]
fn event_conversion_tablet_pad() {
    litest_with_device(DeviceType::WacomIntuos5Pad, |dev| {
        let li = &dev.libinput;
        let mut events = 0;

        dev.button_click(BTN_0, true);
        dev.pad_ring_start(10.0);
        dev.pad_ring_end();

        litest_dispatch(li);

        while let Some(event) = libinput_get_event(li) {
            let type_ = libinput_event_get_type(&event);

            if (type_ as u32) >= (LibinputEventType::TabletPadButton as u32)
                && (type_ as u32) <= (LibinputEventType::TabletPadStrip as u32)
            {
                let p = libinput_event_get_tablet_pad_event(&event).expect("tablet pad event");
                let base = libinput_event_tablet_pad_get_base_event(p).expect("base event");
                litest_assert!(std::ptr::eq(&*event, base));

                events += 1;

                assert_not_event_of_kind(
                    li,
                    &event,
                    &[
                        Kind::DeviceNotify,
                        Kind::Pointer,
                        Kind::Keyboard,
                        Kind::Touch,
                        Kind::TabletTool,
                        Kind::Switch,
                    ],
                );
            }
            libinput_event_destroy(event);
        }

        litest_assert_int_gt!(events, 0);
    });
}

fn event_conversion_switch_body(dev: &LitestDevice) {
    let li = &dev.libinput;
    let mut sw = 0;

    dev.switch_action(LibinputSwitch::Lid, LibinputSwitchState::On);
    dev.switch_action(LibinputSwitch::Lid, LibinputSwitchState::Off);
    dev.switch_action(LibinputSwitch::KeypadSlide, LibinputSwitchState::On);
    dev.switch_action(LibinputSwitch::KeypadSlide, LibinputSwitchState::Off);
    litest_dispatch(li);

    while let Some(event) = libinput_get_event(li) {
        let type_ = libinput_event_get_type(&event);

        if type_ == LibinputEventType::SwitchToggle {
            let s = libinput_event_get_switch_event(&event).expect("switch event");
            let base = libinput_event_switch_get_base_event(s).expect("base event");
            litest_assert!(std::ptr::eq(&*event, base));

            sw += 1;

            assert_not_event_of_kind(
                li,
                &event,
                &[
                    Kind::DeviceNotify,
                    Kind::Keyboard,
                    Kind::Pointer,
                    Kind::Touch,
                    Kind::Gesture,
                    Kind::TabletTool,
                    Kind::TabletPad,
                ],
            );
        }
        libinput_event_destroy(event);
    }

    litest_assert_int_gt!(sw, 0);
}

#[test]
fn event_conversion_switch() {
    litest_with_device(DeviceType::LidSwitch, event_conversion_switch_body);
    litest_with_device(DeviceType::KeypadSlideSwitch, event_conversion_switch_body);
}

#[test]
fn context_ref_counting() {
    // These tests rely on valgrind to detect memory leak and use after free errors.

    let li = libinput_path_create_context(Rc::new(SimpleInterface), None).expect("context");
    let weak = libinput_unref(li);
    litest_assert!(!weak.valid());

    let li = libinput_path_create_context(Rc::new(SimpleInterface), None).expect("context");
    let li2 = libinput_ref(&li);
    litest_assert!(li2 == li);
    let weak = libinput_unref(li2);
    litest_assert!(weak.valid());
    litest_assert!(weak == li);
    let weak = libinput_unref(li);
    litest_assert!(!weak.valid());
}

#[test]
fn config_status_string() {
    let strs = [
        libinput_config_status_to_str(LibinputConfigStatus::Success),
        libinput_config_status_to_str(LibinputConfigStatus::Unsupported),
        libinput_config_status_to_str(LibinputConfigStatus::Invalid),
    ];

    for i in 0..strs.len() - 1 {
        for j in i + 1..strs.len() {
            litest_assert_str_ne!(strs[i], strs[j]);
        }
    }

    // PORT: INVALID + 1 and SUCCESS - 1 are not variants of the Rust enum, so they go through the raw-integer entry
    // PORT: point, which returns None for NULL. SUCCESS - 1 wraps like the unsigned C enum.
    let invalid = libinput_config_status_to_str_raw(LibinputConfigStatus::Invalid as u32 + 1);
    litest_assert!(invalid.is_none());
    let invalid =
        libinput_config_status_to_str_raw((LibinputConfigStatus::Success as u32).wrapping_sub(1));
    litest_assert!(invalid.is_none());
}

/// The `leak_interface` of test-misc.c: the fd of the test device is handed out for every open and never closed.
struct LeakInterface {
    fd: RawFd,
}

impl LibinputInterface for LeakInterface {
    fn open_restricted(&self, _path: &str, _flags: i32) -> RawFd {
        self.fd
    }

    fn close_restricted(&self, _fd: RawFd) {
        // noop
    }
}

#[test]
fn fd_no_event_leak() {
    let env = litest_env_new();
    let uinput = create_simple_test_device(&env, "litest test device", &SIMPLE_MOUSE_EVENTS);
    let path = uinput.devnode().to_owned();

    let fd = uinput.sim.open().expect("open the device");

    let li = litest_create_path_context(
        &env,
        Some(Rc::new(LeakInterface { fd: fd.as_raw_fd() })),
        None,
    );
    litest_restore_log_handler(&li); // use the default litest handler

    // Add the device, trigger an event, then remove it again. Without it, we get a SYN_DROPPED immediately and no
    // events.
    let device = litest_path_add_devnode_in(&env, &li, &path);
    uinput.write_event(EV_REL, REL_X, 1);
    uinput.write_event(EV_SYN, SYN_REPORT, 0);
    libinput_path_remove_device(&device);
    litest_dispatch(&li);
    litest_drain_events(&li);

    // Device is removed, but fd is still open. Queue an event, add a new device with the same fd, the queued event must
    // be discarded by libinput
    uinput.write_event(EV_REL, REL_Y, 1);
    uinput.write_event(EV_SYN, SYN_REPORT, 0);
    litest_dispatch(&li);

    litest_path_add_devnode_in(&env, &li, &path);
    litest_dispatch(&li);
    let event = libinput_get_event(&li).expect("event");
    litest_assert_event_type(&event, LibinputEventType::DeviceAdded);
    libinput_event_destroy(event);

    litest_assert_empty_queue(&li);

    drop(fd);
    drop(li);
    drop(uinput);
}

#[test]
fn timer_offset_bug_warning() {
    litest_with_device(DeviceType::SynapticsTouchpad, |dev| {
        let li = &dev.libinput;
        let warning_triggered = Rc::new(Cell::new(0));

        litest_enable_tap(&dev.libinput_device());
        litest_drain_events(li);

        dev.touch_down(0, 50.0, 50.0);
        dev.touch_up(0);

        litest_timeout_no_context(300); // litest_timeout_tap(NULL)

        let counter = warning_triggered.clone();
        libinput_log_set_handler(
            li,
            Some(Rc::new(
                move |_li: &Libinput, priority: LibinputLogPriority, msg: &str| {
                    if priority == LibinputLogPriority::Error
                        && msg.contains("scheduled expiry is in the past")
                    {
                        counter.set(counter.get() + 1);
                    }
                },
            )),
        );
        litest_dispatch(li);

        // triggered for touch down and touch up
        litest_assert_int_eq!(warning_triggered.get(), 2);
        litest_restore_log_handler(li);
    });
}

#[test]
fn timer_delay_bug_warning() {
    litest_with_device(DeviceType::Mouse, |dev| {
        let li = &dev.libinput;
        let warning_triggered = Rc::new(Cell::new(0));

        litest_drain_events(li);

        let counter = warning_triggered.clone();
        libinput_log_set_handler(
            li,
            Some(Rc::new(
                move |_li: &Libinput, priority: LibinputLogPriority, msg: &str| {
                    if priority == LibinputLogPriority::Error
                        && msg.contains("event processing lagging behind by")
                    {
                        counter.set(counter.get() + 1);
                    }
                },
            )),
        );

        for _ in 0..20 {
            dev.event(EV_REL, REL_X, -1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            msleep(21);
            litest_dispatch(li);
        }

        litest_assert_int_ge!(warning_triggered.get(), 1);
        litest_restore_log_handler(li);
    });
}

#[test]
fn timer_flush() {
    let li = litest_create_context();

    let touchpad = litest_add_device(&li, DeviceType::SynapticsTouchpad);
    litest_enable_tap(&touchpad.libinput_device());
    litest_dispatch(&li);
    let keyboard = litest_add_device(&li, DeviceType::Keyboard);
    litest_dispatch(&li);
    litest_drain_events(&li);

    // make sure tapping works
    touchpad.touch_down(0, 50.0, 50.0);
    touchpad.touch_up(0);
    litest_timeout_tap(&li);

    litest_assert_button_event(&li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
    litest_assert_button_event(&li, u32::from(BTN_LEFT), LibinputButtonState::Released);
    litest_assert_empty_queue(&li);

    // make sure dwt-tap is ignored
    keyboard.keyboard_key(KEY_A, true);
    keyboard.keyboard_key(KEY_A, false);
    litest_dispatch(&li);
    touchpad.touch_down(0, 50.0, 50.0);
    touchpad.touch_up(0);
    litest_timeout_tap(&li);
    litest_assert_only_typed_events(&li, LibinputEventType::KeyboardKey);

    // Ignore 'timer offset negative' warnings
    litest_disable_log_handler(&li);

    // now mess with the timing
    //  - send a key event
    //  - expire dwt
    //  - send a tap
    // and then call litest_dispatch(). libinput should notice that the tap event came in after the timeout and thus
    // acknowledge the tap.
    keyboard.keyboard_key(KEY_A, true);
    keyboard.keyboard_key(KEY_A, false);
    litest_timeout_dwt_long(&li);
    touchpad.touch_down(0, 50.0, 50.0);
    touchpad.touch_up(0);
    litest_timeout_tap(&li);
    litest_restore_log_handler(&li);

    litest_assert_key_event(&li, u32::from(KEY_A), LibinputKeyState::Pressed);
    litest_assert_key_event(&li, u32::from(KEY_A), LibinputKeyState::Released);
    litest_assert_button_event(&li, u32::from(BTN_LEFT), LibinputButtonState::Pressed);
    litest_assert_button_event(&li, u32::from(BTN_LEFT), LibinputButtonState::Released);
}

#[test]
fn udev_absinfo_override() {
    litest_with_device(DeviceType::AbsinfoOverride, |dev| {
        let evdev = dev.desc.borrow();

        let ud = libinput_device_get_udev_device(&dev.libinput_device()).expect("udev device");

        // Custom checks for this special litest device only
        let (mut found_x, mut found_y, mut found_mt_x, mut found_mt_y) =
            (false, false, false, false);
        for (key, value) in ud.properties() {
            match key.as_str() {
                "EVDEV_ABS_00" => {
                    found_x = true;
                    litest_assert!(value == "1:1000:100:10");
                }
                "EVDEV_ABS_01" => {
                    found_y = true;
                    litest_assert!(value == "2:2000:200:20");
                }
                "EVDEV_ABS_35" => {
                    found_mt_x = true;
                    litest_assert!(value == "3:3000:300:30");
                }
                "EVDEV_ABS_36" => {
                    found_mt_y = true;
                    litest_assert!(value == "4:4000:400:40");
                }
                _ => {}
            }
        }
        drop(ud);

        litest_assert!(found_x);
        litest_assert!(found_y);
        litest_assert!(found_mt_x);
        litest_assert!(found_mt_y);

        for (code, minimum, maximum, resolution) in [
            (ABS_X, 1, 1000, 100),
            (ABS_Y, 2, 2000, 200),
            (ABS_MT_POSITION_X, 3, 3000, 300),
            (ABS_MT_POSITION_Y, 4, 4000, 400),
        ] {
            let abs = evdev.get_abs_info(code).expect("axis");
            litest_assert_int_eq!(abs.minimum, minimum);
            litest_assert_int_eq!(abs.maximum, maximum);
            litest_assert_int_eq!(abs.resolution, resolution);
            // if everything goes well, we override the fuzz to 0
            litest_assert_int_eq!(abs.fuzz, 0);
        }
    });
}

/// HyperTK test, no upstream counterpart: `libinput_event_to_str` (src/util-libinput.c) prints every kind of event the
/// harness can produce, and hides the key codes when asked to.
#[test]
fn event_to_str_prints_all_event_kinds() {
    use hypertk_libinput::util_libinput::{LibinputPrintOptions, libinput_event_to_str};

    let mut printed: Vec<(LibinputEventType, String)> = Vec::new();
    let mut collect = |li: &Libinput| {
        while let Some(event) = libinput_get_event(li) {
            printed.push((
                libinput_event_get_type(&event),
                libinput_event_to_str(&event, 0, None),
            ));
            // the same event with the key codes hidden and the start time set
            let opts = LibinputPrintOptions {
                show_keycodes: false,
                start_time: 1,
                screen_width: 1920,
                screen_height: 1080,
            };
            let hidden = libinput_event_to_str(&event, 3, Some(&opts));
            if libinput_event_get_type(&event) == LibinputEventType::KeyboardKey {
                litest_assert!(hidden.contains("***"));
                litest_assert!(hidden.contains(" (-1) "));
            }
        }
    };

    litest_with_device(DeviceType::Mouse, |dev| {
        let li = &dev.libinput;
        dev.event(EV_REL, REL_X, 3);
        dev.event(EV_REL, REL_Y, -2);
        dev.event(EV_KEY, BTN_LEFT, 1);
        dev.event(EV_REL, REL_WHEEL, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        collect(li);
    });
    litest_with_device(DeviceType::Keyboard, |dev| {
        let li = &dev.libinput;
        dev.keyboard_key(KEY_Q, true);
        dev.keyboard_key(KEY_Q, false);
        litest_dispatch(li);
        collect(li);
    });
    litest_with_device(DeviceType::WacomCintiq12wxPen, |dev| {
        let li = &dev.libinput;
        let axes = [AxisReplacement {
            evcode: ABS_DISTANCE,
            value: 10.0,
        }];
        dev.tablet_proximity_in(50.0, 50.0, Some(&axes));
        dev.tablet_motion(60.0, 50.0, Some(&axes));
        dev.button_click(BTN_STYLUS, true);
        dev.button_click(BTN_STYLUS, false);
        dev.tablet_proximity_out();
        litest_dispatch(li);
        collect(li);
    });
    litest_with_device(DeviceType::WacomIntuos5Pad, |dev| {
        let li = &dev.libinput;
        dev.button_click(BTN_0, true);
        dev.pad_ring_start(10.0);
        dev.pad_ring_end();
        litest_dispatch(li);
        collect(li);
    });
    litest_with_device(DeviceType::LidSwitch, |dev| {
        let li = &dev.libinput;
        dev.switch_action(LibinputSwitch::Lid, LibinputSwitchState::On);
        litest_dispatch(li);
        collect(li);
    });
    litest_with_device(DeviceType::WacomIsdv4E6Finger, |dev| {
        let li = &dev.libinput;
        dev.touch_down(0, 50.0, 50.0);
        dev.touch_up(0);
        litest_dispatch(li);
        collect(li);
    });

    let has = |type_: LibinputEventType, needle: &str| {
        printed
            .iter()
            .any(|(t, s)| *t == type_ && s.contains(needle))
    };
    litest_assert!(has(LibinputEventType::DeviceAdded, "DEVICE_ADDED"));
    litest_assert!(has(LibinputEventType::PointerMotion, "POINTER_MOTION"));
    litest_assert!(has(
        LibinputEventType::PointerButton,
        "BTN_LEFT (272) pressed"
    ));
    litest_assert!(has(LibinputEventType::PointerScrollWheel, "(wheel)"));
    litest_assert!(has(LibinputEventType::KeyboardKey, "KEY_Q (16) pressed"));
    litest_assert!(has(LibinputEventType::TabletToolProximity, "proximity-in"));
    litest_assert!(has(LibinputEventType::TabletToolProximity, "proximity-out"));
    litest_assert!(has(LibinputEventType::TabletToolButton, "BTN_STYLUS"));
    litest_assert!(has(LibinputEventType::TabletPadButton, "pressed (mode 0)"));
    litest_assert!(has(LibinputEventType::TabletPadRing, "position"));
    litest_assert!(has(LibinputEventType::SwitchToggle, "switch lid state 1"));
    litest_assert!(has(LibinputEventType::TouchDown, "mm)"));
    litest_assert!(has(LibinputEventType::TouchFrame, "TOUCH_FRAME"));
}
