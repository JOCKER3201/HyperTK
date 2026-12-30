//! HyperTK, no upstream counterpart: the fake host's event loop
//! (docs/EMBEDDED.md, section 4.2): the 1.5 descriptor watches and timers
//! (`hyperwm_embed::event_loop`), and the one-shot wakes of
//! [`crate::FakeHost::when_readable`] and [`crate::FakeHost::at`] that a
//! degraded host offers instead. [`crate::FakeHost::run_loop`] runs them.
//!
//! Watches are level-triggered, as `wl_event_loop_add_fd`: a callback runs
//! in every `run_loop` iteration while its descriptor stays ready.

use std::collections::BTreeMap;
use std::ffi::{c_int, c_long, c_short, c_ulong};
use std::os::fd::{OwnedFd, RawFd};
use std::time::{Duration, Instant};

use hyperwm_embed::event_loop::{FdCallback, FdInterest, FdReadiness, TimerCallback};

/// A descriptor watch of the shell.
pub(crate) struct Watch {
    pub(crate) fd: RawFd,
    pub(crate) interest: FdInterest,
    pub(crate) callback: FdCallback,
}

/// A timer of the shell.
pub(crate) struct Timer {
    pub(crate) deadline: Duration,
    pub(crate) callback: TimerCallback,
}

/// What a one-shot wake waits for.
pub(crate) enum WakeOn {
    /// The descriptor (a duplicate the host owns) is readable.
    Readable(OwnedFd),
    /// The deadline passed.
    At(Instant),
}

/// A one-shot wake ([`crate::FakeHost::when_readable`], [`crate::FakeHost::at`]).
pub(crate) struct Wake {
    pub(crate) on: WakeOn,
    pub(crate) wake: Box<dyn FnOnce()>,
}

/// Everything armed on the fake host's loop.
#[derive(Default)]
pub(crate) struct LoopState {
    pub(crate) watches: BTreeMap<u64, Watch>,
    pub(crate) timers: BTreeMap<u64, Timer>,
    pub(crate) wakes: BTreeMap<u64, Wake>,
}

/// What is ready in one iteration, in the order it runs: due timers (by
/// deadline), due deadline wakes, ready watches, readable wakes (each by id).
#[derive(Default, Debug)]
pub(crate) struct Ready {
    pub(crate) timers: Vec<u64>,
    pub(crate) watches: Vec<(u64, FdReadiness)>,
    pub(crate) wakes: Vec<u64>,
}

impl Ready {
    pub(crate) fn is_empty(&self) -> bool {
        self.timers.is_empty() && self.watches.is_empty() && self.wakes.is_empty()
    }
}

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

#[repr(C)]
struct Timespec {
    tv_sec: i64,
    tv_nsec: c_long,
}

const POLLIN: c_short = 0x1;
const POLLOUT: c_short = 0x4;
const POLLERR: c_short = 0x8;
const POLLHUP: c_short = 0x10;
const POLLNVAL: c_short = 0x20;
const CLOCK_MONOTONIC: c_int = 1;

unsafe extern "C" {
    fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
    fn clock_gettime(clock: c_int, tp: *mut Timespec) -> c_int;
}

/// `CLOCK_MONOTONIC` now, as the contract's deadlines count it
/// (`Host::add_timer`).
pub fn monotonic_now() -> Duration {
    let mut ts = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid, writable timespec (64-bit Linux layout).
    let rc = unsafe { clock_gettime(CLOCK_MONOTONIC, &mut ts) };
    if rc != 0 {
        return Duration::ZERO;
    }
    Duration::new(
        ts.tv_sec.max(0) as u64,
        ts.tv_nsec.clamp(0, 999_999_999) as u32,
    )
}

/// Polls `fds` (descriptor, wanted events) for up to `timeout` (zero:
/// return at once); returns each one's readiness (all empty when nothing
/// happened). Without descriptors it sleeps for `timeout`.
pub(crate) fn poll_fds(fds: &[(RawFd, FdInterest)], timeout: Duration) -> Vec<FdReadiness> {
    let mut pollfds: Vec<PollFd> = fds
        .iter()
        .map(|(fd, interest)| {
            let mut events = 0;
            if interest.contains(FdInterest::READABLE) {
                events |= POLLIN;
            }
            if interest.contains(FdInterest::WRITABLE) {
                events |= POLLOUT;
            }
            PollFd {
                fd: *fd,
                events,
                revents: 0,
            }
        })
        .collect();
    // Milliseconds, rounded up so that a wait never ends before a deadline.
    let ms = timeout.as_micros().div_ceil(1000).min(i32::MAX as u128) as c_int;
    // SAFETY: `pollfds` is a valid array of `len` entries.
    let rc = unsafe { poll(pollfds.as_mut_ptr(), pollfds.len() as c_ulong, ms) };
    if rc <= 0 {
        return vec![FdReadiness::default(); fds.len()];
    }
    pollfds
        .iter()
        .map(|p| {
            let mut bits = 0;
            if p.revents & POLLIN != 0 {
                bits |= FdReadiness::READABLE.0;
            }
            if p.revents & POLLOUT != 0 {
                bits |= FdReadiness::WRITABLE.0;
            }
            if p.revents & POLLHUP != 0 {
                bits |= FdReadiness::HANGUP.0;
            }
            if p.revents & (POLLERR | POLLNVAL) != 0 {
                bits |= FdReadiness::ERROR.0;
            }
            FdReadiness(bits)
        })
        .collect()
}
