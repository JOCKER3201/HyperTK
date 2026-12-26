//! HyperTK, no upstream counterpart: helpers of the `hypertk-svc-network`
//! tests: bounded waits on an `EventLoop`, callback recorders, and the fake
//! NetworkManager (`fake_nm`).

#![allow(dead_code)]

pub mod fake_nm;

use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;
use std::time::Duration;

use hypertk_core::{EventLoop, sleep};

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

/// Lets the loop work for `duration` (messages in flight arrive).
pub async fn settle(duration: Duration) {
    sleep(duration).await;
}

/// A callback that appends every value to the returned list.
pub fn record<T: Clone + 'static>() -> (Rc<RefCell<Vec<T>>>, impl FnMut(&T) + 'static) {
    let list = Rc::new(RefCell::new(Vec::new()));
    let sink = list.clone();
    (list, move |value: &T| sink.borrow_mut().push(value.clone()))
}
