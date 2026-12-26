//! HyperTK, no upstream counterpart: tests of the event loop's timers, idle
//! callbacks, fds, sources, wakers and channels.

mod common;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use common::{dispatch_until, pipe, watchdog};
use hypertk_core::{EventLoop, Interest, Readiness, Source, Timer};
use rustix::fd::AsFd;

fn ms(milliseconds: u64) -> Duration {
    Duration::from_millis(milliseconds)
}

#[test]
fn one_loop_per_thread() {
    let first = EventLoop::new().unwrap();
    assert_eq!(
        EventLoop::new().err().map(|error| error.kind()),
        Some(std::io::ErrorKind::AlreadyExists)
    );
    assert!(EventLoop::current().is_some());
    // A handle is the same loop, not a second one.
    let handle = first.clone();
    drop(first);
    assert!(EventLoop::current().is_some());
    drop(handle);
    assert!(EventLoop::current().is_none());
    let second = EventLoop::new().unwrap();
    assert!(!second.is_running());
}

#[test]
fn other_threads_have_their_own_loop() {
    let _main = EventLoop::new().unwrap();
    thread::spawn(|| {
        assert!(EventLoop::current().is_none());
        let _other = EventLoop::new().unwrap();
        assert!(EventLoop::current().is_some());
    })
    .join()
    .unwrap();
}

#[test]
fn timers_fire_in_deadline_order() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let fired = Rc::new(RefCell::new(Vec::new()));
    let timers: Vec<Timer> = [(3, 60), (1, 20), (2, 40), (0, 5)]
        .into_iter()
        .map(|(label, delay)| {
            let fired = fired.clone();
            let timer = Timer::new(&event_loop, move || fired.borrow_mut().push(label)).unwrap();
            timer.start(ms(delay));
            timer
        })
        .collect();
    assert!(timers.iter().all(Timer::is_active));
    dispatch_until(&event_loop, || fired.borrow().len() == 4);
    assert_eq!(*fired.borrow(), [0, 1, 2, 3]);
    assert!(timers.iter().all(|timer| !timer.is_active()));
}

#[test]
fn timers_due_together_keep_their_deadline_order() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let fired = Rc::new(RefCell::new(Vec::new()));
    let base = Instant::now();
    // All three deadlines are past when the loop first looks.
    let timers: Vec<Timer> = [(2, 3), (0, 1), (1, 2)]
        .into_iter()
        .map(|(label, offset)| {
            let fired = fired.clone();
            let timer = Timer::new(&event_loop, move || fired.borrow_mut().push(label)).unwrap();
            timer.start_at(base + ms(offset));
            timer
        })
        .collect();
    thread::sleep(ms(20));
    event_loop.dispatch(Some(ms(0))).unwrap();
    assert_eq!(*fired.borrow(), [0, 1, 2]);
    drop(timers);
}

#[test]
fn timer_start_reports_its_deadline() {
    let event_loop = EventLoop::new().unwrap();
    let timer = Timer::new(&event_loop, || {}).unwrap();
    assert!(!timer.is_active());
    assert_eq!(timer.deadline(), None);
    let before = Instant::now();
    timer.start(ms(500));
    let deadline = timer.deadline().unwrap();
    assert!(deadline >= before + ms(500));
    assert!(deadline <= Instant::now() + ms(500));
    timer.stop();
    assert!(!timer.is_active());
    assert_eq!(timer.deadline(), None);
}

#[test]
fn stopped_and_dropped_timers_do_not_fire() {
    let event_loop = EventLoop::new().unwrap();
    let count = Rc::new(Cell::new(0));
    let stopped = {
        let count = count.clone();
        Timer::new(&event_loop, move || count.set(count.get() + 1)).unwrap()
    };
    stopped.start(ms(10));
    stopped.stop();
    let dropped = {
        let count = count.clone();
        Timer::new(&event_loop, move || count.set(count.get() + 100)).unwrap()
    };
    dropped.start(ms(10));
    drop(dropped);
    let end = Instant::now() + ms(60);
    while Instant::now() < end {
        event_loop.dispatch(Some(ms(20))).unwrap();
    }
    assert_eq!(count.get(), 0);
}

#[test]
fn a_timer_can_restart_itself() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let count = Rc::new(Cell::new(0));
    let timer: Rc<RefCell<Option<Timer>>> = Rc::new(RefCell::new(None));
    let callback_timer = timer.clone();
    let callback_count = count.clone();
    *timer.borrow_mut() = Some(
        Timer::new(&event_loop, move || {
            callback_count.set(callback_count.get() + 1);
            if callback_count.get() < 4 {
                let timer = callback_timer.borrow();
                timer.as_ref().unwrap().start(ms(2));
            }
        })
        .unwrap(),
    );
    timer.borrow().as_ref().unwrap().start(ms(2));
    dispatch_until(&event_loop, || count.get() == 4);
    event_loop.dispatch(Some(ms(20))).unwrap();
    assert_eq!(count.get(), 4);
}

#[test]
fn a_timer_started_at_zero_in_its_callback_runs_next_iteration() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let count = Rc::new(Cell::new(0));
    let timer: Rc<RefCell<Option<Timer>>> = Rc::new(RefCell::new(None));
    let callback_timer = timer.clone();
    let callback_count = count.clone();
    *timer.borrow_mut() = Some(
        Timer::new(&event_loop, move || {
            callback_count.set(callback_count.get() + 1);
            callback_timer
                .borrow()
                .as_ref()
                .unwrap()
                .start(Duration::ZERO);
        })
        .unwrap(),
    );
    timer.borrow().as_ref().unwrap().start(Duration::ZERO);
    for expected in 1..=5 {
        event_loop.dispatch(Some(ms(50))).unwrap();
        assert_eq!(count.get(), expected, "one call per iteration");
    }
}

#[test]
fn a_timer_can_stop_a_later_timer_of_the_same_iteration() {
    let event_loop = EventLoop::new().unwrap();
    let fired = Rc::new(Cell::new(false));
    let victim = {
        let fired = fired.clone();
        Rc::new(Timer::new(&event_loop, move || fired.set(true)).unwrap())
    };
    let killer = {
        let victim = victim.clone();
        Timer::new(&event_loop, move || victim.stop()).unwrap()
    };
    let base = Instant::now();
    killer.start_at(base + ms(1));
    victim.start_at(base + ms(2));
    thread::sleep(ms(15));
    event_loop.dispatch(Some(ms(0))).unwrap();
    assert!(!fired.get());
    assert!(!victim.is_active());
}

#[test]
fn a_repeating_timer_coalesces_missed_expirations() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let calls: Rc<RefCell<Vec<Instant>>> = Rc::new(RefCell::new(Vec::new()));
    let timer = {
        let calls = calls.clone();
        Timer::new(&event_loop, move || {
            calls.borrow_mut().push(Instant::now());
            if calls.borrow().len() == 1 {
                // Stall for four and a half intervals.
                thread::sleep(ms(45));
            }
        })
        .unwrap()
    };
    timer.start_repeating(ms(10));
    assert!(timer.is_active());
    dispatch_until(&event_loop, || calls.borrow().len() == 3);
    timer.stop();
    let calls = calls.borrow();
    // The four expirations missed during the stall became one call, which
    // ran at once; the next one waited for the grid (5 ms later). Without
    // coalescing the call after it would follow back to back.
    assert!(calls[1] - calls[0] >= ms(45));
    assert!(calls[2] - calls[1] >= ms(2), "{:?}", calls[2] - calls[1]);
}

#[test]
fn a_repeating_timer_keeps_running_until_stopped() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let count = Rc::new(Cell::new(0));
    let timer = {
        let count = count.clone();
        Timer::new(&event_loop, move || count.set(count.get() + 1)).unwrap()
    };
    timer.start_repeating(ms(5));
    dispatch_until(&event_loop, || count.get() >= 5);
    assert!(timer.is_active());
    timer.stop();
    let seen = count.get();
    event_loop.dispatch(Some(ms(30))).unwrap();
    assert_eq!(count.get(), seen);
}

#[test]
fn start_at_in_the_past_fires_at_once() {
    let event_loop = EventLoop::new().unwrap();
    let fired = Rc::new(Cell::new(false));
    let timer = {
        let fired = fired.clone();
        Timer::new(&event_loop, move || fired.set(true)).unwrap()
    };
    timer.start_at(Instant::now() - ms(10));
    event_loop.dispatch(Some(ms(0))).unwrap();
    assert!(fired.get());
}

#[test]
fn dispatch_waits_at_most_its_timeout() {
    let event_loop = EventLoop::new().unwrap();
    let start = Instant::now();
    event_loop.dispatch(Some(ms(30))).unwrap();
    assert!(start.elapsed() >= ms(29));
    assert!(start.elapsed() < ms(2000));
}

#[test]
fn idle_callbacks_run_once_at_the_start_of_the_next_iteration() {
    let event_loop = EventLoop::new().unwrap();
    let count = Rc::new(Cell::new(0));
    let registration = {
        let count = count.clone();
        event_loop.add_idle(move || count.set(count.get() + 1))
    };
    assert!(registration.is_active());
    assert_eq!(count.get(), 0);
    event_loop.dispatch(Some(ms(0))).unwrap();
    assert_eq!(count.get(), 1);
    assert!(!registration.is_active());
    event_loop.dispatch(Some(ms(0))).unwrap();
    assert_eq!(count.get(), 1);
}

#[test]
fn an_idle_callback_added_by_an_idle_callback_makes_the_wait_non_blocking() {
    let event_loop = EventLoop::new().unwrap();
    let order = Rc::new(RefCell::new(Vec::new()));
    let inner = {
        let event_loop = event_loop.clone();
        let order = order.clone();
        event_loop.clone().add_idle(move || {
            order.borrow_mut().push("first");
            let order = order.clone();
            event_loop
                .add_idle(move || order.borrow_mut().push("second"))
                .detach();
        })
    };
    inner.detach();
    // `None` would block forever if the pending idle callback did not
    // make the wait non-blocking.
    event_loop.dispatch(None).unwrap();
    assert_eq!(*order.borrow(), ["first"]);
    event_loop.dispatch(Some(ms(0))).unwrap();
    assert_eq!(*order.borrow(), ["first", "second"]);
}

#[test]
fn a_dropped_idle_registration_cancels_it() {
    let event_loop = EventLoop::new().unwrap();
    let ran = Rc::new(Cell::new(false));
    let registration = {
        let ran = ran.clone();
        event_loop.add_idle(move || ran.set(true))
    };
    drop(registration);
    event_loop.dispatch(Some(ms(0))).unwrap();
    assert!(!ran.get());
}

#[test]
fn an_idle_callback_can_cancel_another() {
    let event_loop = EventLoop::new().unwrap();
    let ran = Rc::new(Cell::new(false));
    let slot: Rc<RefCell<Option<hypertk_core::Registration>>> = Rc::new(RefCell::new(None));
    // Registered first, so it runs first and removes the second.
    let canceller = {
        let slot = slot.clone();
        event_loop.add_idle(move || drop(slot.borrow_mut().take()))
    };
    let victim = {
        let ran = ran.clone();
        event_loop.add_idle(move || ran.set(true))
    };
    *slot.borrow_mut() = Some(victim);
    event_loop.dispatch(Some(ms(0))).unwrap();
    assert!(!ran.get());
    drop(canceller);
}

#[test]
fn fd_readiness_reaches_the_callback() {
    let event_loop = EventLoop::new().unwrap();
    let (read, write) = pipe();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let registration = {
        let seen = seen.clone();
        let reader = read.as_fd().try_clone_to_owned().unwrap();
        event_loop
            .add_fd(read.as_fd(), Interest::READABLE, move |readiness| {
                let mut byte = [0u8; 1];
                let count = rustix::io::read(&reader, &mut byte).unwrap();
                seen.borrow_mut().push((readiness, byte[0], count));
            })
            .unwrap()
    };
    event_loop.dispatch(Some(ms(10))).unwrap();
    assert!(seen.borrow().is_empty());
    rustix::io::write(&write, b"x").unwrap();
    event_loop.dispatch(Some(ms(1000))).unwrap();
    assert_eq!(*seen.borrow(), [(Readiness::READABLE, b'x', 1)]);
    assert!(registration.is_active());
    drop(registration);
}

#[test]
fn a_dropped_registration_stops_events_although_the_caller_keeps_the_fd() {
    let event_loop = EventLoop::new().unwrap();
    let (read, write) = pipe();
    let calls = Rc::new(Cell::new(0));
    let registration = {
        let calls = calls.clone();
        event_loop
            .add_fd(read.as_fd(), Interest::READABLE, move |_| {
                calls.set(calls.get() + 1)
            })
            .unwrap()
    };
    drop(registration);
    rustix::io::write(&write, b"x").unwrap();
    event_loop.dispatch(Some(ms(30))).unwrap();
    assert_eq!(calls.get(), 0);
    drop(read);
}

#[test]
fn set_interest_changes_what_wakes_the_loop() {
    let event_loop = EventLoop::new().unwrap();
    let (read, write) = pipe();
    rustix::io::write(&write, b"x").unwrap();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let registration = {
        let seen = seen.clone();
        event_loop
            .add_fd(read.as_fd(), Interest::NONE, move |readiness| {
                seen.borrow_mut().push(readiness);
            })
            .unwrap()
    };
    event_loop.dispatch(Some(ms(20))).unwrap();
    assert!(seen.borrow().is_empty(), "no interest, no events");
    event_loop
        .set_interest(&registration, Interest::READABLE)
        .unwrap();
    event_loop.dispatch(Some(ms(1000))).unwrap();
    assert_eq!(seen.borrow().len(), 1);
    assert!(seen.borrow()[0].contains(Readiness::READABLE));
    event_loop
        .set_interest(&registration, Interest::NONE)
        .unwrap();
    let before = seen.borrow().len();
    event_loop.dispatch(Some(ms(20))).unwrap();
    assert_eq!(seen.borrow().len(), before);
    // The write end of a pipe is writable.
    let writable = Rc::new(Cell::new(false));
    let registration = {
        let writable = writable.clone();
        event_loop
            .add_fd(write.as_fd(), Interest::WRITABLE, move |readiness| {
                if readiness.contains(Readiness::WRITABLE) {
                    writable.set(true);
                }
            })
            .unwrap()
    };
    event_loop.dispatch(Some(ms(1000))).unwrap();
    assert!(writable.get());
    drop(registration);
}

#[test]
fn set_interest_refuses_foreign_registrations() {
    let event_loop = EventLoop::new().unwrap();
    let idle = event_loop.add_idle(|| {});
    let error = event_loop
        .set_interest(&idle, Interest::READABLE)
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
}

#[test]
fn a_callback_can_remove_its_own_registration() {
    let event_loop = EventLoop::new().unwrap();
    let (read, write) = pipe();
    let slot: Rc<RefCell<Option<hypertk_core::Registration>>> = Rc::new(RefCell::new(None));
    let calls = Rc::new(Cell::new(0));
    let registration = {
        let slot = slot.clone();
        let calls = calls.clone();
        event_loop
            .add_fd(read.as_fd(), Interest::READABLE, move |_| {
                calls.set(calls.get() + 1);
                // The byte stays unread: a registration that was not removed
                // would call again.
                slot.borrow_mut().take();
            })
            .unwrap()
    };
    *slot.borrow_mut() = Some(registration);
    rustix::io::write(&write, b"x").unwrap();
    event_loop.dispatch(Some(ms(1000))).unwrap();
    event_loop.dispatch(Some(ms(20))).unwrap();
    assert_eq!(calls.get(), 1);
    assert!(slot.borrow().is_none());
}

#[test]
fn a_detached_registration_stays() {
    let event_loop = EventLoop::new().unwrap();
    let (read, write) = pipe();
    let calls = Rc::new(Cell::new(0));
    {
        let calls = calls.clone();
        let reader = read.as_fd().try_clone_to_owned().unwrap();
        event_loop
            .add_fd(read.as_fd(), Interest::READABLE, move |_| {
                let mut byte = [0u8; 1];
                let _ = rustix::io::read(&reader, &mut byte);
                calls.set(calls.get() + 1);
            })
            .unwrap()
            .detach();
    }
    for _ in 0..2 {
        rustix::io::write(&write, b"x").unwrap();
        event_loop.dispatch(Some(ms(1000))).unwrap();
    }
    assert_eq!(calls.get(), 2);
}

/// A source that records the protocol the loop follows.
struct Recorder {
    log: Rc<RefCell<Vec<String>>>,
    prepare_result: Rc<Cell<bool>>,
    interest: Rc<Cell<Option<Interest>>>,
    read: rustix::fd::OwnedFd,
}

impl Source for Recorder {
    fn prepare(&mut self) -> bool {
        self.log.borrow_mut().push("prepare".to_owned());
        self.prepare_result.get()
    }

    fn interest(&self) -> Option<Interest> {
        self.interest.get()
    }

    fn dispatch(&mut self, readiness: Readiness) {
        if readiness.contains(Readiness::READABLE) {
            let mut byte = [0u8; 8];
            let _ = rustix::io::read(&self.read, &mut byte);
        }
        self.log
            .borrow_mut()
            .push(format!("dispatch {}", readiness.0));
    }
}

#[test]
fn a_source_is_prepared_before_and_dispatched_after_every_wait() {
    let event_loop = EventLoop::new().unwrap();
    let (read, write) = pipe();
    let log = Rc::new(RefCell::new(Vec::new()));
    let prepare_result = Rc::new(Cell::new(false));
    let interest = Rc::new(Cell::new(None));
    let registration = event_loop
        .add_source(
            read.as_fd(),
            Interest::READABLE,
            Recorder {
                log: log.clone(),
                prepare_result: prepare_result.clone(),
                interest: interest.clone(),
                read: read.as_fd().try_clone_to_owned().unwrap(),
            },
        )
        .unwrap();
    // Nothing ready: dispatched with EMPTY after the timeout.
    event_loop.dispatch(Some(ms(10))).unwrap();
    assert_eq!(*log.borrow(), ["prepare", "dispatch 0"]);
    log.borrow_mut().clear();
    // Ready: dispatched with READABLE.
    rustix::io::write(&write, b"x").unwrap();
    event_loop.dispatch(Some(ms(1000))).unwrap();
    assert_eq!(*log.borrow(), ["prepare", "dispatch 1"]);
    log.borrow_mut().clear();
    drop(registration);
    event_loop.dispatch(Some(ms(5))).unwrap();
    assert!(log.borrow().is_empty(), "removed sources hear nothing");
    drop(read);
}

#[test]
fn a_source_with_work_keeps_the_loop_from_blocking() {
    let event_loop = EventLoop::new().unwrap();
    let (read, _write) = pipe();
    let log = Rc::new(RefCell::new(Vec::new()));
    let prepare_result = Rc::new(Cell::new(true));
    let _registration = event_loop
        .add_source(
            read.as_fd(),
            Interest::READABLE,
            Recorder {
                log: log.clone(),
                prepare_result,
                interest: Rc::new(Cell::new(None)),
                read: read.as_fd().try_clone_to_owned().unwrap(),
            },
        )
        .unwrap();
    // `None` would block forever without the source's work.
    let start = Instant::now();
    event_loop.dispatch(None).unwrap();
    assert!(start.elapsed() < ms(1000));
    assert_eq!(*log.borrow(), ["prepare", "dispatch 0"]);
}

#[test]
fn a_source_chooses_its_interest_per_wait() {
    let event_loop = EventLoop::new().unwrap();
    let (read, write) = pipe();
    rustix::io::write(&write, b"x").unwrap();
    let log = Rc::new(RefCell::new(Vec::new()));
    let interest = Rc::new(Cell::new(Some(Interest::NONE)));
    let _registration = event_loop
        .add_source(
            read.as_fd(),
            Interest::READABLE,
            Recorder {
                log: log.clone(),
                prepare_result: Rc::new(Cell::new(false)),
                interest: interest.clone(),
                read: read.as_fd().try_clone_to_owned().unwrap(),
            },
        )
        .unwrap();
    event_loop.dispatch(Some(ms(10))).unwrap();
    assert_eq!(
        *log.borrow(),
        ["prepare", "dispatch 0"],
        "readable data was ignored"
    );
    log.borrow_mut().clear();
    interest.set(Some(Interest::READABLE));
    event_loop.dispatch(Some(ms(1000))).unwrap();
    assert_eq!(*log.borrow(), ["prepare", "dispatch 1"]);
}

#[test]
fn a_waker_wakes_the_loop_from_another_thread() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let count = Rc::new(Cell::new(0));
    let (waker, registration) = {
        let count = count.clone();
        event_loop
            .waker(move || count.set(count.get() + 1))
            .unwrap()
    };
    let remote = waker.clone();
    let worker = thread::spawn(move || {
        thread::sleep(ms(20));
        remote.wake();
    });
    // Blocks until the other thread wakes it.
    event_loop.dispatch(None).unwrap();
    worker.join().unwrap();
    assert_eq!(count.get(), 1);
    drop(registration);
    waker.wake();
    event_loop.dispatch(Some(ms(10))).unwrap();
    assert_eq!(count.get(), 1, "a removed waker is silent");
}

#[test]
fn many_wakes_run_the_callback_once() {
    let event_loop = EventLoop::new().unwrap();
    let count = Rc::new(Cell::new(0));
    let (waker, _registration) = {
        let count = count.clone();
        event_loop
            .waker(move || count.set(count.get() + 1))
            .unwrap()
    };
    for _ in 0..10 {
        waker.wake();
    }
    event_loop.dispatch(Some(ms(1000))).unwrap();
    assert_eq!(count.get(), 1);
    event_loop.dispatch(Some(ms(10))).unwrap();
    assert_eq!(count.get(), 1);
}

#[test]
fn a_channel_delivers_in_order_from_many_threads() {
    const THREADS: usize = 4;
    const PER_THREAD: usize = 250;
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let received: Rc<RefCell<Vec<(usize, usize)>>> = Rc::new(RefCell::new(Vec::new()));
    let (sender, registration) = {
        let received = received.clone();
        event_loop
            .channel(move |value: (usize, usize)| received.borrow_mut().push(value))
            .unwrap()
    };
    let workers: Vec<_> = (0..THREADS)
        .map(|thread_index| {
            let sender = sender.clone();
            thread::spawn(move || {
                for sequence in 0..PER_THREAD {
                    sender.send((thread_index, sequence)).unwrap();
                }
            })
        })
        .collect();
    dispatch_until(&event_loop, || {
        received.borrow().len() == THREADS * PER_THREAD
    });
    for worker in workers {
        worker.join().unwrap();
    }
    let received = received.borrow();
    for thread_index in 0..THREADS {
        let own: Vec<usize> = received
            .iter()
            .filter(|(from, _)| *from == thread_index)
            .map(|(_, sequence)| *sequence)
            .collect();
        assert_eq!(own, (0..PER_THREAD).collect::<Vec<_>>());
    }
    drop(registration);
}

#[test]
fn a_channel_gives_values_back_when_the_loop_side_is_gone() {
    let event_loop = EventLoop::new().unwrap();
    let (sender, registration) = event_loop.channel(|_: String| {}).unwrap();
    assert!(sender.send("kept".to_owned()).is_ok());
    drop(registration);
    assert_eq!(
        sender.send("returned".to_owned()),
        Err("returned".to_owned())
    );
    let clone = sender.clone();
    assert_eq!(clone.send("again".to_owned()), Err("again".to_owned()));
}

#[test]
fn channel_values_are_dropped_with_the_loop_side() {
    struct Counted(Arc<AtomicUsize>);
    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let event_loop = EventLoop::new().unwrap();
    let dropped = Arc::new(AtomicUsize::new(0));
    let (sender, registration) = event_loop.channel(|_: Counted| {}).unwrap();
    for _ in 0..3 {
        assert!(sender.send(Counted(dropped.clone())).is_ok());
    }
    drop(registration);
    assert_eq!(dropped.load(Ordering::SeqCst), 3);
}

#[test]
fn a_channel_callback_may_send_to_itself() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let total = Rc::new(Cell::new(0u32));
    let slot: Rc<RefCell<Option<hypertk_core::Sender<u32>>>> = Rc::new(RefCell::new(None));
    let (sender, _registration) = {
        let total = total.clone();
        let slot = slot.clone();
        event_loop
            .channel(move |value: u32| {
                total.set(total.get() + value);
                if value > 1 {
                    let _ = slot.borrow().as_ref().unwrap().send(value - 1);
                }
            })
            .unwrap()
    };
    *slot.borrow_mut() = Some(sender.clone());
    sender.send(4).unwrap();
    dispatch_until(&event_loop, || total.get() == 4 + 3 + 2 + 1);
}

#[test]
fn run_returns_the_quit_code() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let timer = {
        let event_loop = event_loop.clone();
        Timer::new(&event_loop.clone(), move || {
            assert!(event_loop.is_running());
            event_loop.quit(7);
        })
        .unwrap()
    };
    timer.start(ms(5));
    assert!(!event_loop.is_running());
    assert_eq!(event_loop.run().unwrap(), 7);
    assert!(!event_loop.is_running());
    // The loop can run again.
    timer.start(ms(5000));
    event_loop.quit(3);
    assert_eq!(
        event_loop.run().unwrap(),
        3,
        "a quit before run returns at once"
    );
    assert!(timer.is_active());
}

#[test]
fn a_quit_from_an_idle_callback_does_not_wait_for_the_next_event() {
    // A window's frame handler runs on the idle queue and may quit; the
    // iteration must not then block in epoll_wait until some later event
    // (here a timer 5 s away).
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let late = {
        let event_loop = event_loop.clone();
        Timer::new(&event_loop.clone(), move || event_loop.quit(2)).unwrap()
    };
    late.start(ms(5000));
    {
        let event_loop = event_loop.clone();
        event_loop
            .clone()
            .add_idle(move || event_loop.quit(0))
            .detach();
    }
    let start = Instant::now();
    assert_eq!(event_loop.run().unwrap(), 0);
    assert!(start.elapsed() < ms(1000), "{:?}", start.elapsed());
}
