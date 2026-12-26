//! HyperTK, no upstream counterpart: helpers shared by the notification
//! server, the tray and the menu client (crate-private).
//!
//! - [`Callbacks`]: subscriber lists following `docs/API.md` section 2.
//! - [`Serial`]: runs futures one after the other on the local executor, in
//!   the order they were pushed; signals and events that must reach the bus
//!   in the order the calls happened go through it.
//! - [`value`]: conversions from `zvariant::Value`s received in hints and
//!   properties, which clients fill in with all kinds of integer widths.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::task::{Poll, Waker};

use hypertk_core::{Subscription, spawn_local};

type Callback<T> = Rc<RefCell<dyn FnMut(&T)>>;

/// Callbacks in subscription order. Emitting clones the list first, so a
/// callback may subscribe, unsubscribe or drop the owner; a callback that is
/// re-entered while it runs is skipped (logged), never called recursively.
pub(crate) struct Callbacks<T: ?Sized + 'static> {
    list: RefCell<Vec<(u64, Callback<T>)>>,
    next: Cell<u64>,
}

impl<T: ?Sized + 'static> Callbacks<T> {
    pub(crate) fn new() -> Rc<Callbacks<T>> {
        Rc::new(Callbacks {
            list: RefCell::new(Vec::new()),
            next: Cell::new(1),
        })
    }

    pub(crate) fn subscribe(self: &Rc<Self>, callback: impl FnMut(&T) + 'static) -> Subscription {
        let id = self.next.get();
        self.next.set(id + 1);
        let callback: Callback<T> = Rc::new(RefCell::new(callback));
        self.list.borrow_mut().push((id, callback));
        let weak: Weak<Callbacks<T>> = Rc::downgrade(self);
        Subscription::new(move || {
            if let Some(callbacks) = weak.upgrade() {
                let removed = {
                    let mut list = callbacks.list.borrow_mut();
                    list.iter()
                        .position(|(other, _)| *other == id)
                        .map(|index| list.remove(index))
                };
                drop(removed);
            }
        })
    }

    pub(crate) fn emit(&self, value: &T) {
        let snapshot: Vec<(u64, Callback<T>)> = self.list.borrow().clone();
        for (id, callback) in snapshot {
            let still = self.list.borrow().iter().any(|(other, _)| *other == id);
            if !still {
                continue;
            }
            match callback.try_borrow_mut() {
                Ok(mut callback) => callback(value),
                Err(_) => log::warn!("a callback was re-entered; skipped"),
            }
        }
    }
}

type Job = Pin<Box<dyn Future<Output = ()>>>;

struct SerialShared {
    queue: RefCell<VecDeque<Job>>,
    waker: RefCell<Option<Waker>>,
    closed: Cell<bool>,
}

impl SerialShared {
    fn wake(&self) {
        let waker = self.waker.borrow_mut().take();
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

/// Runs pushed futures one at a time, in order, on the thread's local
/// executor. Dropping the `Serial` lets the futures already pushed finish
/// (a menu closed right before its handle is dropped still sends the
/// event); the pump then ends.
pub(crate) struct Serial {
    shared: Rc<SerialShared>,
}

impl Serial {
    /// Starts the pump; needs the thread's event loop.
    pub(crate) fn new() -> Serial {
        let shared = Rc::new(SerialShared {
            queue: RefCell::new(VecDeque::new()),
            waker: RefCell::new(None),
            closed: Cell::new(false),
        });
        let pump = shared.clone();
        spawn_local(async move {
            loop {
                let next = poll_fn(|cx| {
                    if let Some(job) = pump.queue.borrow_mut().pop_front() {
                        return Poll::Ready(Some(job));
                    }
                    if pump.closed.get() {
                        return Poll::Ready(None);
                    }
                    *pump.waker.borrow_mut() = Some(cx.waker().clone());
                    Poll::Pending
                })
                .await;
                match next {
                    Some(job) => job.await,
                    None => break,
                }
            }
        })
        .detach();
        Serial { shared }
    }

    /// Queues a future behind the ones before it.
    pub(crate) fn push(&self, job: impl Future<Output = ()> + 'static) {
        self.shared.queue.borrow_mut().push_back(Box::pin(job));
        self.shared.wake();
    }

    /// Resolves once everything pushed so far has run.
    pub(crate) async fn flush(&self) {
        let done = Rc::new(Cell::new(false));
        let waiter: Rc<RefCell<Option<Waker>>> = Rc::new(RefCell::new(None));
        {
            let done = done.clone();
            let waiter = waiter.clone();
            self.push(async move {
                done.set(true);
                let waker = waiter.borrow_mut().take();
                if let Some(waker) = waker {
                    waker.wake();
                }
            });
        }
        poll_fn(|cx| {
            if done.get() {
                Poll::Ready(())
            } else {
                *waiter.borrow_mut() = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await;
    }
}

impl Drop for Serial {
    fn drop(&mut self) {
        self.shared.closed.set(true);
        self.shared.wake();
    }
}

/// Conversions from received D-Bus values.
pub(crate) mod value {
    use hypertk_dbus::zvariant::Value;

    /// Strips nested variants.
    pub(crate) fn inner<'a, 'v>(value: &'a Value<'v>) -> &'a Value<'v> {
        match value {
            Value::Value(inner) => self::inner(inner),
            other => other,
        }
    }

    /// Any integer type of the bus as `i64` (a `u64` above `i64::MAX` is
    /// none).
    pub(crate) fn integer(value: &Value<'_>) -> Option<i64> {
        match inner(value) {
            Value::U8(number) => Some(i64::from(*number)),
            Value::I16(number) => Some(i64::from(*number)),
            Value::U16(number) => Some(i64::from(*number)),
            Value::I32(number) => Some(i64::from(*number)),
            Value::U32(number) => Some(i64::from(*number)),
            Value::I64(number) => Some(*number),
            Value::U64(number) => i64::try_from(*number).ok(),
            _ => None,
        }
    }

    /// An `i32`, from any integer type that fits.
    pub(crate) fn int32(value: &Value<'_>) -> Option<i32> {
        integer(value).and_then(|number| i32::try_from(number).ok())
    }

    /// A boolean (a `b`; clients also send 0 and 1 as integers).
    pub(crate) fn boolean(value: &Value<'_>) -> Option<bool> {
        match inner(value) {
            Value::Bool(flag) => Some(*flag),
            other => match integer(other) {
                Some(0) => Some(false),
                Some(1) => Some(true),
                _ => None,
            },
        }
    }

    /// A string (`s`, also an object path).
    pub(crate) fn string(value: &Value<'_>) -> Option<String> {
        match inner(value) {
            Value::Str(text) => Some(text.as_str().to_owned()),
            Value::ObjectPath(path) => Some(path.as_str().to_owned()),
            _ => None,
        }
    }

    /// The bytes of an `ay`.
    pub(crate) fn bytes(value: &Value<'_>) -> Option<Vec<u8>> {
        match inner(value) {
            Value::Array(array) => array
                .inner()
                .iter()
                .map(|element| match inner(element) {
                    Value::U8(byte) => Some(*byte),
                    _ => None,
                })
                .collect(),
            _ => None,
        }
    }

    /// The fields of a struct.
    pub(crate) fn fields<'a, 'v>(value: &'a Value<'v>) -> Option<&'a [Value<'v>]> {
        match inner(value) {
            Value::Structure(structure) => Some(structure.fields()),
            _ => None,
        }
    }

    /// The elements of an array.
    pub(crate) fn elements<'a, 'v>(value: &'a Value<'v>) -> Option<&'a [Value<'v>]> {
        match inner(value) {
            Value::Array(array) => Some(array.inner()),
            _ => None,
        }
    }
}
