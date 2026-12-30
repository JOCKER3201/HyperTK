//! HyperTK, no upstream counterpart: the session lock of the embedded
//! backend (docs/EMBEDDED.md section 5.7).
//!
//! `SessionLock::lock` calls `Host::lock`; the lock is `locked` on
//! `LockChanged(Locked)` by the shell. A shell object that finds the session
//! locked by the shell already (a restart while locked, or a session started
//! locked for the shell's lock screen) does not wait: its lock is locked on
//! the next loop iteration, and `Host::lock` tells HyperWM that the shell's
//! lock screen is back (HyperWM draws its own locked screen while
//! `owner_gone` is set and clears it when the shell takes the lock again).
//! `unlock` calls `Host::unlock`; a `LockChanged(Unlocked)` the lock did not
//! ask for counts as `finished`. A failing `Host::lock` fails the lock: no
//! lock screen is shown without the compositor's lock (section 6.4).

use std::io;

use hyperwm_embed::lock::{LockOwner, LockState};

use crate::Error;
use crate::app::App;
use crate::lock::{LockState as ProtocolState, SessionLock};

/// Whether `state` is the shell's lock.
pub(crate) fn held_by_shell(state: LockState) -> bool {
    matches!(
        state,
        LockState::Locked {
            owner: LockOwner::Shell,
            ..
        }
    )
}

/// `SessionLock::lock` in embedded mode.
pub(crate) fn lock(app: &App) -> Result<SessionLock, Error> {
    let backend = app
        .inner
        .embedded
        .as_ref()
        .and_then(std::rc::Weak::upgrade)
        .ok_or_else(|| Error::Io(io::Error::from(io::ErrorKind::NotConnected)))?;
    let state = backend.lock_state();
    if let Err(e) = backend.host.lock() {
        backend.host_error("lock", &e, log::Level::Warn);
        return Err(Error::Io(io::Error::other(format!(
            "the compositor did not lock the session: {e}"
        ))));
    }
    let lock = SessionLock::new_embedded(app, ProtocolState::Pending);
    backend.add_lock(&lock);
    if held_by_shell(state) {
        // Locked already: `locked` on the next iteration, after the caller
        // connected its handlers.
        let weak = lock.downgrade();
        app.event_loop()
            .add_idle(move || {
                if let Some(lock) = SessionLock::upgrade(&weak) {
                    lock.embedded_locked();
                }
            })
            .detach();
    }
    Ok(lock)
}

/// `SessionLock::unlock` in embedded mode.
pub(crate) fn unlock(app: &App) {
    let Some(backend) = app.inner.embedded.as_ref().and_then(std::rc::Weak::upgrade) else {
        return;
    };
    if let Err(e) = backend.host.unlock() {
        backend.host_error("unlock", &e, log::Level::Warn);
    }
}
