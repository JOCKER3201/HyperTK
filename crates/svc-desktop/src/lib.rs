//! HyperTK, no upstream counterpart: crate root of `hypertk-svc-desktop`.
//!
//! Applications (desktop entries, discovery, `mimeapps.list`,
//! `xdg-terminals.list`, launching), processes (spawn, pipes, lines, exit
//! through a pidfd, timeouts) and files (atomic writes, whole-file reads,
//! watches), plus the native replacements for the command lines the QML
//! shell ran in this domain ([`native`]). Written from the freedesktop.org
//! specifications (Desktop Entry 1.5, Association between MIME types and
//! applications 1.0.1, xdg-terminal-exec's `xdg-terminals.list`). The public
//! interface is fixed in `docs/api/hypertk-svc-desktop.md`.
//!
//! Threading: parsed data ([`DesktopEntry`], [`AppCatalog`], [`MimeApps`],
//! ...) is `Send + Sync`; the services and handles ([`Applications`],
//! [`Process`], [`FileWatch`], [`Subscription`]) are `!Send` and live on the
//! thread of their event loop. Child processes are reaped through pidfds on
//! the loop: nothing in a HyperTK process may call `waitpid(-1)`.
//!
//! System access is `rustix` and `std` only (no `libc`); the one `unsafe` is
//! the `pre_exec` hook that calls `setsid` in a forked child. Where this
//! implementation fills a gap of the contract, `docs/api/hypertk-svc-desktop.md`
//! section 11 says how.

#![deny(unsafe_op_in_unsafe_fn)]

pub mod applications;
pub mod desktop_entry;
pub mod exec;
pub mod files;
pub mod launch;
pub mod locale;
pub mod mimeapps;
pub mod native;
pub mod process;
mod reap;
pub mod subscription;
pub mod terminals;
pub mod watcher;

pub use applications::{AppCatalog, Applications, ApplicationsChange, ApplicationsOptions};
pub use desktop_entry::{DesktopAction, DesktopEntry, EntryKind, KeyFile, ParseError};
pub use exec::{ExecError, ExecLine, FieldCode};
pub use files::{
    FileEvent, FileWatch, find_program, read_file, read_to_string, watch_file, write_atomic,
};
pub use launch::{LaunchOptions, launch};
pub use locale::Locale;
pub use mimeapps::{MimeApps, MimeAppsList};
pub use process::{Output, Process, ProcessBuilder, ProcessExit, StdioMode};
pub use subscription::Subscription;
pub use terminals::{TerminalChoice, TerminalList};
pub use watcher::ApplicationsWatcher;
