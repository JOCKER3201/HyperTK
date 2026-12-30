//! HyperTK, no upstream counterpart: crate root of `hypertk-svc-hyperwm`.
//!
//! HyperWM's IPC, written from its sources (`crates/compositor/src/ipc/s1`,
//! `crates/compositor/src/ipc/s2`; read for the formats only): the request
//! socket (`.socket.sock`: one request per connection, `j/` JSON replies,
//! `[[BATCH]]`, classic `dispatch NAME ARGUMENT`), the event socket
//! (`.socket2.sock`: `EVENT>>DATA` lines), the typed models, and
//! [`Hyperwm`], a main-thread service that keeps them current from the
//! events and reconnects when the compositor restarts. Settings are not part
//! of the IPC: HyperWM keeps them in `hyperwm.lua`. The public interface is
//! fixed in `docs/api/hypertk-svc-hyperwm.md`.
//!
//! Threading: [`Ipc`], [`SocketPaths`], the models and [`Event`] are
//! `Send + Sync`; [`Hyperwm`] and [`Subscription`] are `!Send` (the loop's
//! thread). Request futures run on hypertk-core's local executor (their
//! sockets are `async_io::Async`).

#![deny(unsafe_code)]

pub mod event;
pub mod ipc;
pub mod model;
pub mod service;
pub mod subscription;

pub use event::{Address, Event};
pub use ipc::{Ipc, IpcError, SocketPaths};
pub use model::{
    Client, Devices, HardwareDetails, Keyboard, Layer, LayerLevel, Monitor, Mouse, NamedDevice,
    OptionData, OptionValue, TabletDevice, Workspace, WorkspaceKind, WorkspaceRef, WorkspaceRule,
};
pub use service::{Change, ConnectionState, Hyperwm, ROUNDING_OPTION};
pub use subscription::Subscription;
