//! dconf engine, writer service and GSettings schemas, compatible with GLib's tools.
//!
//! HyperTK, no upstream counterpart: written from the dconf and GSettings
//! file formats and D-Bus protocol (dconf and GLib are LGPL and are not
//! read). The public interface is fixed in docs/API.md, section 14.
//!
//! * [`Profile`] and [`DconfPaths`]: which databases, where;
//! * [`Engine`]: reads from the memory-mapped databases (no I/O on reads),
//!   locks, listing, writability, refresh on the invalidation flag;
//! * [`Client`]: an [`Engine`] plus a worker thread that talks to the bus
//!   with zbus's blocking API (`ca.desrt.dconf.Writer.Change`, the `Notify`
//!   signal) and reports to the owner's loop through an eventfd;
//! * [`service`]: the writer service (`hypertk-dconf-service`);
//! * [`schema`] and [`Settings`]: `.gschema.xml` parsing, compilation to
//!   `gschemas.compiled`, typed access;
//! * [`migrate`]: the one-way migration from the old settings files.
//!
//! No event loop of its own on the caller's thread, no UI dependency, so
//! HyperWM can use it with its own loop.

#![forbid(unsafe_code)]

pub mod changeset;
pub mod client;
pub mod engine;
pub mod migrate;
pub mod paths;
pub mod profile;
pub mod schema;
pub mod service;
pub mod settings;
mod value;

pub use changeset::Changeset;
pub use client::{Bus, Change, Client, ClientOptions};
pub use engine::{Engine, is_dir, is_key, is_path};
pub use hypertk_gvariant::{Variant, VariantType};
pub use paths::DconfPaths;
pub use profile::{DbSource, Profile};
pub use schema::{CompiledSchemas, Schema, SchemaError, SchemaKey, SchemaSource};
pub use settings::{Settings, SettingsError};

/// The writer's D-Bus name.
pub const WRITER_BUS_NAME: &str = "ca.desrt.dconf";
/// The writer interface.
pub const WRITER_INTERFACE: &str = "ca.desrt.dconf.Writer";
/// The object path prefix of the writer of a database (`.../user`).
pub const WRITER_PATH_PREFIX: &str = "/ca/desrt/dconf/Writer/";
