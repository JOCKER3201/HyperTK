//! HyperTK, no upstream counterpart: the subscriber lists of the hardware
//! objects (private; `hypertk-dbus` has its own for its handles).

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use hypertk_core::Subscription;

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

    /// Adds `callback`; the subscription removes it (and runs `after`, with
    /// the list already updated) when dropped.
    pub(crate) fn subscribe_with(
        self: &Rc<Self>,
        callback: impl FnMut(&T) + 'static,
        after: impl FnOnce() + 'static,
    ) -> Subscription {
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
            after();
        })
    }

    pub(crate) fn subscribe(self: &Rc<Self>, callback: impl FnMut(&T) + 'static) -> Subscription {
        self.subscribe_with(callback, || {})
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.list.borrow().is_empty()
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
                Err(_) => log::warn!("a hardware callback was re-entered; skipped"),
            }
        }
    }
}
