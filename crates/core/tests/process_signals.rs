//! HyperTK, no upstream counterpart: signals sent to the process, which
//! only reach the loop's signalfd when no other thread can take them. This
//! test has its own `main` (`harness = false`) and runs single-threaded.

mod common;

use std::cell::RefCell;
use std::process::Command;
use std::rc::Rc;

use common::{dispatch_until, watchdog};
use hypertk_core::{EventLoop, Signal, SignalInfo, reset_mask_in_child};
use rustix::process::{getpid, kill_process};

fn send_to_process(signal: Signal) {
    let signal = rustix::process::Signal::from_named_raw(signal.number()).unwrap();
    kill_process(getpid(), signal).unwrap();
}

fn sigchld_reports_the_child() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let seen: Rc<RefCell<Vec<SignalInfo>>> = Rc::new(RefCell::new(Vec::new()));
    let _registration = {
        let seen = seen.clone();
        event_loop
            .add_signal(Signal::Chld, move |info| {
                seen.borrow_mut().push(info.clone())
            })
            .unwrap()
    };
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "exit 3"]).env_clear();
    reset_mask_in_child(&mut command);
    let mut child = command.spawn().unwrap();
    let pid = i32::try_from(child.id()).unwrap();
    dispatch_until(&event_loop, || !seen.borrow().is_empty());
    child.wait().unwrap();
    let seen = seen.borrow();
    assert_eq!(seen[0].signal, Signal::Chld);
    assert_eq!(seen[0].pid, pid);
    assert_eq!(seen[0].status, 3);
    assert_eq!(seen[0].code, libc::CLD_EXITED);
}

fn sigchld_reports_a_killed_child() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let seen: Rc<RefCell<Vec<SignalInfo>>> = Rc::new(RefCell::new(Vec::new()));
    let _registration = {
        let seen = seen.clone();
        event_loop
            .add_signal(Signal::Chld, move |info| {
                seen.borrow_mut().push(info.clone())
            })
            .unwrap()
    };
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "kill -TERM $$; sleep 5"]).env_clear();
    // Without the reset the child would keep SIGTERM blocked and survive.
    reset_mask_in_child(&mut command);
    let mut child = command.spawn().unwrap();
    dispatch_until(&event_loop, || !seen.borrow().is_empty());
    child.wait().unwrap();
    let seen = seen.borrow();
    assert_eq!(seen[0].code, libc::CLD_KILLED);
    assert_eq!(seen[0].status, libc::SIGTERM);
}

fn sigterm_sent_to_the_process_quits_with_143() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    send_to_process(Signal::Term);
    assert_eq!(event_loop.run().unwrap(), 143);
}

fn sigint_sent_to_the_process_quits_with_130() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    send_to_process(Signal::Int);
    assert_eq!(event_loop.run().unwrap(), 130);
}

fn a_handler_gets_a_signal_sent_to_the_process() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let seen: Rc<RefCell<Vec<SignalInfo>>> = Rc::new(RefCell::new(Vec::new()));
    let _registration = {
        let seen = seen.clone();
        event_loop
            .add_signal(Signal::Usr1, move |info| {
                seen.borrow_mut().push(info.clone())
            })
            .unwrap()
    };
    send_to_process(Signal::Usr1);
    dispatch_until(&event_loop, || !seen.borrow().is_empty());
    let pid = i32::try_from(std::process::id()).unwrap();
    assert_eq!(seen.borrow()[0].pid, pid);
}

fn main() {
    let cases: &[(&str, fn())] = &[
        ("sigchld_reports_the_child", sigchld_reports_the_child),
        (
            "sigchld_reports_a_killed_child",
            sigchld_reports_a_killed_child,
        ),
        (
            "sigterm_sent_to_the_process_quits_with_143",
            sigterm_sent_to_the_process_quits_with_143,
        ),
        (
            "sigint_sent_to_the_process_quits_with_130",
            sigint_sent_to_the_process_quits_with_130,
        ),
        (
            "a_handler_gets_a_signal_sent_to_the_process",
            a_handler_gets_a_signal_sent_to_the_process,
        ),
    ];
    for (name, case) in cases {
        case();
        println!("test {name} ... ok");
    }
    println!("test result: ok. {} passed; 0 failed", cases.len());
}
