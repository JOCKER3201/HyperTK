//! HyperTK, no upstream counterpart: small helpers `request` and `agent`
//! share (subscriber lists, a bounded wait for a bus-name watch). Kept in
//! `request`'s directory because `lib.rs` is fixed.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use hypertk_core::{Subscription, sleep};
use hypertk_dbus::NameWatch;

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
                Err(_) => log::warn!("a polkit callback was re-entered; skipped"),
            }
        }
    }
}

/// Waits until the watch has its first answer from the bus (at most 5 s;
/// a bus that does not answer then leaves the watch unknown).
pub(crate) async fn wait_known(watch: &NameWatch) {
    let limit = Instant::now() + Duration::from_secs(5);
    while !watch.is_known() && Instant::now() < limit {
        sleep(Duration::from_millis(2)).await;
    }
}
