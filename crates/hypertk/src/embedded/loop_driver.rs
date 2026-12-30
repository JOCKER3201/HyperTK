//! HyperTK, no upstream counterpart: HyperTK's event loop inside the
//! compositor's loop (docs/EMBEDDED.md section 5.3).
//!
//! The loop's epoll descriptor (`EventLoop::poll_fd`) is readable whenever
//! one of its sources is ready, and `EventLoop::next_deadline` tells when a
//! timer or an idle callback is due. At registration the backend watches the
//! descriptor with `Host::watch_fd` and keeps one `Host::add_timer` at the
//! next deadline (removed and added again whenever the deadline changes);
//! those callbacks are isolated shell calls of the host. While `watch_fd`
//! answers `NotSupported` it uses the embedding's [`LoopDriver`] instead:
//! one-shot waits on the descriptor and the deadline, armed again after
//! every wake. When `add_timer` answers `NotSupported` while `watch_fd`
//! works, the driver takes over (the watch is removed) or, without one,
//! the watch stays and deadlines are met at the next wake or shell call;
//! either is logged once. Every wake and the end of every shell call run
//! `EventLoop::dispatch(Some(Duration::ZERO))` and re-arm; a wake with
//! nothing ready only re-arms (no busy loop). Without either the loop runs
//! only at the end of shell calls.
//!
//! A wake may run synchronously inside `LoopDriver::when_readable` or `at`:
//! no `RefCell` borrow is held while arming, and every arming has a
//! generation, so a guard returned for a wait that already fired (and was
//! armed again inside that wake) is dropped instead of replacing the live
//! one. Panics are not caught here
//! (section 7.2): wakes are shell calls of the host, which restarts the
//! shell.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use hypertk_core::EventLoop;
use hyperwm_embed::event_loop::{FdCallback, FdInterest, TimerCallback};
use hyperwm_embed::{FdWatchId, Host, HostError, TimerId};

use super::{Backend, LoopDriver, LoopGuard};

/// How the loop is driven.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    /// Only at the end of shell calls (no host support, no driver).
    ShellCalls,
    /// The host's `watch_fd` and `add_timer` (contract 1.5).
    Host,
    /// The host's `watch_fd` while `add_timer` answers `NotSupported` and
    /// there is no driver: deadlines are met at the next wake or shell
    /// call.
    HostWatch,
    /// The embedding's [`LoopDriver`].
    Driver,
}

/// The loop's registrations with the host or the driver.
pub(crate) struct LoopState {
    driver: Option<Rc<dyn LoopDriver>>,
    mode: Cell<Mode>,
    /// The host's watch of the poll descriptor.
    watch: Cell<Option<FdWatchId>>,
    /// The host's timer and its deadline.
    timer: Cell<Option<(TimerId, Instant)>>,
    /// A refused timer was logged (logged again only after one succeeded).
    timer_error_logged: Cell<bool>,
    /// The driver's wait on the poll descriptor (`None` once it fired).
    readable: RefCell<Option<LoopGuard>>,
    readable_armed: Cell<bool>,
    /// Counts the waits armed on the descriptor (module documentation).
    readable_generation: Cell<u64>,
    /// The driver's wait for the deadline.
    deadline: RefCell<Option<LoopGuard>>,
    deadline_armed: Cell<Option<Instant>>,
    /// Counts the waits armed for a deadline.
    deadline_generation: Cell<u64>,
    /// A dispatch runs (a wake inside it only re-arms afterwards).
    dispatching: Cell<bool>,
    stopped: Cell<bool>,
}

impl LoopState {
    pub(crate) fn new(driver: Option<Rc<dyn LoopDriver>>) -> LoopState {
        LoopState {
            driver,
            mode: Cell::new(Mode::ShellCalls),
            watch: Cell::new(None),
            timer: Cell::new(None),
            timer_error_logged: Cell::new(false),
            readable: RefCell::new(None),
            readable_armed: Cell::new(false),
            readable_generation: Cell::new(0),
            deadline: RefCell::new(None),
            deadline_armed: Cell::new(None),
            deadline_generation: Cell::new(0),
            dispatching: Cell::new(false),
            stopped: Cell::new(false),
        }
    }

    /// Registers the poll descriptor with the host, or falls back to the
    /// driver (module documentation).
    pub(crate) fn start(&self, backend: &Rc<Backend>, event_loop: &EventLoop) {
        let weak = Rc::downgrade(backend);
        let callback: FdCallback = Rc::new(move |_readiness| wake(&weak));
        match backend
            .host
            .watch_fd(event_loop.poll_fd(), FdInterest::READABLE, callback)
        {
            Ok(watch) => {
                self.watch.set(Some(watch));
                self.mode.set(Mode::Host);
                return;
            }
            Err(HostError::NotSupported(_)) => {}
            Err(e) => log::warn!("the compositor does not watch the shell's loop: {e}"),
        }
        if self.driver.is_some() {
            log::debug!("the shell's loop runs on the embedding's loop driver");
            self.mode.set(Mode::Driver);
        } else {
            log::info!("no loop driver: the shell's loop runs only during calls into the shell");
        }
    }

    /// One iteration of the loop without waiting (not nested).
    pub(crate) fn dispatch(&self, event_loop: &EventLoop) {
        if self.dispatching.replace(true) || self.stopped.get() {
            return;
        }
        struct Reset<'a>(&'a Cell<bool>);
        impl Drop for Reset<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        let _reset = Reset(&self.dispatching);
        if let Err(e) = event_loop.dispatch(Some(Duration::ZERO)) {
            log::warn!("the shell's loop: {e}");
        }
    }

    /// Arms the waits for the next wake: the timer at the loop's next
    /// deadline (host) or the driver's descriptor and deadline waits.
    pub(crate) fn rearm(&self, backend: &Rc<Backend>, event_loop: &EventLoop) {
        if self.stopped.get() || self.dispatching.get() {
            return;
        }
        match self.mode.get() {
            Mode::ShellCalls | Mode::HostWatch => {}
            Mode::Host => {
                if !self.rearm_host_timer(backend, event_loop.next_deadline()) {
                    self.timers_refused(backend, event_loop);
                }
            }
            Mode::Driver => {
                self.rearm_readable(backend, event_loop);
                // Read after that wait is armed: a wake inside it dispatched
                // and may have moved the deadline.
                self.rearm_deadline(backend, event_loop.next_deadline());
            }
        }
    }

    /// Keeps the host's timer at `deadline`; false when the host answers
    /// `add_timer` with `NotSupported`.
    fn rearm_host_timer(&self, backend: &Rc<Backend>, deadline: Option<Instant>) -> bool {
        let current = self.timer.get();
        if current.map(|(_, at)| at) == deadline {
            return true;
        }
        if let Some((timer, _)) = self.timer.take()
            && let Err(e) = backend.host.remove_timer(timer)
        {
            backend.host_error("remove_timer", &e, log::Level::Debug);
        }
        let Some(deadline) = deadline else {
            return true;
        };
        let weak = Rc::downgrade(backend);
        let callback: TimerCallback = Rc::new(move || {
            if let Some(backend) = weak.upgrade() {
                // The timer fired: it is gone from the host.
                backend.loop_state.timer.set(None);
            }
            wake(&weak);
        });
        match backend.host.add_timer(monotonic_at(deadline), callback) {
            Ok(timer) => {
                // The callback never runs inside `add_timer` (it is a shell
                // call of the host, and one runs now).
                self.timer.set(Some((timer, deadline)));
                self.timer_error_logged.set(false);
                true
            }
            Err(HostError::NotSupported(_)) => false,
            Err(e) => {
                if !self.timer_error_logged.replace(true) {
                    log::warn!("the compositor refused the shell's timer: {e}");
                }
                true
            }
        }
    }

    /// `add_timer` answered `NotSupported` while `watch_fd` works: the
    /// driver takes over the loop when there is one (the host's watch is
    /// removed), otherwise the watch stays and deadlines wait for the next
    /// wake or shell call. Logged once.
    fn timers_refused(&self, backend: &Rc<Backend>, event_loop: &EventLoop) {
        backend.host_error(
            "add_timer",
            &HostError::NotSupported("add_timer"),
            log::Level::Info,
        );
        if self.driver.is_some() {
            if let Some(watch) = self.watch.take()
                && let Err(e) = backend.host.unwatch_fd(watch)
            {
                backend.host_error("unwatch_fd", &e, log::Level::Debug);
            }
            log::debug!("the shell's loop runs on the embedding's loop driver");
            self.mode.set(Mode::Driver);
            self.rearm_readable(backend, event_loop);
            self.rearm_deadline(backend, event_loop.next_deadline());
        } else {
            self.mode.set(Mode::HostWatch);
        }
    }

    fn rearm_readable(&self, backend: &Rc<Backend>, event_loop: &EventLoop) {
        let Some(driver) = self.driver.clone() else {
            return;
        };
        if self.readable_armed.get() {
            return;
        }
        // Armed before the call: a wake inside it clears the flag and may
        // arm the next wait (a newer generation).
        let generation = next_generation(&self.readable_generation);
        self.readable_armed.set(true);
        let weak = Rc::downgrade(backend);
        let guard = driver.when_readable(
            event_loop.poll_fd(),
            Box::new(move || {
                if let Some(backend) = weak.upgrade() {
                    let state = &backend.loop_state;
                    if state.readable_generation.get() == generation {
                        state.readable_armed.set(false);
                        let fired = state.readable.borrow_mut().take();
                        drop(fired);
                    }
                }
                wake(&weak);
            }),
        );
        if self.readable_generation.get() == generation && self.readable_armed.get() {
            *self.readable.borrow_mut() = Some(guard);
        } else {
            // It fired inside the call: superseded or done.
            drop(guard);
        }
    }

    fn rearm_deadline(&self, backend: &Rc<Backend>, deadline: Option<Instant>) {
        let Some(driver) = self.driver.clone() else {
            return;
        };
        if self.deadline_armed.get() == deadline {
            return;
        }
        let old = self.deadline.borrow_mut().take();
        drop(old);
        let generation = next_generation(&self.deadline_generation);
        self.deadline_armed.set(deadline);
        let Some(deadline) = deadline else {
            return;
        };
        let weak = Rc::downgrade(backend);
        let guard = driver.at(
            deadline,
            Box::new(move || {
                if let Some(backend) = weak.upgrade() {
                    let state = &backend.loop_state;
                    if state.deadline_generation.get() == generation {
                        state.deadline_armed.set(None);
                        let fired = state.deadline.borrow_mut().take();
                        drop(fired);
                    }
                }
                wake(&weak);
            }),
        );
        if self.deadline_generation.get() == generation && self.deadline_armed.get().is_some() {
            *self.deadline.borrow_mut() = Some(guard);
        } else {
            // It fired inside the call: superseded or done.
            drop(guard);
        }
    }

    /// Cancels every registration: the host's watch and timer, the driver's
    /// guards (`EmbeddedShell::drop`, section 7.3).
    pub(crate) fn stop(&self, host: &dyn Host) {
        self.stopped.set(true);
        if let Some(watch) = self.watch.take() {
            let _ = host.unwatch_fd(watch);
        }
        if let Some((timer, _)) = self.timer.take() {
            let _ = host.remove_timer(timer);
        }
        next_generation(&self.readable_generation);
        let readable = self.readable.borrow_mut().take();
        drop(readable);
        self.readable_armed.set(false);
        next_generation(&self.deadline_generation);
        let deadline = self.deadline.borrow_mut().take();
        drop(deadline);
        self.deadline_armed.set(None);
    }
}

/// Starts the next generation of `counter`; that generation.
fn next_generation(counter: &Cell<u64>) -> u64 {
    let generation = counter.get().wrapping_add(1);
    counter.set(generation);
    generation
}

/// A wake of the loop (a host callback or a driver wait): the backend's
/// end-of-call work, which dispatches and re-arms.
fn wake(backend: &Weak<Backend>) {
    let Some(backend) = backend.upgrade() else {
        return;
    };
    if backend.loop_state.stopped.get() {
        return;
    }
    backend.after_call();
}

/// `deadline` as a `CLOCK_MONOTONIC` time (the contract's timer unit).
fn monotonic_at(deadline: Instant) -> Duration {
    let now = Instant::now();
    let monotonic = crate::window::monotonic_now();
    match deadline.checked_duration_since(now) {
        Some(ahead) => monotonic + ahead,
        None => monotonic.saturating_sub(now.duration_since(deadline)),
    }
}
