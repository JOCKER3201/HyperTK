//! HyperTK's hardware services.
//!
//! HyperTK, no upstream counterpart (the gamepad detection is ported from
//! mpvbackground, the accelerometer angle from Android). The public
//! interface is fixed in `docs/api/hypertk-svc-hardware.md`; the doc
//! comments of the stubs are part of that contract.
//!
//! - [`backlight`]: `/sys/class/backlight` devices, written through logind's
//!   `Session.SetBrightness` ([`brightness`]).
//! - [`leds`]: `/sys/class/leds`, the torch (flash LEDs).
//! - [`rfkill`]: `/dev/rfkill` events, soft block and unblock, airplane mode.
//! - [`iio`] and [`orientation`]: IIO sensors from sysfs (the accelerometer
//!   to a screen orientation with hysteresis, the ambient light sensor).
//! - [`switches`]: the tablet-mode (and lid) switch through evdev.
//! - [`gamepads`]: gamepad activity for the screensaver through evdev.
//! - [`uevent`]: kernel uevents (`NETLINK_KOBJECT_UEVENT`), which tell when
//!   sysfs devices change, come and go.
//!
//! **Roots.** Every path starts at a [`Roots`] (`/sys` and `/dev` by
//! default), so tests run on fixture trees; devices that need a character
//! device also take an fd (`from_fd`), so tests can stand in for the
//! kernel with a socket pair. Nothing here polls unless something is
//! subscribed (the IIO sensors poll sysfs at the interval the subscriber
//! gives, and only then).
//!
//! Main-thread objects (`!Send`) on the thread's `hypertk_core::EventLoop`,
//! with getters and `subscribe` (the [`Subscription`] of `hypertk-core`).
//! System access through `rustix` (ioctls with `rustix::ioctl`); `unsafe`
//! only where an ioctl needs it, each with a `// SAFETY:` comment.

#![deny(unsafe_op_in_unsafe_fn)]

mod callbacks;
mod evdev;
mod sysfs;

pub mod backlight;
pub mod brightness;
pub mod error;
pub mod gamepads;
pub mod iio;
pub mod leds;
pub mod orientation;
pub mod rfkill;
pub mod roots;
pub mod switches;
pub mod uevent;

pub use hypertk_core::Subscription;

pub use backlight::{Backlight, BacklightInfo, BacklightKind, list_backlights};
pub use brightness::{BrightnessWriter, SessionBrightness};
pub use error::Error;
pub use gamepads::{GamepadInfo, Gamepads, GamepadsChange};
pub use iio::{Acceleration, Accelerometer, IioDeviceInfo, LightSensor, list_iio_devices};
pub use leds::{Led, LedInfo, is_torch, list_leds, pick_torch};
pub use orientation::{Orientation, OrientationFilter, device_angle};
pub use rfkill::{Rfkill, RfkillChange, RfkillDevice, RfkillEvent, RfkillOp, RfkillType};
pub use roots::Roots;
pub use switches::{Switch, SwitchKind};
pub use uevent::{Uevent, Uevents};
