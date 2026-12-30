//! The desktop's layered Lua settings files: locations, plans, catalogues,
//! staging and settling, evaluation, watching and writing.
//!
//! HyperTK, no upstream counterpart. The public interface is fixed in
//! docs/api/hypertk-luaconf.md.
//!
//! Three programs keep their settings in Lua files under one configuration
//! directory: `hyperwm.lua`, `hyper-shell.lua` and `hyperde.lua`, each with a
//! module directory `<file>.d/`. In every layer the main file is evaluated
//! before the layer's modules, so the modules win (inside the directory the
//! earlier name in bytewise order wins, so `00-x.lua` beats `99-z.lua`). The
//! priority, highest first, is the runtime layer, the user's modules, the
//! user's main file, the mode overlay's modules and main file, the packaged
//! defaults' modules and main file, then the built-ins of the program's
//! catalogue. Files are evaluated weakest first, so that Lua's "last write
//! wins" implements the rank, and a file sees only what files of a lower
//! rank set before it.
//!
//! The pure core is always compiled:
//! - [`paths`]: where the files live ([`paths::Locations`]);
//! - [`plan`]: which files one generation evaluates, their ranks and checks;
//! - [`value`]: [`value::Value`] and [`value::KeyPath`];
//! - [`catalogue`]: the keys a program knows, their types and defaults;
//! - [`stage`]: per-file records, settling and assembly into a
//!   [`stage::Generation`];
//! - [`report`]: errors and the report types (with feature `serde`, the wire
//!   format of HyperWM's `j/configsources` and `j/configfiles`);
//! - [`write`](mod@write): the settings lock and atomic writes.
//!
//! Feature `eval` adds the Lua side (modules `lua`, `data` and `state`);
//! feature `watch` the inotify watcher (module `watch`).
//!
//! Threading: [`paths::Locations`], [`plan::Plan`], [`catalogue::Catalogue`],
//! [`stage::Generation`], [`stage::Recorder`], [`write::SettingsLock`] and
//! the report types are `Send + Sync`; the watcher is `Send` but not
//! `Sync`; everything that takes an `&mlua::Lua` is `!Send`.

#![forbid(unsafe_code)]

pub mod catalogue;
pub mod paths;
pub mod plan;
pub mod report;
pub mod stage;
pub mod value;
pub mod write;

#[cfg(feature = "eval")]
pub mod data;
#[cfg(feature = "eval")]
pub mod lua;
#[cfg(feature = "eval")]
pub mod state;
#[cfg(feature = "watch")]
pub mod watch;

mod convert;
