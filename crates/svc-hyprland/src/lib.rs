//! HyperTK, no upstream counterpart: crate root of `hypertk-svc-hyprland`.
//!
//! Hyprland's IPC as of 0.57.2, written from its sources (`src/ipc/s1`,
//! `src/ipc/s2`; BSD-3-Clause, read for the formats only): the request
//! socket (`.socket.sock`: one request per connection, `j/` JSON replies,
//! `[[BATCH]]`), the event socket (`.socket2.sock`: `EVENT>>DATA` lines), the
//! typed models, and [`Hyprland`], a main-thread service that keeps them
//! current from the events and reconnects when the compositor restarts.
//! HyperWM answers the same protocol. The public interface is fixed in
//! `docs/api/hypertk-svc-hyprland.md`.
//!
//! Threading: [`Ipc`], [`SocketPaths`], the models and [`Event`] are
//! `Send + Sync`; [`Hyprland`] and [`Subscription`] are `!Send` (the loop's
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
pub use service::{Change, ConnectionState, Hyprland};
pub use subscription::Subscription;
