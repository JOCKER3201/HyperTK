//! HyperTK, no upstream counterpart: the local executor (built on
//! `async-task`; runnables are queued from any thread and the loop's eventfd
//! is written, then they run on the loop's thread).

use std::collections::VecDeque;
use std::future::{self, Future};
use std::io;
use std::marker::PhantomData;
use std::mem;
use std::os::fd::OwnedFd;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Waker};
use std::thread::{self, ThreadId};
use std::time::Duration;

use async_task::Runnable;
use rustix::event::{EventfdFlags, eventfd};

use crate::channel::{drain_fd, notify_fd};
use crate::event_loop::EventLoop;
use crate::timer::Timer;

/// The part of the executor that other threads touch: the queue of runnable
/// tasks and the eventfd that wakes the loop.
pub(crate) struct ExecShared {
    queue: Mutex<VecDeque<Runnable>>,
    fd: OwnedFd,
    closed: AtomicBool,
    owner: ThreadId,
}

impl ExecShared {
    pub(crate) fn new() -> io::Result<ExecShared> {
        Ok(ExecShared {
            queue: Mutex::new(VecDeque::new()),
            fd: eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?,
            closed: AtomicBool::new(false),
            owner: thread::current().id(),
        })
    }

    pub(crate) fn fd(&self) -> &OwnedFd {
        &self.fd
    }

    /// Wakes the loop (also from other threads).
    pub(crate) fn notify(&self) {
        notify_fd(&self.fd);
    }

    /// Resets the eventfd after a wake-up.
    pub(crate) fn drain(&self) {
        drain_fd(&self.fd);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<Runnable>> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Called from any thread by a task's waker.
    fn push(&self, runnable: Runnable) {
        if self.closed.load(Ordering::Acquire) {
            // The loop is gone. A local task's future must be dropped on its
            // own thread: elsewhere the runnable is leaked instead.
            if thread::current().id() == self.owner {
                drop(runnable);
            } else {
                mem::forget(runnable);
            }
            return;
        }
        self.lock().push_back(runnable);
        self.notify();
    }

    pub(crate) fn has_work(&self) -> bool {
        !self.lock().is_empty()
    }

    /// The runnables queued so far; tasks woken while these run go to the
    /// next iteration.
    pub(crate) fn take_queue(&self) -> VecDeque<Runnable> {
        mem::take(&mut *self.lock())
    }

    /// Stops accepting runnables and drops the queued ones (on the loop's
    /// thread, where their futures live).
    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Release);
        let queued = self.take_queue();
        drop(queued);
    }

    pub(crate) fn spawn_local<F: Future + 'static>(self: &Arc<Self>, future: F) -> Task<F::Output> {
        let shared = self.clone();
        let (runnable, task) = async_task::spawn_local(future, move |runnable: Runnable| {
            shared.push(runnable);
        });
        runnable.schedule();
        Task {
            inner: task,
            _not_send: PhantomData,
        }
    }
}

/// A spawned task. Awaiting it gives the output; dropping it cancels the
/// task; [`Task::detach`] lets it run to completion unobserved.
#[must_use = "dropping a Task cancels it"]
pub struct Task<T> {
    inner: async_task::Task<T>,
    _not_send: PhantomData<Rc<()>>,
}

impl<T> Task<T> {
    /// Lets the task run without a handle.
    pub fn detach(self) {
        self.inner.detach();
    }

    /// Cancels the task now; returns its output if it had finished.
    pub fn cancel(self) -> Option<T> {
        let mut task = self.inner;
        if !task.is_finished() {
            // Dropping the handle cancels the task.
            return None;
        }
        let mut cx = Context::from_waker(Waker::noop());
        match Pin::new(&mut task).poll(&mut cx) {
            Poll::Ready(output) => Some(output),
            Poll::Pending => None,
        }
    }

    /// Whether the task has finished.
    pub fn is_finished(&self) -> bool {
        self.inner.is_finished()
    }
}

impl<T> Future for Task<T> {
    type Output = T;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        Pin::new(&mut self.get_mut().inner).poll(cx)
    }
}

/// Spawns on the calling thread's loop ([`crate::EventLoop::spawn_local`]).
/// Panics when the thread has no loop.
pub fn spawn_local<F: Future + 'static>(future: F) -> Task<F::Output> {
    current_loop().spawn_local(future)
}

/// A future that completes after `duration` (a timer of the calling
/// thread's loop, started now; panics when the thread has no loop).
pub fn sleep(duration: Duration) -> Sleep {
    let state = Rc::new(SleepState {
        done: std::cell::Cell::new(false),
        waker: std::cell::RefCell::new(None),
    });
    let notified = state.clone();
    let timer = Timer::create(&current_loop(), move || {
        notified.done.set(true);
        let waker = notified.waker.borrow_mut().take();
        if let Some(waker) = waker {
            waker.wake();
        }
    });
    timer.start(duration);
    Sleep {
        state,
        _timer: timer,
    }
}

fn current_loop() -> EventLoop {
    EventLoop::current().expect("this thread has no hypertk_core::EventLoop")
}

struct SleepState {
    done: std::cell::Cell<bool>,
    waker: std::cell::RefCell<Option<Waker>>,
}

/// The future of [`sleep`].
pub struct Sleep {
    state: Rc<SleepState>,
    _timer: Timer,
}

impl Future for Sleep {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.state.done.get() {
            return Poll::Ready(());
        }
        let mut slot = self.state.waker.borrow_mut();
        match slot.as_mut() {
            Some(waker) => waker.clone_from(cx.waker()),
            None => *slot = Some(cx.waker().clone()),
        }
        Poll::Pending
    }
}

/// Yields once to the other tasks and sources of the loop.
pub async fn yield_now() {
    let mut yielded = false;
    future::poll_fn(|cx| {
        if yielded {
            Poll::Ready(())
        } else {
            yielded = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await;
}
