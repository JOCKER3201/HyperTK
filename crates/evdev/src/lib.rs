//! A libevdev-compatible evdev layer for HyperTK, ported from libevdev
//! 1.13.7 and written against the kernel input uapi.
//!
//! [`Evdev`] mirrors `struct libevdev` and its functions (without the
//! `libevdev_` prefix), reading either a kernel evdev fd or an in-process
//! [`SimDevice`] used by tests in place of uinput.

pub mod event_codes;
pub mod libevdev;
pub mod libevdev_int;
pub mod libevdev_names;
pub mod simulated;
mod uapi;

pub use event_codes::*;
pub use libevdev::*;
pub use libevdev_names::*;
pub use rustix::io::Errno;
pub use simulated::SimDevice;
pub use uapi::{InputAbsinfo, InputId};
