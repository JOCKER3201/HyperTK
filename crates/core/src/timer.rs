//! HyperTK, no upstream counterpart: timers on `timerfd` (CLOCK_MONOTONIC).
//!
//! The loop keeps every timer in one deadline-ordered table and arms a single
//! `timerfd` for the earliest, so timers fire in deadline order (ties in
//! creation order) and a timer costs no file descriptor.

use std::cell::{Cell, RefCell};
use std::io;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use crate::event_loop::{EventLoop, Inner, instant_after};

/// The scheduling state of one timer.
#[derive(Clone, Copy, Default)]
struct TimerState {
    deadline: Option<Instant>,
    interval: Option<Duration>,
}

/// What the loop knows about a timer.
pub(crate) struct TimerShared {
    id: u64,
    owner: Weak<Inner>,
    state: Cell<TimerState>,
    callback: RefCell<Box<dyn FnMut()>>,
}

impl TimerShared {
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.state.get().deadline
    }

    pub(crate) fn state(&self) -> (Option<Instant>, Option<Duration>) {
        let state = self.state.get();
        (state.deadline, state.interval)
    }

    pub(crate) fn set_state(&self, deadline: Option<Instant>, interval: Option<Duration>) {
        self.state.set(TimerState { deadline, interval });
    }

    /// Runs the callback (not re-entrantly).
    pub(crate) fn call(&self) {
        if let Ok(mut callback) = self.callback.try_borrow_mut() {
            callback();
        }
    }
}

/// A timer of one loop. Stopped when created; dropping it stops it. The
/// callback runs on the loop's thread and may restart, stop or drop the
/// timer.
pub struct Timer {
    shared: Rc<TimerShared>,
}

impl Timer {
    /// Creates a stopped timer.
    pub fn new(event_loop: &EventLoop, callback: impl FnMut() + 'static) -> io::Result<Timer> {
        Ok(Timer::create(event_loop, callback))
    }

    /// The infallible constructor behind [`Timer::new`].
    pub(crate) fn create(event_loop: &EventLoop, callback: impl FnMut() + 'static) -> Timer {
        let inner = event_loop.inner();
        Timer {
            shared: Rc::new(TimerShared {
                id: inner.alloc_id(),
                owner: Rc::downgrade(inner),
                state: Cell::new(TimerState::default()),
                callback: RefCell::new(Box::new(callback)),
            }),
        }
    }

    fn schedule(&self, deadline: Instant, interval: Option<Duration>) {
        if let Some(owner) = self.shared.owner.upgrade() {
            owner.schedule_timer(&self.shared, deadline, interval);
        }
    }

    /// Fires once after `timeout` (restarts a running timer).
    pub fn start(&self, timeout: Duration) {
        self.schedule(instant_after(Instant::now(), timeout), None);
    }

    /// Fires once at `deadline` (at once when it passed).
    pub fn start_at(&self, deadline: Instant) {
        self.schedule(deadline, None);
    }

    /// Fires every `interval`, the first time after one interval; missed
    /// expirations are coalesced into one call. Intervals shorter than a
    /// microsecond count as one microsecond.
    pub fn start_repeating(&self, interval: Duration) {
        self.schedule(instant_after(Instant::now(), interval), Some(interval));
    }

    /// Stops the timer.
    pub fn stop(&self) {
        if let Some(owner) = self.shared.owner.upgrade() {
            owner.unschedule_timer(&self.shared);
        }
    }

    /// Whether the timer will fire.
    pub fn is_active(&self) -> bool {
        self.shared.deadline().is_some()
    }

    /// When it fires next.
    pub fn deadline(&self) -> Option<Instant> {
        self.shared.deadline()
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        self.stop();
    }
}
