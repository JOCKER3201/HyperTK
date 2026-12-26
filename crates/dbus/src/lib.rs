//! D-Bus for HyperTK's services: `zbus` on the local executor.
//!
//! HyperTK, no upstream counterpart. The public interface is fixed in
//! `docs/api/hypertk-dbus.md`; written from the D-Bus Specification 0.43
//! (message bus messages, match rules, the standard interfaces
//! `org.freedesktop.DBus.Properties` and `org.freedesktop.DBus.ObjectManager`).
//!
//! - [`Bus`]: a `zbus` connection whose executor is ticked by a task on
//!   hypertk-core's local executor, so every future of the connection
//!   (zbus's socket reader, signal routing, the object server) is polled on
//!   the loop's thread; the socket I/O is driven by `async-io`'s reactor
//!   thread. The session and system buses are shared per thread
//!   ([`Bus::session`], [`Bus::system`]); [`Bus::connect_address`] opens a
//!   private connection (tests, a second bus).
//! - [`NameWatch`] and [`NamespaceWatch`]: owners of a bus name or of every
//!   name under a namespace (`NameOwnerChanged`), consistent with the bus.
//! - [`OwnedName`]: a requested well-known name and its state (owner,
//!   queued, unavailable), released on drop.
//! - [`PropertyCache`]: the properties of one interface of one object, fed by
//!   `PropertiesChanged`, reloaded when the service restarts.
//! - [`ObjectManager`]: the objects of an `org.freedesktop.DBus.ObjectManager`
//!   with their interfaces and properties.
//! - [`SignalWatch`]: signals that match a rule, delivered on the loop's
//!   thread.
//! - [`Served`] and [`Forwarder`]: interfaces served with zbus's object
//!   server, and calls forwarded from zbus's `Send` interface code to state on
//!   the main thread.
//! - [`SenderGate`]: calls to a served agent interface accepted only from
//!   the daemon that owns a well-known name (batch 4).
//! - [`Secret`]: a password, PIN or key, zeroed on drop and never printed
//!   (batch 4).
//! - [`Error`]: the errors of all of these.
//!
//! Every handle is `!Send` (main thread) unless its documentation says
//! otherwise; creating one needs the thread's `hypertk_core::EventLoop`.
//! Callbacks follow `docs/API.md` section 2: they run on the loop's thread,
//! in subscription order, never while a borrow of the handle's state is held;
//! a callback may drop its own subscription or the handle.

#![deny(unsafe_code)]

pub mod bus;
pub mod error;
pub mod names;
pub mod object_manager;
pub mod properties;
pub mod secret;
pub mod sender;
pub mod serve;
pub mod signals;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

mod callbacks;
mod inbox;

pub use hypertk_core::Subscription;
pub use zbus;
pub use zbus::zvariant;

pub use bus::{Bus, BusKind, DEFAULT_METHOD_TIMEOUT};
pub use error::Error;
pub use names::{NameFlags, NameOwnerChange, NameState, NameWatch, NamespaceWatch, OwnedName};
pub use object_manager::{
    InterfaceProperties, ObjectInterfaces, ObjectManager, ObjectManagerChange,
};
pub use properties::{PropertiesChange, PropertyCache};
pub use secret::Secret;
pub use sender::SenderGate;
pub use serve::{Canceled, Forwarder, Reply, Served, forwarder};
pub use signals::{SignalWatch, signal_rule};
