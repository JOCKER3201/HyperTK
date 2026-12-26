// Ported from libinput 1.31.3 (MIT):
//   test/test-misc.c (context, user data, timers), test/test-log.c (log handler and priority)
// See LICENSES/libinput-MIT.txt.
//
// PORT: only the parts that need no input device; the rest moves to the test-harness unit.

use hypertk_libinput::libinput::*;
use hypertk_libinput::libinput_private::{Libinput, LogHandler};
use hypertk_libinput::path_seat::{libinput_path_add_device, libinput_path_create_context};
use hypertk_libinput::timer::{
    libinput_now, libinput_timer_cancel, libinput_timer_destroy, libinput_timer_init,
    libinput_timer_set,
};
use hypertk_libinput::util_time::{usec_add, usec_from_millis};
use std::cell::{Cell, RefCell};
use std::os::fd::RawFd;
use std::rc::Rc;

struct NoOpen;

impl LibinputInterface for NoOpen {
    fn open_restricted(&self, _path: &str, _flags: i32) -> RawFd {
        -19
    }
    fn close_restricted(&self, _fd: RawFd) {}
}

fn context() -> hyperwm_utils::memory::Sp<Libinput> {
    libinput_path_create_context(Rc::new(NoOpen), None).expect("context")
}

#[test]
fn context_create_and_destroy() {
    let li = context();
    assert!(libinput_get_fd(&li) >= 0);
    assert_eq!(libinput_dispatch(&li), 0);
    assert!(libinput_get_event(&li).is_none());
    assert_eq!(libinput_next_event_type(&li), LibinputEventType::None);
    let weak = libinput_unref(li);
    assert!(!weak.valid());
}

#[test]
fn context_ref_counting_basic() {
    let li = context();
    let li2 = libinput_ref(&li);
    let weak = libinput_unref(li);
    assert!(weak.valid());
    drop(li2);
    assert!(!weak.valid());
}

#[test]
fn context_user_data() {
    let li = context();
    assert!(libinput_get_user_data(&li).is_none());
    libinput_set_user_data(&li, Some(Rc::new(42u32)));
    let d = libinput_get_user_data(&li).unwrap();
    assert_eq!(d.downcast_ref::<u32>(), Some(&42));
}

#[test]
fn context_log_default_priority() {
    let li = context();
    assert_eq!(libinput_log_get_priority(&li), LibinputLogPriority::Error);
}

#[test]
fn context_log_handler_invoked() {
    let li = context();
    let messages = Rc::new(RefCell::new(Vec::<(LibinputLogPriority, String)>::new()));
    let m = messages.clone();
    let handler: LogHandler = Rc::new(move |_li, p, msg| m.borrow_mut().push((p, msg.to_owned())));
    libinput_log_set_handler(&li, Some(handler));
    libinput_log_set_priority(&li, LibinputLogPriority::Debug);
    // An invalid path logs a client bug.
    let dev = libinput_path_add_device(&li, "/does/not/exist");
    assert!(!dev.valid());
    assert!(
        messages
            .borrow()
            .iter()
            .any(|(p, msg)| *p == LibinputLogPriority::Error && msg.starts_with("client bug: "))
    );
}

#[test]
fn log_handler_null() {
    let li = context();
    libinput_log_set_handler(&li, None);
    libinput_log_set_priority(&li, LibinputLogPriority::Debug);
    let dev = libinput_path_add_device(&li, "/does/not/exist");
    assert!(!dev.valid());
}

#[test]
fn timer_fires_on_dispatch() {
    let li = context();
    let fired = Rc::new(Cell::new(0));
    let f = fired.clone();
    let timer = libinput_timer_init(&li, "test", Rc::new(move |_now| f.set(f.get() + 1)));
    libinput_timer_set(&timer, usec_add(libinput_now(&li), usec_from_millis(5)));
    assert_eq!(libinput_dispatch(&li), 0);
    assert_eq!(fired.get(), 0);
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert_eq!(libinput_dispatch(&li), 0);
    assert_eq!(fired.get(), 1);
    // Fired timers are disarmed
    std::thread::sleep(std::time::Duration::from_millis(10));
    assert_eq!(libinput_dispatch(&li), 0);
    assert_eq!(fired.get(), 1);
    libinput_timer_destroy(&timer);
}

#[test]
fn timer_cancel() {
    let li = context();
    let fired = Rc::new(Cell::new(0));
    let f = fired.clone();
    let timer = libinput_timer_init(&li, "test", Rc::new(move |_now| f.set(f.get() + 1)));
    libinput_timer_set(&timer, usec_add(libinput_now(&li), usec_from_millis(5)));
    libinput_timer_cancel(&timer);
    std::thread::sleep(std::time::Duration::from_millis(15));
    assert_eq!(libinput_dispatch(&li), 0);
    assert_eq!(fired.get(), 0);
    libinput_timer_destroy(&timer);
}

#[test]
fn timer_rearm_from_callback_and_order() {
    let li = context();
    let order = Rc::new(RefCell::new(Vec::new()));
    let o1 = order.clone();
    let o2 = order.clone();
    let t1 = libinput_timer_init(&li, "t1", Rc::new(move |_| o1.borrow_mut().push(1)));
    let t2 = libinput_timer_init(&li, "t2", Rc::new(move |_| o2.borrow_mut().push(2)));
    let now = libinput_now(&li);
    libinput_timer_set(&t2, usec_add(now, usec_from_millis(2)));
    libinput_timer_set(&t1, usec_add(now, usec_from_millis(4)));
    std::thread::sleep(std::time::Duration::from_millis(15));
    assert_eq!(libinput_dispatch(&li), 0);
    let mut got = order.borrow().clone();
    got.sort();
    assert_eq!(got, vec![1, 2]);
    libinput_timer_destroy(&t1);
    libinput_timer_destroy(&t2);
}

#[test]
fn config_status_to_str() {
    assert_eq!(
        libinput_config_status_to_str(LibinputConfigStatus::Success),
        "Success"
    );
    assert_eq!(
        libinput_config_status_to_str(LibinputConfigStatus::Unsupported),
        "Unsupported configuration option"
    );
    assert_eq!(
        libinput_config_status_to_str(LibinputConfigStatus::Invalid),
        "Invalid argument range"
    );
}
