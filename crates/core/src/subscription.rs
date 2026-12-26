//! HyperTK, no upstream counterpart: the subscription pattern of the
//! service crates (`docs/api/hypertk-svc-desktop.md` section 2), shared by
//! every crate that hands out change callbacks.

use std::fmt;

/// A callback registration; dropping it unsubscribes. `!Send`.
///
/// Services expose plain getters plus `subscribe(&self, callback) ->
/// Subscription`; the subscription runs its unsubscribe closure on drop,
/// and [`Subscription::detach`] keeps the callback for the source's
/// lifetime.
#[must_use = "dropping a Subscription unsubscribes"]
pub struct Subscription {
    unsubscribe: Option<Box<dyn FnOnce()>>,
}

impl Subscription {
    /// A subscription that runs `unsubscribe` when dropped.
    pub fn new(unsubscribe: impl FnOnce() + 'static) -> Subscription {
        Subscription {
            unsubscribe: Some(Box::new(unsubscribe)),
        }
    }

    /// Keeps the callback subscribed for the source's lifetime.
    pub fn detach(mut self) {
        self.unsubscribe = None;
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(unsubscribe) = self.unsubscribe.take() {
            unsubscribe();
        }
    }
}

impl fmt::Debug for Subscription {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Subscription").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;

    #[test]
    fn drop_unsubscribes_once_and_detach_keeps() {
        let count = Rc::new(Cell::new(0));
        let counted = count.clone();
        drop(Subscription::new(move || counted.set(counted.get() + 1)));
        assert_eq!(count.get(), 1);
        let counted = count.clone();
        Subscription::new(move || counted.set(counted.get() + 1)).detach();
        assert_eq!(count.get(), 1);
    }
}
