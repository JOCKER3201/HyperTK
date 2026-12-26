//! HyperTK, no upstream counterpart: small helpers the power services
//! share (subscriber lists, waiting for a property cache). Kept inside
//! `logind`'s directory because `lib.rs` is fixed; used by `upower`,
//! `power_profiles` and `mpris` through `crate::logind::shared`.

use std::cell::{Cell, RefCell};
use std::future::poll_fn;
use std::rc::{Rc, Weak};
use std::task::{Poll, Waker};
use std::time::Duration;

use hypertk_core::{Subscription, sleep};
use hypertk_dbus::PropertyCache;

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
                Err(_) => log::warn!("a D-Bus callback was re-entered; skipped"),
            }
        }
    }
}

/// Waits until `cache` is loaded; false when it is not within `limit`.
pub(crate) async fn wait_loaded(cache: &PropertyCache, limit: Duration) -> bool {
    if cache.is_loaded() {
        return true;
    }
    let slot: Rc<RefCell<Option<Waker>>> = Rc::new(RefCell::new(None));
    let wake = slot.clone();
    let _subscription = cache.subscribe(move |_| {
        let waker = wake.borrow_mut().take();
        if let Some(waker) = waker {
            waker.wake();
        }
    });
    let loaded = poll_fn(|cx| {
        if cache.is_loaded() {
            return Poll::Ready(true);
        }
        *slot.borrow_mut() = Some(cx.waker().clone());
        Poll::Pending
    });
    let timeout = async {
        sleep(limit).await;
        false
    };
    futures_lite::future::or(loaded, timeout).await
}
