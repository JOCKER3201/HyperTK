//! HyperTK, no upstream counterpart: the local executor.

mod common;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::thread;
use std::time::{Duration, Instant};

use common::{dispatch_until, watchdog};
use hypertk_core::{EventLoop, Timer, sleep, spawn_local, yield_now};

fn ms(milliseconds: u64) -> Duration {
    Duration::from_millis(milliseconds)
}

#[test]
fn block_on_returns_the_output() {
    let event_loop = EventLoop::new().unwrap();
    assert_eq!(event_loop.block_on(async { 6 * 7 }).unwrap(), 42);
}

#[test]
fn block_on_waits_for_a_timer() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let start = Instant::now();
    event_loop.block_on(sleep(ms(30))).unwrap();
    assert!(start.elapsed() >= ms(29));
}

#[test]
fn tasks_run_on_the_loop_thread() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let here = thread::current().id();
    let task = event_loop.spawn_local(async move { thread::current().id() });
    assert_eq!(event_loop.block_on(task).unwrap(), here);
}

#[test]
fn a_task_does_not_run_before_the_loop_does() {
    let event_loop = EventLoop::new().unwrap();
    let ran = Rc::new(Cell::new(false));
    let task = {
        let ran = ran.clone();
        event_loop.spawn_local(async move { ran.set(true) })
    };
    assert!(!ran.get());
    assert!(!task.is_finished());
    event_loop.dispatch(Some(ms(0))).unwrap();
    assert!(ran.get());
    assert!(task.is_finished());
}

#[test]
fn the_free_functions_use_the_threads_loop() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let value = event_loop
        .block_on(async {
            let inner = spawn_local(async {
                sleep(ms(5)).await;
                11
            });
            inner.await + 1
        })
        .unwrap();
    assert_eq!(value, 12);
}

#[test]
fn a_future_woken_by_the_async_io_reactor_runs_on_the_loop_thread() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let here = thread::current().id();
    let done = Rc::new(RefCell::new(None));
    let task = {
        let done = done.clone();
        event_loop.spawn_local(async move {
            // Woken from async-io's reactor thread, as zbus's futures are.
            async_io::Timer::after(ms(20)).await;
            *done.borrow_mut() = Some(thread::current().id());
        })
    };
    // The loop blocks in epoll until the reactor thread writes the eventfd.
    dispatch_until(&event_loop, || done.borrow().is_some());
    assert_eq!(*done.borrow(), Some(here));
    drop(task);
}

#[test]
fn block_on_is_woken_by_another_thread() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let value = event_loop
        .block_on(async {
            async_io::Timer::after(ms(20)).await;
            "woken"
        })
        .unwrap();
    assert_eq!(value, "woken");
}

#[test]
fn dropping_a_task_cancels_it() {
    struct Flag(Rc<Cell<bool>>);
    impl Drop for Flag {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }
    let event_loop = EventLoop::new().unwrap();
    let dropped = Rc::new(Cell::new(false));
    let polled = Rc::new(Cell::new(false));
    let task = {
        let flag = Flag(dropped.clone());
        let polled = polled.clone();
        event_loop.spawn_local(async move {
            let _flag = flag;
            polled.set(true);
            sleep(ms(10_000)).await;
        })
    };
    event_loop.dispatch(Some(ms(0))).unwrap();
    assert!(polled.get());
    assert!(!dropped.get());
    drop(task);
    event_loop.dispatch(Some(ms(0))).unwrap();
    assert!(dropped.get(), "the future was dropped with its handle");
}

#[test]
fn a_task_dropped_before_its_first_poll_never_runs() {
    let event_loop = EventLoop::new().unwrap();
    let ran = Rc::new(Cell::new(false));
    let task = {
        let ran = ran.clone();
        event_loop.spawn_local(async move { ran.set(true) })
    };
    drop(task);
    event_loop.dispatch(Some(ms(0))).unwrap();
    assert!(!ran.get());
}

#[test]
fn a_detached_task_runs_to_completion() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let done = Rc::new(Cell::new(false));
    {
        let done = done.clone();
        event_loop
            .spawn_local(async move {
                sleep(ms(10)).await;
                done.set(true);
            })
            .detach();
    }
    dispatch_until(&event_loop, || done.get());
}

#[test]
fn cancel_returns_the_output_of_a_finished_task() {
    let event_loop = EventLoop::new().unwrap();
    let finished = event_loop.spawn_local(async { "done" });
    event_loop.dispatch(Some(ms(0))).unwrap();
    assert!(finished.is_finished());
    assert_eq!(finished.cancel(), Some("done"));
    let pending = event_loop.spawn_local(async {
        sleep(ms(10_000)).await;
        "never"
    });
    event_loop.dispatch(Some(ms(0))).unwrap();
    assert!(!pending.is_finished());
    assert_eq!(pending.cancel(), None);
}

#[test]
fn yielding_lets_other_tasks_run() {
    let event_loop = EventLoop::new().unwrap();
    let order = Rc::new(RefCell::new(Vec::new()));
    for (name, steps) in [("a", ["a1", "a2"]), ("b", ["b1", "b2"])] {
        let order = order.clone();
        event_loop
            .spawn_local(async move {
                let _ = name;
                order.borrow_mut().push(steps[0]);
                yield_now().await;
                order.borrow_mut().push(steps[1]);
            })
            .detach();
    }
    event_loop.dispatch(Some(ms(0))).unwrap();
    // Tasks woken while the queue runs wait for the next iteration.
    assert_eq!(*order.borrow(), ["a1", "b1"]);
    event_loop.dispatch(Some(ms(0))).unwrap();
    assert_eq!(*order.borrow(), ["a1", "b1", "a2", "b2"]);
}

#[test]
fn sleeping_tasks_wake_in_order() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let order = Rc::new(RefCell::new(Vec::new()));
    for (label, delay) in [(2, 40), (0, 10), (1, 25)] {
        let order = order.clone();
        event_loop
            .spawn_local(async move {
                sleep(ms(delay)).await;
                order.borrow_mut().push(label);
            })
            .detach();
    }
    dispatch_until(&event_loop, || order.borrow().len() == 3);
    assert_eq!(*order.borrow(), [0, 1, 2]);
}

#[test]
fn a_dropped_sleep_cancels_its_timer() {
    let event_loop = EventLoop::new().unwrap();
    let mut sleeping = Box::pin(sleep(ms(10)));
    let waker = Waker::noop();
    assert_eq!(
        sleeping.as_mut().poll(&mut Context::from_waker(waker)),
        Poll::Pending
    );
    drop(sleeping);
    let end = Instant::now() + ms(30);
    while Instant::now() < end {
        event_loop.dispatch(Some(ms(10))).unwrap();
    }
}

/// A single-threaded async channel, the way a service would hand values
/// between two of its tasks.
struct Channel<T> {
    queue: RefCell<VecDeque<T>>,
    waker: RefCell<Option<Waker>>,
    closed: Cell<bool>,
}

impl<T> Channel<T> {
    fn new() -> Rc<Channel<T>> {
        Rc::new(Channel {
            queue: RefCell::new(VecDeque::new()),
            waker: RefCell::new(None),
            closed: Cell::new(false),
        })
    }

    fn send(&self, value: T) {
        self.queue.borrow_mut().push_back(value);
        if let Some(waker) = self.waker.borrow_mut().take() {
            waker.wake();
        }
    }

    fn close(&self) {
        self.closed.set(true);
        if let Some(waker) = self.waker.borrow_mut().take() {
            waker.wake();
        }
    }

    fn receive(self: &Rc<Self>) -> Receive<T> {
        Receive(self.clone())
    }
}

struct Receive<T>(Rc<Channel<T>>);

impl<T> Future for Receive<T> {
    type Output = Option<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<T>> {
        if let Some(value) = self.0.queue.borrow_mut().pop_front() {
            return Poll::Ready(Some(value));
        }
        if self.0.closed.get() {
            return Poll::Ready(None);
        }
        *self.0.waker.borrow_mut() = Some(cx.waker().clone());
        Poll::Pending
    }
}

#[test]
fn tasks_talk_through_an_async_channel() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let channel = Channel::new();
    let received = Rc::new(RefCell::new(Vec::new()));
    let consumer = {
        let channel = channel.clone();
        let received = received.clone();
        event_loop.spawn_local(async move {
            while let Some(value) = channel.receive().await {
                received.borrow_mut().push(value);
            }
            "closed"
        })
    };
    event_loop
        .spawn_local(async move {
            for value in 0..5 {
                channel.send(value);
                sleep(ms(2)).await;
            }
            channel.close();
        })
        .detach();
    assert_eq!(event_loop.block_on(consumer).unwrap(), "closed");
    assert_eq!(*received.borrow(), [0, 1, 2, 3, 4]);
}

/// A channel whose sending end lives on another thread: the consumer task is
/// woken through its `Waker`, which writes the loop's eventfd.
struct Remote<T> {
    queue: Mutex<(VecDeque<T>, Option<Waker>, bool)>,
}

struct RemoteReceive<T>(Arc<Remote<T>>);

impl<T> Future for RemoteReceive<T> {
    type Output = Option<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<T>> {
        let mut state = self.0.queue.lock().unwrap();
        if let Some(value) = state.0.pop_front() {
            return Poll::Ready(Some(value));
        }
        if state.2 {
            return Poll::Ready(None);
        }
        state.1 = Some(cx.waker().clone());
        Poll::Pending
    }
}

#[test]
fn a_task_is_woken_by_a_channel_fed_from_another_thread() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let remote = Arc::new(Remote {
        queue: Mutex::new((VecDeque::new(), None, false)),
    });
    let producer = {
        let remote = remote.clone();
        thread::spawn(move || {
            for value in 0..20u32 {
                thread::sleep(ms(1));
                let mut state = remote.queue.lock().unwrap();
                state.0.push_back(value);
                if let Some(waker) = state.1.take() {
                    waker.wake();
                }
            }
            let mut state = remote.queue.lock().unwrap();
            state.2 = true;
            if let Some(waker) = state.1.take() {
                waker.wake();
            }
        })
    };
    let sum = event_loop
        .block_on(async {
            let mut sum = 0;
            while let Some(value) = RemoteReceive(remote.clone()).await {
                sum += value;
            }
            sum
        })
        .unwrap();
    producer.join().unwrap();
    assert_eq!(sum, (0..20).sum::<u32>());
}

#[test]
fn block_on_gives_up_when_the_loop_is_asked_to_quit() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let timer = {
        let handle = event_loop.clone();
        Timer::new(&event_loop, move || handle.quit(9)).unwrap()
    };
    timer.start(ms(10));
    let error = event_loop
        .block_on(std::future::pending::<()>())
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::Interrupted);
    // The request stays for `run`.
    assert_eq!(event_loop.run().unwrap(), 9);
}

#[test]
#[should_panic(expected = "inside a callback")]
fn dispatch_cannot_be_nested() {
    let event_loop = EventLoop::new().unwrap();
    let handle = event_loop.clone();
    event_loop
        .add_idle(move || {
            let _ = handle.dispatch(Some(ms(0)));
        })
        .detach();
    event_loop.dispatch(Some(ms(0))).unwrap();
}

#[test]
#[should_panic(expected = "already running")]
fn run_cannot_be_nested() {
    let event_loop = EventLoop::new().unwrap();
    let handle = event_loop.clone();
    event_loop
        .add_idle(move || {
            let _ = handle.run();
        })
        .detach();
    event_loop.dispatch(Some(ms(0))).unwrap();
}

#[test]
#[should_panic(expected = "already running")]
fn block_on_cannot_be_nested() {
    let event_loop = EventLoop::new().unwrap();
    let handle = event_loop.clone();
    event_loop
        .add_idle(move || {
            let _ = handle.block_on(async {});
        })
        .detach();
    event_loop.dispatch(Some(ms(0))).unwrap();
}

#[test]
#[should_panic(expected = "no hypertk_core::EventLoop")]
fn spawn_local_needs_a_loop() {
    spawn_local(async {}).detach();
}

#[test]
fn the_loop_survives_a_panic_in_a_callback() {
    let event_loop = EventLoop::new().unwrap();
    event_loop.add_idle(|| panic!("callback failure")).detach();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = event_loop.dispatch(Some(ms(0)));
    }));
    assert!(result.is_err());
    // The guards were reset: the loop is usable again.
    event_loop.dispatch(Some(ms(0))).unwrap();
}

/// Compile-time checks of the auto traits the API promises.
mod auto_traits {
    use hypertk_core::{EventLoop, Registration, Sender, Sleep, Task, Timer, Waker};

    fn send_and_sync<T: Send + Sync>() {}

    /// Ambiguous (a compile error) for types that are `Send`.
    trait AmbiguousIfSend<A> {
        fn check() {}
    }
    impl<T: ?Sized> AmbiguousIfSend<()> for T {}
    impl<T: ?Sized + Send> AmbiguousIfSend<u8> for T {}

    macro_rules! not_send {
        ($type:ty) => {
            <$type as AmbiguousIfSend<_>>::check()
        };
    }

    #[test]
    fn waker_and_sender_cross_threads() {
        send_and_sync::<Waker>();
        send_and_sync::<Sender<String>>();
        send_and_sync::<Sender<Vec<u8>>>();
    }

    #[test]
    fn the_loop_and_its_objects_stay_on_their_thread() {
        not_send!(EventLoop);
        not_send!(Timer);
        not_send!(Registration);
        not_send!(Task<u32>);
        not_send!(Sleep);
    }
}

#[test]
fn futures_lite_combinators_run_on_the_loop() {
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    // A race between the loop's own timer and async-io's.
    let winner = event_loop
        .block_on(futures_lite::future::or(
            async {
                sleep(ms(10)).await;
                "loop"
            },
            async {
                async_io::Timer::after(ms(5_000)).await;
                "async-io"
            },
        ))
        .unwrap();
    assert_eq!(winner, "loop");
    let steps = event_loop
        .block_on(async {
            let mut steps = 0;
            for _ in 0..3 {
                futures_lite::future::yield_now().await;
                steps += 1;
            }
            steps
        })
        .unwrap();
    assert_eq!(steps, 3);
}
