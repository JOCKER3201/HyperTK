//! HyperTK, no upstream counterpart: helpers of the power services' tests
//! (`tests/power_*.rs`): bounded waits on an `EventLoop`, recorders for
//! callbacks, and a call log shared with fake services.
//!
//! The fakes are `zbus::blocking` connections on a private `dbus-daemon`
//! (`hypertk_dbus::testing::PrivateBus`); a second private daemon stands in
//! for the system bus. Expectations come from the interface documentation
//! named in each test file, never from the code under test.

#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hypertk_core::{EventLoop, sleep};
use hypertk_dbus::zvariant::Value;

/// Runs `future` on the loop, failing after 20 s.
pub fn run<F: Future>(event_loop: &EventLoop, future: F) -> F::Output {
    let bounded = futures_lite::future::or(async { Some(future.await) }, async {
        sleep(Duration::from_secs(20)).await;
        None
    });
    event_loop
        .block_on(bounded)
        .unwrap()
        .expect("the test timed out")
}

/// Waits until `done` is true (the surrounding `run` bounds the wait).
pub async fn until(done: impl Fn() -> bool) {
    while !done() {
        sleep(Duration::from_millis(5)).await;
    }
}

/// A callback that appends every value to the returned list.
pub fn record<T: Clone + 'static>() -> (Rc<RefCell<Vec<T>>>, impl FnMut(&T) + 'static) {
    let list = Rc::new(RefCell::new(Vec::new()));
    let sink = list.clone();
    (list, move |value: &T| sink.borrow_mut().push(value.clone()))
}

/// The calls a fake service received, as text, in order.
#[derive(Clone, Default)]
pub struct CallLog(Arc<Mutex<Vec<String>>>);

impl CallLog {
    pub fn push(&self, call: impl Into<String>) {
        self.0.lock().unwrap().push(call.into());
    }

    pub fn all(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }

    pub fn contains(&self, call: &str) -> bool {
        self.0.lock().unwrap().iter().any(|entry| entry == call)
    }

    pub fn count(&self, call: &str) -> usize {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| entry.as_str() == call)
            .count()
    }
}

/// Emits `PropertiesChanged` for `interface` from a fake service's
/// connection (the service's getters already return the new values).
pub fn announce(
    connection: &zbus::blocking::Connection,
    path: &str,
    interface: &str,
    changed: Vec<(&str, Value<'_>)>,
) {
    let changed: HashMap<&str, Value<'_>> = changed.into_iter().collect();
    connection
        .emit_signal(
            None::<&str>,
            path,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            &(interface, changed, Vec::<&str>::new()),
        )
        .unwrap();
}

pub fn owner_of(connection: &zbus::blocking::Connection) -> String {
    connection.unique_name().expect("unique name").to_string()
}
