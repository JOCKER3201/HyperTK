//! HyperTK, no upstream counterpart: reaping children through pidfds, and
//! the per-loop registry that keeps the registrations alive independently of
//! any handle (`docs/api/hypertk-svc-desktop.md`, section 6).

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::rc::Rc;

use hypertk_core::{EventLoop, Interest, Registration};
use rustix::process::{Pid, PidfdFlags, WaitId, WaitIdOptions, pidfd_open, waitid};

use crate::process::ProcessExit;

/// What the loop's thread keeps alive for children: the pidfd registrations
/// and the objects (process state) that must outlive their handles.
#[derive(Default)]
struct Registry {
    next: u64,
    registrations: HashMap<u64, Registration>,
    held: HashMap<u64, Rc<dyn Any>>,
}

thread_local! {
    // One event loop lives on a thread, so this is the loop's registry. Nothing
    // depends on its destructor: a registration of a dropped loop is inert.
    static REGISTRY: RefCell<Registry> = RefCell::new(Registry::default());
}

fn with_registry<R>(action: impl FnOnce(&mut Registry) -> R) -> R {
    REGISTRY.with(|registry| action(&mut registry.borrow_mut()))
}

/// Keeps `object` alive until [`release`] (a process that outlives its handle).
pub(crate) fn hold(object: Rc<dyn Any>) -> u64 {
    with_registry(|registry| {
        registry.next += 1;
        let id = registry.next;
        registry.held.insert(id, object);
        id
    })
}

/// Lets go of what [`hold`] kept.
pub(crate) fn release(id: u64) {
    // Dropped after the registry borrow ends: its destructor may use it.
    let object = with_registry(|registry| registry.held.remove(&id));
    drop(object);
}

/// Makes a command ready for a child: the signal mask of the loop is not
/// passed on, and the child may start a session of its own.
pub(crate) fn prepare_child(command: &mut Command, new_session: bool) {
    hypertk_core::reset_mask_in_child(command);
    if new_session {
        // SAFETY: the hook runs in the forked child before `exec` and only
        // calls `setsid(2)`, an async-signal-safe system call that allocates
        // nothing and touches no lock of the parent.
        unsafe {
            command.pre_exec(|| rustix::process::setsid().map(drop).map_err(io::Error::from));
        }
    }
}

/// How a child ended, from `waitid`.
pub(crate) fn exit_of(status: rustix::process::WaitIdStatus) -> ProcessExit {
    ProcessExit {
        code: status.exit_status(),
        signal: status.terminating_signal(),
        timed_out: false,
    }
}

/// Watches the child `pid` through a pidfd: when it ends it is reaped
/// (`waitid(P_PIDFD)`) and `on_exit` runs on the loop's thread. The
/// registration belongs to the registry, not to the caller. Returns the
/// pidfd, for sending signals without a pid race.
pub(crate) fn watch_exit(
    event_loop: &EventLoop,
    pid: u32,
    on_exit: impl FnOnce(ProcessExit) + 'static,
) -> io::Result<Rc<OwnedFd>> {
    let raw = i32::try_from(pid)
        .ok()
        .and_then(Pid::from_raw)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a process id"))?;
    let pidfd = Rc::new(pidfd_open(raw, PidfdFlags::empty())?);
    let id = with_registry(|registry| {
        registry.next += 1;
        registry.next
    });
    let mut on_exit = Some(on_exit);
    let watched = Rc::clone(&pidfd);
    let registration = event_loop.add_fd(pidfd.as_fd(), Interest::READABLE, move |_| {
        let exit = match waitid(
            WaitId::PidFd(watched.as_fd()),
            WaitIdOptions::EXITED | WaitIdOptions::NOHANG,
        ) {
            Ok(Some(status)) => exit_of(status),
            // Readable but not waitable (yet): wait for the next readiness.
            Ok(None) => return,
            Err(rustix::io::Errno::INTR) => return,
            Err(error) => {
                log::warn!("waitid on a pidfd failed: {error}");
                ProcessExit {
                    code: None,
                    signal: None,
                    timed_out: false,
                }
            }
        };
        // The registration may be dropped from inside its own callback.
        let registration = with_registry(|registry| registry.registrations.remove(&id));
        drop(registration);
        if let Some(on_exit) = on_exit.take() {
            on_exit(exit);
        }
    })?;
    with_registry(|registry| registry.registrations.insert(id, registration));
    Ok(pidfd)
}

/// Sends `signal` to the process behind `pidfd`; a process that is gone is not
/// an error.
pub(crate) fn send_signal(pidfd: &OwnedFd, signal: rustix::process::Signal) -> io::Result<()> {
    match rustix::process::pidfd_send_signal(pidfd, signal) {
        Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
        Err(error) => Err(error.into()),
    }
}
