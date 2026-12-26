//! HyperTK, no upstream counterpart: the subscriber list of the focus
//! tracker. Owner: atspi-focus.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use hypertk_core::Subscription;

use super::FocusEvent;

type Callback = Rc<RefCell<dyn FnMut(&FocusEvent)>>;

/// Callbacks in subscription order. Emitting works on a snapshot of the
/// list, so a callback may subscribe, unsubscribe or drop the tracker; a
/// callback that is re-entered while it runs is skipped, never called
/// recursively.
pub(super) struct Callbacks {
    list: RefCell<Vec<(u64, Callback)>>,
    next: Cell<u64>,
}

impl Callbacks {
    pub(super) fn new() -> Rc<Callbacks> {
        Rc::new(Callbacks {
            list: RefCell::new(Vec::new()),
            next: Cell::new(1),
        })
    }

    pub(super) fn subscribe(
        self: &Rc<Self>,
        callback: impl FnMut(&FocusEvent) + 'static,
    ) -> Subscription {
        let id = self.next.get();
        self.next.set(id + 1);
        let callback: Callback = Rc::new(RefCell::new(callback));
        self.list.borrow_mut().push((id, callback));
        let weak: Weak<Callbacks> = Rc::downgrade(self);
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

    pub(super) fn emit(&self, event: &FocusEvent) {
        let snapshot: Vec<(u64, Callback)> = self.list.borrow().clone();
        for (id, callback) in snapshot {
            let still = self.list.borrow().iter().any(|(other, _)| *other == id);
            if !still {
                continue;
            }
            match callback.try_borrow_mut() {
                Ok(mut callback) => callback(event),
                Err(_) => log::warn!("a focus callback was re-entered; skipped"),
            }
        }
    }
}
