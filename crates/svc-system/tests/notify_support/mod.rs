//! HyperTK, no upstream counterpart: helpers of the svc-system-notify tests.
//!
//! The code under test runs on an `EventLoop` in the test; fake services
//! and clients are zbus connections; every wait is bounded (20 s).

#![allow(dead_code)]

use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;
use std::time::Duration;

use hypertk_core::{EventLoop, sleep};
use hypertk_dbus::testing::PrivateBus;

/// Runs `future` on the loop, failing after 20 s.
pub fn run<F: Future>(event_loop: &EventLoop, future: F) -> F::Output {
    hypertk_core::log::init_for_tests();
    let bounded = futures_lite::future::or(async { Some(future.await) }, async {
        sleep(Duration::from_secs(20)).await;
        None
    });
    event_loop
        .block_on(bounded)
        .unwrap()
        .expect("the test timed out")
}

/// Waits until `done` is true.
pub async fn until(done: impl Fn() -> bool) {
    while !done() {
        sleep(Duration::from_millis(5)).await;
    }
}

/// A list and a callback that appends clones of what it is called with.
pub fn record<T: Clone + 'static>() -> (Rc<RefCell<Vec<T>>>, impl FnMut(&T) + 'static) {
    let list = Rc::new(RefCell::new(Vec::new()));
    let sink = list.clone();
    (list, move |value: &T| sink.borrow_mut().push(value.clone()))
}

/// A 2x1 RGBA PNG: one opaque red pixel and one opaque green pixel. Made
/// with a PNG encoder (zlib and CRC-32 of the PNG specification), not with
/// the code under test.
pub const PNG_RED_GREEN: [u8; 71] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0xf4, 0x22, 0x7f,
    0x8a, 0x00, 0x00, 0x00, 0x0e, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
    0x1f, 0x04, 0x01, 0x10, 0xf8, 0x03, 0xfd, 0x4e, 0x95, 0xc1, 0x6f, 0x00, 0x00, 0x00, 0x00, 0x49,
    0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

/// A connection for a fake service: method calls time out after a second,
/// so that [`ready`] can try again.
pub fn fake_connection(daemon: &PrivateBus) -> zbus::blocking::Connection {
    zbus::blocking::connection::Builder::address(daemon.address())
        .expect("the daemon's address")
        .method_timeout(Duration::from_secs(1))
        .build()
        .expect("a connection to the daemon")
}

/// Waits until the connection's object server answers. A call that reaches
/// the connection before zbus's dispatching task runs for the first time is
/// lost, and `at` returns before that, so a fake that serves objects is
/// asked once (`org.freedesktop.DBus.Peer.Ping` to itself) before the code
/// under test calls it.
pub fn ready(connection: &zbus::blocking::Connection) {
    let own_name = connection.unique_name().expect("a unique name").to_string();
    for _ in 0..20 {
        let ping = connection.call_method(
            Some(own_name.as_str()),
            "/",
            Some("org.freedesktop.DBus.Peer"),
            "Ping",
            &(),
        );
        if ping.is_ok() {
            return;
        }
    }
    panic!("the fake service does not answer");
}
