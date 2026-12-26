//! HyperTK, no upstream counterpart: crate root of `hypertk-a11y`.
//!
//! The accessibility tree of HyperTK windows over AT-SPI, on `accesskit`
//! 0.25 and `accesskit_unix` 0.24 (MIT OR Apache-2.0; `accesskit_unix`
//! speaks AT-SPI with `zbus` on its own `async-io` thread). The toolkit
//! describes each accessible item as a [`NodeDesc`] (independent of the
//! toolkit's item types) and hands the changed nodes to an [`Adapter`] (one
//! per window); assistive technologies' action requests come back on the
//! event loop's thread as [`AdapterEvent`]s.
//!
//! The AT-SPI client side (batch 6, [`client`]): [`FocusTracker`] follows
//! the focused text of other applications over the accessibility bus
//! (`atspi` 0.29's proxies on the workspace's zbus, on hypertk-core's local
//! executor), for the on-screen keyboard.
//!
//! The public interface is fixed in `docs/api/hypertk-a11y.md`; the doc
//! comments of this crate's stubs are part of that contract.

#![forbid(unsafe_code)]

pub mod adapter;
mod convert;
pub mod node;

// atspi-focus (batch 6): the AT-SPI client.
pub mod client;

pub use adapter::{Adapter, AdapterEvent, AdapterOptions};
pub use client::{
    Caret, FocusEvent, FocusOptions, FocusRole, FocusTracker, FocusedObject, TrackerStatus,
    UnavailableReason,
};
pub use node::{
    Action, ActionRequest, Actions, NodeDesc, NodeId, NumericValue, Orientation, Role, States,
    TextContent, TextSelection, TreeUpdate,
};
