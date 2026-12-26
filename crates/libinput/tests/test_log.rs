// Ported from libinput 1.31.3 (MIT):
//   test/test-log.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `litest_add_deviceless` and `litest_add_no_device` tests build their own contexts. The static counters of the C
// PORT: file are `Cell`s captured by the log handler closure; a test runs on one thread.
// PORT: a log handler of the Rust API gets the formatted message, not a format string and a `va_list`, so the checks
// PORT: that upstream makes on the format string (`litest_assert_notnull(format)`, `is outside expected range`) are made
// PORT: on the message. `litest_assert_notnull(format)` cannot fail in Rust (a `&str` is never NULL), so the handler
// PORT: asserts that the message is not empty instead.
// PORT: log_handler_invoked, log_handler_NULL and log_priority add a path that is no input device: upstream passes
// PORT: "/tmp" and, in log_priority, the real "/dev/input/event0". The tests never touch a real device or /tmp, so the
// PORT: first is a directory under the target directory of the test run (a path that exists and is no device node), the
// PORT: second a device node of the fixture tree; libinput logs for both as it does for the originals.

#![allow(non_snake_case)]

mod support;

use hypertk_evdev::*;
use hypertk_libinput::libinput::*;
use hypertk_libinput::libinput_private::{Libinput, LogHandler};
use hypertk_libinput::path_seat::{libinput_path_add_device, libinput_path_create_context};
use std::cell::Cell;
use std::os::fd::RawFd;
use std::rc::Rc;
use support::*;

/// The `simple_interface` of test-log.c.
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

/// The path that stands for upstream's "/tmp": it exists and is no device node.
const NOT_A_DEVICE: &str = env!("CARGO_TARGET_TMPDIR");

/// `simple_log_handler`: counts the calls and checks the context it is called for.
fn simple_log_handler(called: &Rc<Cell<i32>>, context: &Rc<Cell<Option<usize>>>) -> LogHandler {
    let called = called.clone();
    let context = context.clone();
    Rc::new(
        move |libinput: &Libinput, _priority: LibinputLogPriority, msg: &str| {
            called.set(called.get() + 1);
            if let Some(expected) = context.get() {
                litest_assert_int_eq!(libinput as *const Libinput as usize, expected);
            }
            litest_assert!(!msg.is_empty());
        },
    )
}

#[test]
fn log_default_priority() {
    let li = libinput_path_create_context(Rc::new(SimpleInterface), None).expect("context");
    let pri = libinput_log_get_priority(&li);

    litest_assert_enum_eq!(pri, LibinputLogPriority::Error);
}

#[test]
fn log_handler_invoked() {
    let log_handler_called = Rc::new(Cell::new(0));
    let log_handler_context = Rc::new(Cell::new(None));

    let li = litest_create_context();

    libinput_log_set_priority(&li, LibinputLogPriority::Debug);
    libinput_log_set_handler(
        &li,
        Some(simple_log_handler(
            &log_handler_called,
            &log_handler_context,
        )),
    );
    log_handler_context.set(Some(&*li as *const Libinput as usize));

    libinput_path_add_device(&li, NOT_A_DEVICE);

    litest_assert_int_gt!(log_handler_called.get(), 0);

    log_handler_context.set(None);
    log_handler_called.set(0);
}

#[test]
fn log_handler_NULL() {
    let log_handler_called = Rc::new(Cell::new(0));

    let li = litest_create_context();
    libinput_log_set_priority(&li, LibinputLogPriority::Debug);
    libinput_log_set_handler(&li, None);

    libinput_path_add_device(&li, NOT_A_DEVICE);

    litest_assert_int_eq!(log_handler_called.get(), 0);

    log_handler_called.set(0);
}

#[test]
fn log_priority() {
    let log_handler_called = Rc::new(Cell::new(0));
    let log_handler_context = Rc::new(Cell::new(None));

    let li = litest_create_context();
    // The stand-in for /dev/input/event0: a device of the fixture tree (it prints *something* for each device)
    let uinput = litest_create_uinput_device(
        &li.env,
        "litest test device",
        None,
        &[(EV_REL, REL_X), (EV_REL, REL_Y), (EV_KEY, BTN_LEFT)],
    );

    libinput_log_set_priority(&li, LibinputLogPriority::Error);
    libinput_log_set_handler(
        &li,
        Some(simple_log_handler(
            &log_handler_called,
            &log_handler_context,
        )),
    );
    log_handler_context.set(Some(&*li as *const Libinput as usize));

    libinput_path_add_device(&li, NOT_A_DEVICE);

    litest_assert_int_eq!(log_handler_called.get(), 1);

    libinput_log_set_priority(&li, LibinputLogPriority::Info);
    // event0 exists on any box we care to run the test suite on and we currently prints *something* for each device
    litest_path_add_devnode(&li, uinput.devnode());
    litest_assert_int_gt!(log_handler_called.get(), 1);

    log_handler_context.set(None);
    log_handler_called.set(0);
}

#[test]
fn log_axisrange_warning() {
    let params = Parameters::new().named_i32(
        "axis",
        &[litest_named_i32!(ABS_X), litest_named_i32!(ABS_Y)],
    );

    // mtdev clips to axis ranges
    let body = |dev: &LitestDevice, params: &TestParams| {
        let li = &dev.libinput;
        let axis = params.get_i32("axis") as u16;
        let axisrange_log_handler_called = Rc::new(Cell::new(0));

        dev.touch_down(0, 90.0, 100.0);
        litest_drain_events(li);

        libinput_log_set_priority(li, LibinputLogPriority::Info);
        let called = axisrange_log_handler_called.clone();
        libinput_log_set_handler(
            li,
            Some(Rc::new(
                move |_li: &Libinput, _priority: LibinputLogPriority, msg: &str| {
                    called.set(called.get() + 1);
                    litest_assert_str_in!("is outside expected range", msg);
                },
            )),
        );

        let maximum = dev.desc.borrow().get_abs_info(axis).expect("axis").maximum;

        for i in 0..100 {
            dev.event(EV_ABS, ABS_MT_POSITION_X + axis, maximum * 2 + i);
            dev.event(EV_ABS, axis, maximum * 2);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
        }

        // Expect only one message per 5 min
        litest_assert_int_eq!(axisrange_log_handler_called.get(), 1);

        libinput_log_set_priority(li, LibinputLogPriority::Error);
        litest_restore_log_handler(li);
    };

    litest_for_each_device_params(LITEST_TOUCH, LITEST_PROTOCOL_A, &params, body);
    litest_for_each_device_params(LITEST_TOUCHPAD, LITEST_ANY, &params, body);
}
