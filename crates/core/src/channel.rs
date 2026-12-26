//! HyperTK, no upstream counterpart: eventfd wakers and channels from
//! worker threads to a loop.

use std::collections::VecDeque;
use std::io;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use rustix::event::{EventfdFlags, eventfd};

/// Adds one to an eventfd's counter; a full counter already wakes.
pub(crate) fn notify_fd(fd: &OwnedFd) {
    let _ = rustix::io::write(fd, &1u64.to_ne_bytes());
}

/// Reads an eventfd or timerfd to reset its readiness.
pub(crate) fn drain_fd(fd: &OwnedFd) {
    let mut buffer = [0u8; 8];
    let _ = rustix::io::read(fd, &mut buffer);
}

fn new_eventfd() -> io::Result<OwnedFd> {
    Ok(eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?)
}

/// Wakes a loop from any thread (writes its eventfd). `Send + Sync + Clone`.
#[derive(Clone)]
pub struct Waker {
    inner: Arc<OwnedFd>,
}

impl Waker {
    pub(crate) fn new() -> io::Result<Waker> {
        Ok(Waker {
            inner: Arc::new(new_eventfd()?),
        })
    }

    pub(crate) fn fd(&self) -> &OwnedFd {
        &self.inner
    }

    pub(crate) fn reset(&self) {
        drain_fd(&self.inner);
    }

    /// Wakes the loop; the waker's callback runs once there, however often
    /// this was called since the last run.
    pub fn wake(&self) {
        notify_fd(&self.inner);
    }
}

/// What the sending and the receiving end share.
struct Shared<T> {
    fd: OwnedFd,
    queue: Mutex<VecDeque<T>>,
    closed: AtomicBool,
}

impl<T> Shared<T> {
    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<T>> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The sending end of [`crate::EventLoop::channel`]. `Send` and `Clone`
/// when `T: Send`.
pub struct Sender<T> {
    shared: Arc<Shared<T>>,
}

impl<T> Sender<T> {
    pub(crate) fn fd(&self) -> &OwnedFd {
        &self.shared.fd
    }
}

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        Sender {
            shared: self.shared.clone(),
        }
    }
}

impl<T: Send> Sender<T> {
    /// Queues `value` and wakes the loop. Gives the value back when the
    /// loop side (its [`crate::Registration`]) is gone.
    pub fn send(&self, value: T) -> Result<(), T> {
        if self.shared.closed.load(Ordering::Acquire) {
            return Err(value);
        }
        self.shared.lock().push_back(value);
        notify_fd(&self.shared.fd);
        Ok(())
    }
}

/// The loop's end: owned by the fd callback, so that removing the
/// registration closes the channel.
pub(crate) struct Receiver<T> {
    shared: Arc<Shared<T>>,
    callback: Box<dyn FnMut(T)>,
}

impl<T> Receiver<T> {
    /// Hands every queued value to the callback, in order.
    pub(crate) fn drain(&mut self) {
        // Reset first: a value sent after the take wakes the loop again.
        drain_fd(&self.shared.fd);
        let batch = std::mem::take(&mut *self.shared.lock());
        for value in batch {
            (self.callback)(value);
        }
    }
}

impl<T> Drop for Receiver<T> {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Release);
        let pending = std::mem::take(&mut *self.shared.lock());
        drop(pending);
    }
}

/// A new channel: the sending end and the loop's end.
pub(crate) fn pair<T: Send + 'static>(
    callback: impl FnMut(T) + 'static,
) -> io::Result<(Sender<T>, Receiver<T>)> {
    let shared = Arc::new(Shared {
        fd: new_eventfd()?,
        queue: Mutex::new(VecDeque::new()),
        closed: AtomicBool::new(false),
    });
    Ok((
        Sender {
            shared: shared.clone(),
        },
        Receiver {
            shared,
            callback: Box::new(callback),
        },
    ))
}
