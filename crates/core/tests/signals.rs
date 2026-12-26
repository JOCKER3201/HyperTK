//! HyperTK, no upstream counterpart: signals through the loop's signalfd.

mod common;

use std::cell::{Cell, RefCell};
use std::process::Command;
use std::rc::Rc;
use std::time::Duration;

use common::{dispatch_until, watchdog};
use hypertk_core::{EventLoop, Signal, SignalInfo, reset_mask_in_child};

/// Sends `signal` to the calling thread (the loop blocks it there).
fn raise(signal: Signal) {
    // SAFETY: `raise` only sends a signal to the calling thread; the signal
    // is blocked there by the loop under test, so it stays pending for the
    // signalfd and runs no handler.
    let result = unsafe { libc::raise(signal.number()) };
    assert_eq!(result, 0);
}

#[test]
fn a_handler_gets_a_raised_signal() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let seen: Rc<RefCell<Vec<SignalInfo>>> = Rc::new(RefCell::new(Vec::new()));
    let registration = {
        let seen = seen.clone();
        event_loop
            .add_signal(Signal::Usr1, move |info| {
                seen.borrow_mut().push(info.clone())
            })
            .unwrap()
    };
    assert!(registration.is_active());
    raise(Signal::Usr1);
    dispatch_until(&event_loop, || !seen.borrow().is_empty());
    let seen = seen.borrow();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].signal, Signal::Usr1);
    assert_eq!(seen[0].pid, i32::try_from(std::process::id()).unwrap());
    assert_eq!(seen[0].uid, rustix::process::getuid().as_raw());
}

#[test]
fn every_handler_of_a_signal_runs() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let first = Rc::new(Cell::new(0));
    let second = Rc::new(Cell::new(0));
    let _first_registration = {
        let first = first.clone();
        event_loop
            .add_signal(Signal::Usr2, move |_| first.set(first.get() + 1))
            .unwrap()
    };
    let second_registration = {
        let second = second.clone();
        event_loop
            .add_signal(Signal::Usr2, move |_| second.set(second.get() + 1))
            .unwrap()
    };
    raise(Signal::Usr2);
    dispatch_until(&event_loop, || first.get() == 1);
    assert_eq!(second.get(), 1);
    // A removed handler hears nothing more; the other one does.
    drop(second_registration);
    raise(Signal::Usr2);
    dispatch_until(&event_loop, || first.get() == 2);
    assert_eq!(second.get(), 1);
}

#[test]
fn a_signal_without_handler_is_dropped_quietly() {
    let event_loop = EventLoop::new().unwrap();
    let count = Rc::new(Cell::new(0));
    let registration = {
        let count = count.clone();
        event_loop
            .add_signal(Signal::Usr1, move |_| count.set(count.get() + 1))
            .unwrap()
    };
    drop(registration);
    // Still blocked in this thread and part of the signalfd's set.
    raise(Signal::Usr1);
    event_loop
        .dispatch(Some(Duration::from_millis(20)))
        .unwrap();
    assert_eq!(count.get(), 0);
}

#[test]
fn sigterm_without_handler_quits_with_143() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    raise(Signal::Term);
    assert_eq!(event_loop.run().unwrap(), 128 + 15);
}

#[test]
fn sigint_without_handler_quits_with_130() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    raise(Signal::Int);
    assert_eq!(event_loop.run().unwrap(), 128 + 2);
}

#[test]
fn a_handler_replaces_the_default_quit() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let _registration = {
        let handle = event_loop.clone();
        event_loop
            .add_signal(Signal::Term, move |_| handle.quit(5))
            .unwrap()
    };
    raise(Signal::Term);
    assert_eq!(event_loop.run().unwrap(), 5);
}

/// The signals blocked in a child shell, as the hexadecimal `SigBlk` mask.
fn child_mask(prepare: impl FnOnce(&mut Command)) -> String {
    let mut command = Command::new("/bin/sh");
    command
        .args([
            "-c",
            "while read key value; do case $key in SigBlk:) echo $value;; esac; done < /proc/self/status",
        ])
        .env_clear();
    prepare(&mut command);
    let output = command.output().unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn children_start_with_no_blocked_signals_after_the_reset() {
    let event_loop = EventLoop::new().unwrap();
    // The loop blocks SIGINT (bit 1), SIGTERM (bit 14) and SIGCHLD (bit 16);
    // the standard library lets a plain child inherit them.
    assert_eq!(child_mask(|_| {}), "0000000000014002");
    assert_eq!(
        child_mask(|command| {
            reset_mask_in_child(command);
        }),
        "0000000000000000"
    );
    drop(event_loop);
}

#[test]
fn signal_numbers_follow_the_kernel() {
    assert_eq!(Signal::Hup.number(), libc::SIGHUP);
    assert_eq!(Signal::Usr1.number(), libc::SIGUSR1);
    assert_eq!(Signal::Usr2.number(), libc::SIGUSR2);
    assert_eq!(Signal::Chld.number(), libc::SIGCHLD);
}
