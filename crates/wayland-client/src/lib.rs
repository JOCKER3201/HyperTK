// HyperTK, no upstream counterpart.

//! The Wayland client runtime of HyperTK: a Rust implementation of
//! libwayland-client (MIT) on HyperWM's wire types, and the runtime that the
//! client side of `hyperwm-scanner` generates code for (HyperWM `docs/API.md`
//! section 9; `hypertk-protocols` holds the generated bindings).
//!
//! The modules name their origins: `wayland_client` ports `src/wayland-client.c`, `connection` the
//! client half of `src/connection.c`, `wayland_util` and `wayland_os` the
//! client parts of `src/wayland-util.c` and `src/wayland-os.c` (libwayland
//! 1.26.0). The public interface is fixed in docs/API.md, section 11.
//!
//! `WAYLAND_DEBUG=1` (or a `client` token) traces every request and event
//! to stderr in libwayland's format; `wl_log` messages go to the `log`
//! crate unless [`log_set_handler_client`] installs a handler.
//!
//! ```no_run
//! use hypertk_wayland_client::Connection;
//! # fn main() -> std::io::Result<()> {
//! let conn = Connection::connect(None)?; // $WAYLAND_DISPLAY in $XDG_RUNTIME_DIR
//! conn.roundtrip()?;
//! # Ok(()) }
//! ```
//!
//! Threading: a [`Connection`], its [`Proxy`]s and [`EventQueue`]s belong to
//! one thread (`!Send`). Callbacks are plain closures; they may send
//! requests, destroy proxies and even dispatch again.

#![deny(unsafe_op_in_unsafe_fn)]

mod connection;
pub mod proxy;
mod wayland_client;
mod wayland_os;
mod wayland_util;

pub use hyperwm_utils::memory::{Sp, Wp};
pub use hyperwm_wayland_server::wire::{
    ArgKind, ArgSpec, DisplayError, Fixed, Interface, Message, RawArgument,
};
pub use wayland_client::{
    Args, Argument, Connection, EventQueue, ProtocolError, Proxy, SERVER_ID_START,
};
pub use wayland_util::{LogHandler, log_set_handler_client};

/// The interface tables of the three core interfaces, shared with the
/// server core (`wl_display`, `wl_registry`, `wl_callback`). Generated
/// tables of `wayland.xml` compare equal to these (by name).
pub mod core_interfaces {
    pub use hyperwm_wayland_server::protocol::{
        WL_CALLBACK_INTERFACE, WL_DISPLAY_INTERFACE, WL_REGISTRY_INTERFACE,
    };
}
