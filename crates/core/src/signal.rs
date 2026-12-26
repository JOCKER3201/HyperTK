//! HyperTK, no upstream counterpart: signals delivered through `signalfd`.
//!
//! `signalfd` and `pthread_sigmask` are the two calls here that `rustix`
//! lacks; they go through `libc`.

use std::cell::RefCell;
use std::io;
use std::mem::{MaybeUninit, offset_of};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::ptr;
use std::rc::Rc;

/// The signals a loop can deliver.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Signal {
    /// SIGTERM (blocked and watched by every loop).
    Term,
    /// SIGINT (blocked and watched by every loop).
    Int,
    /// SIGCHLD (blocked and watched by every loop).
    Chld,
    /// SIGHUP.
    Hup,
    /// SIGUSR1.
    Usr1,
    /// SIGUSR2.
    Usr2,
}

impl Signal {
    /// The signal number.
    pub fn number(self) -> i32 {
        match self {
            Signal::Term => libc::SIGTERM,
            Signal::Int => libc::SIGINT,
            Signal::Chld => libc::SIGCHLD,
            Signal::Hup => libc::SIGHUP,
            Signal::Usr1 => libc::SIGUSR1,
            Signal::Usr2 => libc::SIGUSR2,
        }
    }

    fn from_number(number: i32) -> Option<Signal> {
        [
            Signal::Term,
            Signal::Int,
            Signal::Chld,
            Signal::Hup,
            Signal::Usr1,
            Signal::Usr2,
        ]
        .into_iter()
        .find(|signal| signal.number() == number)
    }
}

/// Makes the child of `command` start with no blocked signals.
///
/// [`crate::EventLoop::new`] blocks SIGTERM, SIGINT and SIGCHLD in its
/// thread, and the standard library's `Command` lets the child inherit the
/// signal mask: without this, programs started by the shell could not be
/// terminated with SIGTERM. Call it on every `Command` that is spawned from
/// a thread with a loop (or a thread started by one).
pub fn reset_mask_in_child(command: &mut Command) -> &mut Command {
    // SAFETY: the closure runs between `fork` and `exec` and only calls
    // `sigemptyset` and `pthread_sigmask`, which are async-signal-safe, on a
    // set that lives on its stack.
    unsafe {
        command.pre_exec(|| {
            // The mask is replaced by the empty set; the old one is not
            // needed.
            errno_result(libc::pthread_sigmask(
                libc::SIG_SETMASK,
                &empty_set(),
                ptr::null_mut(),
            ))
        });
    }
    command
}

/// One delivered signal (`struct signalfd_siginfo`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignalInfo {
    /// Which signal.
    pub signal: Signal,
    /// The sender's pid (the child's for SIGCHLD).
    pub pid: i32,
    /// The sender's real uid.
    pub uid: u32,
    /// For SIGCHLD: the exit status or signal (`ssi_status`).
    pub status: i32,
    /// For SIGCHLD: `CLD_EXITED`, `CLD_KILLED`, ... (`ssi_code`).
    pub code: i32,
}

type Callback = Rc<RefCell<dyn FnMut(&SignalInfo)>>;

struct Handler {
    id: u64,
    signal: Signal,
    callback: Callback,
}

/// The loop's signalfd, the set of signals it takes and the handlers.
pub(crate) struct SignalState {
    fd: OwnedFd,
    mask: libc::sigset_t,
    handlers: Vec<Handler>,
}

fn empty_set() -> libc::sigset_t {
    let mut set = MaybeUninit::<libc::sigset_t>::uninit();
    // SAFETY: `sigemptyset` initialises the whole set it is given.
    unsafe {
        libc::sigemptyset(set.as_mut_ptr());
        set.assume_init()
    }
}

fn errno_result(code: i32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code))
    }
}

impl SignalState {
    /// Blocks SIGTERM, SIGINT and SIGCHLD in the calling thread and creates
    /// the signalfd for them.
    pub(crate) fn new() -> io::Result<SignalState> {
        let mut mask = empty_set();
        for signal in [Signal::Term, Signal::Int, Signal::Chld] {
            // SAFETY: `mask` is an initialised signal set and the number is
            // a valid signal.
            unsafe { libc::sigaddset(&mut mask, signal.number()) };
        }
        block(&mask)?;
        // SAFETY: `-1` asks for a new descriptor; `mask` is initialised.
        let raw = unsafe { libc::signalfd(-1, &mask, libc::SFD_NONBLOCK | libc::SFD_CLOEXEC) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `signalfd` returned a new descriptor that nothing else owns.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        Ok(SignalState {
            fd,
            mask,
            handlers: Vec::new(),
        })
    }

    pub(crate) fn fd(&self) -> &OwnedFd {
        &self.fd
    }

    /// Registers a handler, taking the signal into the signalfd's set (and
    /// blocking it in the calling thread) when it is new.
    pub(crate) fn add_handler(
        &mut self,
        id: u64,
        signal: Signal,
        callback: Callback,
    ) -> io::Result<()> {
        // SAFETY: `self.mask` is an initialised signal set.
        let taken = unsafe { libc::sigismember(&self.mask, signal.number()) } == 1;
        if !taken {
            let mut single = empty_set();
            // SAFETY: as above.
            unsafe { libc::sigaddset(&mut single, signal.number()) };
            block(&single)?;
            let mut widened = self.mask;
            // SAFETY: as above.
            unsafe { libc::sigaddset(&mut widened, signal.number()) };
            // SAFETY: the descriptor is the loop's signalfd; the mask is
            // initialised; the flags are ignored for an existing descriptor.
            let result = unsafe { libc::signalfd(self.fd.as_raw_fd(), &widened, 0) };
            if result < 0 {
                return Err(io::Error::last_os_error());
            }
            self.mask = widened;
        }
        self.handlers.push(Handler {
            id,
            signal,
            callback,
        });
        Ok(())
    }

    pub(crate) fn has_handler(&self, id: u64) -> bool {
        self.handlers.iter().any(|handler| handler.id == id)
    }

    pub(crate) fn remove_handler(&mut self, id: u64) -> Option<Callback> {
        let index = self.handlers.iter().position(|handler| handler.id == id)?;
        Some(self.handlers.remove(index).callback)
    }

    pub(crate) fn handlers_for(&self, signal: Signal) -> Vec<(u64, Callback)> {
        self.handlers
            .iter()
            .filter(|handler| handler.signal == signal)
            .map(|handler| (handler.id, handler.callback.clone()))
            .collect()
    }

    /// Reads every pending signal.
    pub(crate) fn read(&self) -> Vec<SignalInfo> {
        const SIZE: usize = std::mem::size_of::<libc::signalfd_siginfo>();
        let mut infos = Vec::new();
        let mut buffer = [0u8; SIZE];
        while let Ok(SIZE) = rustix::io::read(&self.fd, &mut buffer) {
            let word = |offset: usize| {
                let mut bytes = [0u8; 4];
                bytes.copy_from_slice(&buffer[offset..offset + 4]);
                bytes
            };
            let number = u32::from_ne_bytes(word(offset_of!(libc::signalfd_siginfo, ssi_signo)));
            let Some(signal) = i32::try_from(number).ok().and_then(Signal::from_number) else {
                continue;
            };
            infos.push(SignalInfo {
                signal,
                pid: i32::from_ne_bytes(word(offset_of!(libc::signalfd_siginfo, ssi_pid))),
                uid: u32::from_ne_bytes(word(offset_of!(libc::signalfd_siginfo, ssi_uid))),
                status: i32::from_ne_bytes(word(offset_of!(libc::signalfd_siginfo, ssi_status))),
                code: i32::from_ne_bytes(word(offset_of!(libc::signalfd_siginfo, ssi_code))),
            });
        }
        infos
    }
}

/// Blocks `set` in the calling thread.
fn block(set: &libc::sigset_t) -> io::Result<()> {
    // SAFETY: `set` is an initialised signal set; the old mask is not asked for.
    let code = unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, set, ptr::null_mut()) };
    errno_result(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_round_trip() {
        for signal in [
            Signal::Term,
            Signal::Int,
            Signal::Chld,
            Signal::Hup,
            Signal::Usr1,
            Signal::Usr2,
        ] {
            assert_eq!(Signal::from_number(signal.number()), Some(signal));
        }
        assert_eq!(Signal::from_number(libc::SIGSEGV), None);
    }

    #[test]
    fn numbers_match_linux() {
        // The kernel's numbers on every Linux architecture except the
        // legacy ones (alpha, mips, sparc, parisc), which this port does not
        // target.
        assert_eq!(Signal::Hup.number(), 1);
        assert_eq!(Signal::Int.number(), 2);
        assert_eq!(Signal::Term.number(), 15);
    }
}
