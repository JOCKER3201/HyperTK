//! HyperTK, no upstream counterpart: the toolkit's `Timer` (QML `Timer`).
//! Group A (tk-items).
//!
//! On a `hypertk_core::Timer` of the current event loop. Semantics (QML's):
//! `running` true starts the countdown of `interval` (and emits
//! `triggered` at once when `triggered_on_start`); when it expires,
//! `running` becomes false unless `repeat`, then `triggered` is emitted
//! inside a batch. Changing `interval` while running restarts the
//! countdown. `start`/`stop` set `running`; `restart` stops and starts.
//! Dropping the last handle stops it. A timer started on a thread without
//! an event loop logs a warning and never fires.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::Duration;

use hypertk_core::EventLoop;

use crate::reactive::{Prop, Signal, batch};

/// The props of a [`Timer`].
pub struct TimerData {
    /// The interval (default 1000 ms).
    pub interval: Prop<Duration>,
    /// Whether it runs (default false).
    pub running: Prop<bool>,
    /// Whether it repeats (default false).
    pub repeat: Prop<bool>,
    /// Emit `triggered` when started (default false).
    pub triggered_on_start: Prop<bool>,
    /// Emitted on expiry.
    pub triggered: Signal<()>,
    countdown: RefCell<Option<hypertk_core::Timer>>,
    this: Weak<TimerData>,
}

impl TimerData {
    /// (Re)starts the countdown of `interval`.
    fn start_countdown(&self) {
        let interval = self.interval.get_untracked();
        let repeat = self.repeat.get_untracked();
        let mut countdown = self.countdown.borrow_mut();
        if countdown.is_none() {
            let Some(event_loop) = EventLoop::current() else {
                log::warn!("Timer: no event loop on this thread; it never fires");
                return;
            };
            let weak = self.this.clone();
            match hypertk_core::Timer::new(&event_loop, move || {
                if let Some(timer) = weak.upgrade() {
                    timer.expired();
                }
            }) {
                Ok(timer) => *countdown = Some(timer),
                Err(e) => {
                    log::warn!("Timer: {e}");
                    return;
                }
            }
        }
        if let Some(timer) = countdown.as_ref() {
            if repeat {
                timer.start_repeating(interval);
            } else {
                timer.start(interval);
            }
        }
    }

    fn stop_countdown(&self) {
        if let Some(timer) = self.countdown.borrow().as_ref() {
            timer.stop();
        }
    }

    fn started(&self) {
        self.start_countdown();
        if self.triggered_on_start.get_untracked() {
            self.triggered.emit(());
        }
    }

    fn expired(&self) {
        batch(|| {
            if self.repeat.get_untracked() {
                let active = self
                    .countdown
                    .borrow()
                    .as_ref()
                    .is_some_and(hypertk_core::Timer::is_active);
                if !active {
                    // Repeat was turned on while a single shot ran.
                    self.start_countdown();
                }
            } else {
                self.running.set(false);
            }
            self.triggered.emit(());
        });
    }
}

/// A timer (QML `Timer`). Cheap to clone (shared).
#[derive(Clone)]
pub struct Timer(Rc<TimerData>);

impl std::ops::Deref for Timer {
    type Target = TimerData;
    fn deref(&self) -> &TimerData {
        &self.0
    }
}

impl Timer {
    /// A stopped timer of 1000 ms.
    pub fn new() -> Timer {
        let data = Rc::new_cyclic(|this| TimerData {
            interval: Prop::new(Duration::from_millis(1000)),
            running: Prop::new(false),
            repeat: Prop::new(false),
            triggered_on_start: Prop::new(false),
            triggered: Signal::new(),
            countdown: RefCell::new(None),
            this: this.clone(),
        });
        let weak = Rc::downgrade(&data);
        data.running
            .on_change(move |&running| {
                if let Some(timer) = weak.upgrade() {
                    if running {
                        timer.started();
                    } else {
                        timer.stop_countdown();
                    }
                }
            })
            .detach();
        let weak = Rc::downgrade(&data);
        data.interval
            .on_change(move |_| {
                if let Some(timer) = weak.upgrade()
                    && timer.running.get_untracked()
                {
                    timer.start_countdown();
                }
            })
            .detach();
        let weak = Rc::downgrade(&data);
        data.repeat
            .on_change(move |_| {
                if let Some(timer) = weak.upgrade()
                    && timer.running.get_untracked()
                {
                    let active = timer
                        .countdown
                        .borrow()
                        .as_ref()
                        .is_some_and(hypertk_core::Timer::is_active);
                    if !active {
                        timer.start_countdown();
                    }
                }
            })
            .detach();
        Timer(data)
    }

    /// A stopped timer of `interval`.
    pub fn with_interval(interval: Duration) -> Timer {
        let timer = Timer::new();
        timer.interval.set(interval);
        timer
    }

    /// `running = true`.
    pub fn start(&self) {
        self.running.set(true);
    }

    /// `running = false`.
    pub fn stop(&self) {
        self.running.set(false);
    }

    /// Stops and starts.
    pub fn restart(&self) {
        batch(|| {
            if self.running.get_untracked() {
                self.started();
            } else {
                self.running.set(true);
            }
        });
    }
}

impl Default for Timer {
    fn default() -> Self {
        Timer::new()
    }
}

#[cfg(test)]
mod tests {
    // QML Timer semantics (Qt documentation "Timer"), on real event loops
    // with bounded runs: every case runs on its own thread with its own
    // loop and a watchdog that ends the run.

    use std::cell::Cell;
    use std::time::Instant;

    use super::*;

    /// Runs `body` on a fresh thread with an event loop that quits after
    /// `limit` (the watchdog); returns the loop's exit code (0 when `body`
    /// quit it).
    fn with_loop(limit: Duration, body: impl FnOnce(&EventLoop) + Send + 'static) {
        std::thread::spawn(move || {
            let event_loop = EventLoop::new().expect("event loop");
            let quit = event_loop.clone();
            let watchdog = hypertk_core::Timer::new(&event_loop, move || quit.quit(0)).unwrap();
            watchdog.start(limit);
            body(&event_loop);
        })
        .join()
        .expect("the timer test thread");
    }

    #[test]
    fn single_shot_triggers_once_and_stops() {
        with_loop(Duration::from_millis(300), |event_loop| {
            let timer = Timer::with_interval(Duration::from_millis(20));
            let count = Rc::new(Cell::new(0));
            let _sub = {
                let count = count.clone();
                timer.triggered.connect(move |_| count.set(count.get() + 1))
            };
            timer.start();
            assert!(timer.running.get());
            event_loop.run().unwrap();
            assert_eq!(count.get(), 1);
            assert!(!timer.running.get(), "running is false after a single shot");
        });
    }

    #[test]
    fn repeating_until_stopped() {
        with_loop(Duration::from_secs(5), |event_loop| {
            let timer = Timer::with_interval(Duration::from_millis(10));
            timer.repeat.set(true);
            let count = Rc::new(Cell::new(0));
            let _sub = {
                let (count, timer2, quit) = (count.clone(), timer.clone(), event_loop.clone());
                timer.triggered.connect(move |_| {
                    count.set(count.get() + 1);
                    if count.get() == 3 {
                        timer2.stop();
                        quit.quit(0);
                    }
                })
            };
            timer.start();
            event_loop.run().unwrap();
            assert_eq!(count.get(), 3);
            assert!(!timer.running.get());
        });
    }

    #[test]
    fn triggered_on_start_emits_at_once() {
        with_loop(Duration::from_millis(100), |event_loop| {
            let timer = Timer::with_interval(Duration::from_secs(60));
            timer.triggered_on_start.set(true);
            let count = Rc::new(Cell::new(0));
            let _sub = {
                let count = count.clone();
                timer.triggered.connect(move |_| count.set(count.get() + 1))
            };
            timer.start();
            assert_eq!(count.get(), 1);
            event_loop.run().unwrap();
            assert_eq!(count.get(), 1, "the interval has not passed");
            timer.restart();
            assert_eq!(count.get(), 2, "a restart is a start");
        });
    }

    #[test]
    fn an_interval_change_while_running_restarts_the_countdown() {
        with_loop(Duration::from_secs(5), |event_loop| {
            let timer = Timer::with_interval(Duration::from_millis(400));
            let fired_at = Rc::new(Cell::new(None));
            let start = Instant::now();
            let _sub = {
                let (fired_at, quit) = (fired_at.clone(), event_loop.clone());
                timer.triggered.connect(move |_| {
                    fired_at.set(Some(start.elapsed()));
                    quit.quit(0);
                })
            };
            timer.start();
            let shorten = {
                let timer = timer.clone();
                hypertk_core::Timer::new(event_loop, move || {
                    timer.interval.set(Duration::from_millis(30));
                })
                .unwrap()
            };
            shorten.start(Duration::from_millis(50));
            event_loop.run().unwrap();
            let fired = fired_at.get().expect("it fired");
            // 50 ms, then a new 30 ms countdown: well before 400 ms.
            assert!(fired >= Duration::from_millis(75), "{fired:?}");
            assert!(fired < Duration::from_millis(350), "{fired:?}");
        });
    }

    #[test]
    fn dropping_the_last_handle_stops_it() {
        with_loop(Duration::from_millis(150), |event_loop| {
            let count = Rc::new(Cell::new(0));
            {
                let timer = Timer::with_interval(Duration::from_millis(10));
                let count = count.clone();
                timer
                    .triggered
                    .connect(move |_| count.set(count.get() + 1))
                    .detach();
                timer.start();
            }
            event_loop.run().unwrap();
            assert_eq!(count.get(), 0);
        });
    }
}
