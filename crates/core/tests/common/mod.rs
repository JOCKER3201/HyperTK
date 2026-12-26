//! HyperTK, no upstream counterpart: helpers shared by the tests of the loop.

#![allow(dead_code)]

use std::time::Duration;

use hypertk_core::{EventLoop, Timer};

/// A timer that fails the test instead of letting it hang; keep it alive for
/// the length of the test.
pub fn watchdog(event_loop: &EventLoop) -> Timer {
    let timer = Timer::new(event_loop, || panic!("the test timed out")).unwrap();
    timer.start(Duration::from_secs(20));
    timer
}

/// Iterates the loop until `done` returns true.
pub fn dispatch_until(event_loop: &EventLoop, done: impl Fn() -> bool) {
    while !done() {
        event_loop
            .dispatch(Some(Duration::from_millis(100)))
            .unwrap();
    }
}

/// A pipe's two ends, nonblocking.
pub fn pipe() -> (rustix::fd::OwnedFd, rustix::fd::OwnedFd) {
    rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC | rustix::pipe::PipeFlags::NONBLOCK)
        .unwrap()
}
