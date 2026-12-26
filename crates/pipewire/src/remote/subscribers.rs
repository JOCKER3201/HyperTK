//! HyperTK, no upstream counterpart: subscriber lists for the events of the
//! core, the registry and the proxies (`spa_hook_list` in libpipewire).
//!
//! Callbacks may re-enter: subscribe, unsubscribe, call methods that emit
//! further events, or drop the object that emits. An event emitted while
//! another one is being delivered is queued and delivered after it, in
//! order, so every subscriber sees events in the order they happened and a
//! callback is never called inside itself.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};

use hypertk_core::Subscription;

type Callback<E> = Rc<RefCell<dyn FnMut(&E)>>;

/// One subscriber: its id, whether it is still subscribed, its callback.
struct Entry<E> {
    id: u64,
    alive: Rc<Cell<bool>>,
    callback: Callback<E>,
}

struct Inner<E> {
    next_id: Cell<u64>,
    entries: RefCell<Vec<Entry<E>>>,
    queue: RefCell<VecDeque<E>>,
    emitting: Cell<bool>,
}

/// A list of callbacks for events of type `E`. `!Send`.
pub(crate) struct Subscribers<E> {
    inner: Rc<Inner<E>>,
}

impl<E: 'static> Subscribers<E> {
    /// An empty list.
    pub(crate) fn new() -> Subscribers<E> {
        Subscribers {
            inner: Rc::new(Inner {
                next_id: Cell::new(0),
                entries: RefCell::new(Vec::new()),
                queue: RefCell::new(VecDeque::new()),
                emitting: Cell::new(false),
            }),
        }
    }

    /// Adds `callback`; dropping the subscription removes it.
    pub(crate) fn subscribe(&self, callback: impl FnMut(&E) + 'static) -> Subscription {
        let id = self.inner.next_id.get();
        self.inner.next_id.set(id + 1);
        let alive = Rc::new(Cell::new(true));
        self.inner.entries.borrow_mut().push(Entry {
            id,
            alive: alive.clone(),
            callback: Rc::new(RefCell::new(callback)),
        });
        let weak: Weak<Inner<E>> = Rc::downgrade(&self.inner);
        Subscription::new(move || {
            alive.set(false);
            if let Some(inner) = weak.upgrade() {
                inner.entries.borrow_mut().retain(|entry| entry.id != id);
            }
        })
    }

    /// Delivers `event` to every subscriber (after the events queued
    /// before it, when called from inside a callback).
    pub(crate) fn emit(&self, event: E) {
        self.inner.queue.borrow_mut().push_back(event);
        if self.inner.emitting.get() {
            return;
        }
        self.inner.emitting.set(true);
        loop {
            let Some(event) = self.inner.queue.borrow_mut().pop_front() else {
                break;
            };
            let snapshot: Vec<(Rc<Cell<bool>>, Callback<E>)> = self
                .inner
                .entries
                .borrow()
                .iter()
                .map(|entry| (entry.alive.clone(), entry.callback.clone()))
                .collect();
            for (alive, callback) in snapshot {
                if !alive.get() {
                    continue;
                }
                if let Ok(mut callback) = callback.try_borrow_mut() {
                    (*callback)(&event);
                }
            }
        }
        self.inner.emitting.set(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_emits_are_queued_in_order() {
        let subscribers: Rc<Subscribers<u32>> = Rc::new(Subscribers::new());
        let seen = Rc::new(RefCell::new(Vec::new()));
        let inner_subscribers = subscribers.clone();
        let inner_seen = seen.clone();
        let _first = subscribers.subscribe(move |event| {
            inner_seen.borrow_mut().push(*event);
            if *event == 1 {
                inner_subscribers.emit(2);
            }
        });
        let other_seen = seen.clone();
        let _second = subscribers.subscribe(move |event| other_seen.borrow_mut().push(*event + 10));
        subscribers.emit(1);
        assert_eq!(*seen.borrow(), vec![1, 11, 2, 12]);
    }

    #[test]
    fn dropped_subscription_is_not_called() {
        let subscribers: Subscribers<u32> = Subscribers::new();
        let count = Rc::new(Cell::new(0));
        let inner = count.clone();
        let subscription = subscribers.subscribe(move |_| inner.set(inner.get() + 1));
        subscribers.emit(1);
        drop(subscription);
        subscribers.emit(2);
        assert_eq!(count.get(), 1);
    }
}
