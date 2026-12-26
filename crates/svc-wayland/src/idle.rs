//! HyperTK, no upstream counterpart: idle notification and inhibition,
//! written from ext-idle-notify-v1 (version 2) and
//! idle-inhibit-unstable-v1. Owner: svc-wayland-control.
//!
//! - [`IdleWatch`]: `get_idle_notification(timeout, seat)` honours
//!   inhibitors (an idle inhibitor or a fullscreen video keeps it from
//!   turning idle; the screensaver's and the lock's timers);
//!   `get_input_idle_notification` (version 2) counts input only and
//!   ignores inhibitors (mpvbackground's idle timer with "inhibitors
//!   honoured" off). `idled` makes it idle, `resumed` active; it starts
//!   active. The timeout goes out in milliseconds (clamped to `u32::MAX`).
//! - [`IdleInhibitor`]: `create_inhibitor(surface)`; the compositor honours
//!   it while the surface is visible (the protocol's rule; QML's
//!   `IdleInhibitor` needs a mapped window for the same reason, and the
//!   shell keeps a 1×1 transparent layer window for Keep awake). Dropping
//!   it sends `destroy`.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::{Rc, Weak};
use std::time::Duration;

use hypertk_core::Subscription;
use hypertk_protocols::ext_idle_notify_v1::{
    CcExtIdleNotificationV1, CcExtIdleNotifierV1, EXT_IDLE_NOTIFIER_V1_INTERFACE,
};
use hypertk_protocols::idle_inhibit_unstable_v1::{
    CcZwpIdleInhibitManagerV1, CcZwpIdleInhibitorV1, ZWP_IDLE_INHIBIT_MANAGER_V1_INTERFACE,
};
use hypertk_protocols::{GlobalList, wayland};
use hypertk_wayland_client::{Connection, Proxy, Sp};

use crate::error::Error;

/// A subscribed callback, shared with the round that runs it.
type Callback<T> = Rc<RefCell<dyn FnMut(&T)>>;

/// Callbacks in subscription order. A callback runs with no borrow held, so
/// it may subscribe, unsubscribe (also itself) or drop its owner.
struct Subscribers<T> {
    next: Cell<u64>,
    list: RefCell<Vec<(u64, Callback<T>)>>,
}

impl<T> Subscribers<T> {
    fn new() -> Subscribers<T> {
        Subscribers {
            next: Cell::new(1),
            list: RefCell::new(Vec::new()),
        }
    }

    fn add(&self, callback: impl FnMut(&T) + 'static) -> u64 {
        let id = self.next.get();
        self.next.set(id + 1);
        self.list
            .borrow_mut()
            .push((id, Rc::new(RefCell::new(callback))));
        id
    }

    fn remove(&self, id: u64) {
        // The callback may be running: it stays alive in `emit`'s snapshot.
        let removed = {
            let mut list = self.list.borrow_mut();
            list.iter()
                .position(|(other, _)| *other == id)
                .map(|index| list.remove(index))
        };
        drop(removed);
    }

    fn emit(&self, value: &T) {
        let snapshot: Vec<_> = self.list.borrow().clone();
        for (id, callback) in snapshot {
            // Unsubscribed by an earlier callback of this round.
            if !self.list.borrow().iter().any(|(other, _)| *other == id) {
                continue;
            }
            // A callback that is running already (a nested emit) is skipped.
            if let Ok(mut callback) = callback.try_borrow_mut() {
                callback(value);
            }
        }
    }
}

/// Sends buffered requests; a full socket is the event loop's business.
fn flush(conn: &Connection) {
    if let Err(error) = conn.flush()
        && error.kind() != std::io::ErrorKind::WouldBlock
    {
        log::debug!("idle: flushing the connection failed: {error}");
    }
}

struct NotifierInner {
    conn: Connection,
    manager: Sp<CcExtIdleNotifierV1>,
    seat: Sp<wayland::CcWlSeat>,
}

/// The idle notifier of a seat. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct IdleNotifier {
    inner: Rc<NotifierInner>,
}

impl fmt::Debug for IdleNotifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdleNotifier")
            .field("version", &self.inner.manager.version())
            .finish_non_exhaustive()
    }
}

impl IdleNotifier {
    /// Binds `ext_idle_notifier_v1` (`1..=2`) on `conn`; idleness is
    /// measured on `seat` (the `App`'s).
    pub fn new(
        conn: &Connection,
        globals: &GlobalList,
        seat: &Sp<wayland::CcWlSeat>,
    ) -> Result<IdleNotifier, Error> {
        if conn.get_error().is_some() {
            return Err(Error::Gone);
        }
        let proxy = globals.bind(&EXT_IDLE_NOTIFIER_V1_INTERFACE, 1..=2)?;
        let manager = CcExtIdleNotifierV1::new(proxy);
        Ok(IdleNotifier {
            inner: Rc::new(NotifierInner {
                conn: conn.clone(),
                manager,
                seat: seat.clone(),
            }),
        })
    }

    /// The bound version.
    pub fn version(&self) -> u32 {
        self.inner.manager.version()
    }

    /// Whether watches that ignore inhibitors are possible (version 2).
    pub fn supports_input_idle(&self) -> bool {
        self.version() >= 2
    }

    /// A watch that turns idle after `timeout` without input;
    /// `honor_inhibitors` false needs version 2 ([`Error::Unsupported`]
    /// otherwise).
    pub fn watch(&self, timeout: Duration, honor_inhibitors: bool) -> Result<IdleWatch, Error> {
        let inner = &self.inner;
        if !honor_inhibitors && !self.supports_input_idle() {
            return Err(Error::Unsupported(
                "ext_idle_notifier_v1 version 2 (watches that ignore inhibitors)".to_owned(),
            ));
        }
        if inner.conn.get_error().is_some() || inner.manager.proxy().is_none() {
            return Err(Error::Gone);
        }
        let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        let proxy = if honor_inhibitors {
            inner
                .manager
                .send_get_idle_notification(millis, &inner.seat)
        } else {
            inner
                .manager
                .send_get_input_idle_notification(millis, &inner.seat)
        }
        .ok_or(Error::Gone)?;
        let notification = CcExtIdleNotificationV1::new(proxy);
        let watch = Rc::new(WatchInner {
            conn: inner.conn.clone(),
            timeout,
            honors_inhibitors: honor_inhibitors,
            idle: Cell::new(false),
            subscribers: Subscribers::new(),
            notification: RefCell::new(None),
        });
        let weak = Rc::downgrade(&watch);
        notification.set_idled(move |_| WatchInner::set_idle(&weak, true));
        let weak = Rc::downgrade(&watch);
        notification.set_resumed(move |_| WatchInner::set_idle(&weak, false));
        *watch.notification.borrow_mut() = Some(notification);
        flush(&inner.conn);
        Ok(IdleWatch { inner: watch })
    }
}

struct WatchInner {
    conn: Connection,
    timeout: Duration,
    honors_inhibitors: bool,
    idle: Cell<bool>,
    subscribers: Subscribers<bool>,
    notification: RefCell<Option<Sp<CcExtIdleNotificationV1>>>,
}

impl WatchInner {
    fn set_idle(weak: &Weak<WatchInner>, idle: bool) {
        let Some(watch) = weak.upgrade() else {
            return;
        };
        if watch.idle.replace(idle) != idle {
            watch.subscribers.emit(&idle);
        }
    }
}

impl Drop for WatchInner {
    fn drop(&mut self) {
        // Dropping the last handle of the proxy sends `destroy`.
        drop(self.notification.get_mut().take());
        flush(&self.conn);
    }
}

/// One idle timeout; dropping it destroys the notification. `!Send`.
pub struct IdleWatch {
    inner: Rc<WatchInner>,
}

impl fmt::Debug for IdleWatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdleWatch")
            .field("timeout", &self.inner.timeout)
            .field("honors_inhibitors", &self.inner.honors_inhibitors)
            .field("idle", &self.inner.idle.get())
            .finish_non_exhaustive()
    }
}

impl IdleWatch {
    /// The timeout.
    pub fn timeout(&self) -> Duration {
        self.inner.timeout
    }

    /// Whether inhibitors are honoured.
    pub fn honors_inhibitors(&self) -> bool {
        self.inner.honors_inhibitors
    }

    /// Whether the seat is idle now (`idled` came, `resumed` not yet).
    pub fn is_idle(&self) -> bool {
        self.inner.idle.get()
    }

    /// Calls `callback` with the new idleness at each `idled`/`resumed`.
    pub fn subscribe(&self, callback: impl FnMut(&bool) + 'static) -> Subscription {
        let id = self.inner.subscribers.add(callback);
        let weak = Rc::downgrade(&self.inner);
        Subscription::new(move || {
            if let Some(watch) = weak.upgrade() {
                watch.subscribers.remove(id);
            }
        })
    }
}

struct InhibitorsInner {
    conn: Connection,
    manager: Sp<CcZwpIdleInhibitManagerV1>,
}

/// The idle inhibit manager. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct IdleInhibitors {
    inner: Rc<InhibitorsInner>,
}

impl fmt::Debug for IdleInhibitors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdleInhibitors").finish_non_exhaustive()
    }
}

impl IdleInhibitors {
    /// Binds `zwp_idle_inhibit_manager_v1` (`1`) on `conn`.
    pub fn new(conn: &Connection, globals: &GlobalList) -> Result<IdleInhibitors, Error> {
        if conn.get_error().is_some() {
            return Err(Error::Gone);
        }
        let proxy = globals.bind(&ZWP_IDLE_INHIBIT_MANAGER_V1_INTERFACE, 1..=1)?;
        Ok(IdleInhibitors {
            inner: Rc::new(InhibitorsInner {
                conn: conn.clone(),
                manager: CcZwpIdleInhibitManagerV1::new(proxy),
            }),
        })
    }

    /// Inhibits idleness while `surface` (of the caller's connection) is
    /// visible.
    ///
    /// # Panics
    ///
    /// When `surface`'s proxy was destroyed already (a bug of the caller).
    pub fn inhibit(&self, surface: &Sp<wayland::CcWlSurface>) -> IdleInhibitor {
        let surface_proxy = surface
            .proxy()
            .expect("IdleInhibitors::inhibit needs a surface that was not destroyed");
        let inhibitor = self
            .inner
            .manager
            .send_create_inhibitor(surface)
            .map(CcZwpIdleInhibitorV1::new);
        if inhibitor.is_none() {
            log::warn!("idle: the inhibitor could not be created (the connection is gone)");
        }
        flush(&self.inner.conn);
        IdleInhibitor {
            conn: self.inner.conn.clone(),
            surface: surface_proxy,
            inhibitor,
        }
    }
}

/// An idle inhibitor; dropping it ends the inhibition. `!Send`.
pub struct IdleInhibitor {
    conn: Connection,
    surface: Proxy,
    inhibitor: Option<Sp<CcZwpIdleInhibitorV1>>,
}

impl fmt::Debug for IdleInhibitor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdleInhibitor")
            .field("surface", &self.surface)
            .finish_non_exhaustive()
    }
}

impl IdleInhibitor {
    /// The surface it is attached to.
    pub fn surface(&self) -> Proxy {
        self.surface.clone()
    }
}

impl Drop for IdleInhibitor {
    fn drop(&mut self) {
        // Dropping the last handle of the proxy sends `destroy`.
        drop(self.inhibitor.take());
        flush(&self.conn);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscribers_run_in_order_and_unsubscribe_themselves() {
        let subscribers = Rc::new(Subscribers::<bool>::new());
        let log = Rc::new(RefCell::new(Vec::new()));
        let first_id = Rc::new(Cell::new(0));
        let first = {
            let log = log.clone();
            let subscribers = subscribers.clone();
            let first_id = first_id.clone();
            subscribers.clone().add(move |value| {
                log.borrow_mut().push(("first", *value));
                // Unsubscribing from inside the callback is allowed.
                subscribers.remove(first_id.get());
            })
        };
        first_id.set(first);
        {
            let log = log.clone();
            subscribers.add(move |value| log.borrow_mut().push(("second", *value)));
        }
        subscribers.emit(&true);
        subscribers.emit(&false);
        assert_eq!(
            *log.borrow(),
            vec![("first", true), ("second", true), ("second", false)]
        );
    }

    #[test]
    fn an_earlier_callback_can_remove_a_later_one_in_the_same_round() {
        let subscribers = Rc::new(Subscribers::<u32>::new());
        let calls = Rc::new(Cell::new(0));
        let later_id = Rc::new(Cell::new(0));
        {
            let subscribers = subscribers.clone();
            let later_id = later_id.clone();
            subscribers
                .clone()
                .add(move |_| subscribers.remove(later_id.get()));
        }
        {
            let calls = calls.clone();
            later_id.set(subscribers.add(move |_| calls.set(calls.get() + 1)));
        }
        subscribers.emit(&1);
        assert_eq!(calls.get(), 0, "removed before its turn");
    }

    #[test]
    fn a_nested_emit_skips_the_running_callback() {
        let subscribers = Rc::new(Subscribers::<u32>::new());
        let depth = Rc::new(Cell::new(0));
        {
            let subscribers_inner = subscribers.clone();
            let depth = depth.clone();
            subscribers.add(move |value| {
                depth.set(depth.get() + 1);
                if *value == 0 {
                    subscribers_inner.emit(&1);
                }
            });
        }
        subscribers.emit(&0);
        assert_eq!(depth.get(), 1);
    }
}
