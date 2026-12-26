// Clean-room replacement for the libudev API used by aquamarine 0.16.0 and
// libinput; no upstream file is translated. Written from the Linux kernel
// documentation (sysfs, uevents, the input subsystem), the libinput
// documentation and observed formats only. No libudev, systemd or eudev code
// was read or copied.

//! Device discovery and hotplug without libudev.
//!
//! The crate reads devices straight from sysfs, receives hotplug events from
//! the kernel uevent netlink group, and, when a udev daemon is running, from
//! the daemon's netlink group and its `/run/udev/data` database. Without a
//! daemon it computes the `ID_INPUT*` classification properties that
//! libinput needs from the evdev capability bitmaps in sysfs, so everything
//! works on systems with udevd, eudev, mdev, mdevd or no device manager.
//! libinput's own udev rules and helper programs (`LIBINPUT_DEVICE_GROUP`, `LIBINPUT_FUZZ_xx`) are ported
//! in [`libinput_rules`] and computed the same way.
//! Properties that no capability implies (`ID_INPUT_TRACKBALL`, `ID_INPUT_TOUCHPAD_INTEGRATION`, `ID_PATH`, ...) are
//! data of the device manager's rules and exist only when its database provides them.
//!
//! # libudev name mapping
//!
//! | libudev | this crate |
//! |---|---|
//! | `udev_new()` | [`Udev::new`] |
//! | `udev_enumerate_new(udev)` | [`Enumerate::new`] |
//! | `udev_enumerate_add_match_subsystem` / `_nomatch_subsystem` | [`Enumerate::add_match_subsystem`] / [`Enumerate::add_nomatch_subsystem`] |
//! | `udev_enumerate_add_match_sysname` | [`Enumerate::add_match_sysname`] |
//! | `udev_enumerate_add_match_sysattr` / `_nomatch_sysattr` | [`Enumerate::add_match_sysattr`] / [`Enumerate::add_nomatch_sysattr`] |
//! | `udev_enumerate_add_match_property` | [`Enumerate::add_match_property`] |
//! | `udev_enumerate_add_match_tag` / `_parent` / `_is_initialized` | [`Enumerate::add_match_tag`] / [`Enumerate::add_match_parent`] / [`Enumerate::add_match_is_initialized`] |
//! | `udev_enumerate_scan_devices` | [`Enumerate::scan_devices`] |
//! | `udev_enumerate_get_list_entry` + `udev_list_entry_foreach` | `for e in enumerate.list_entries()` |
//! | `udev_list_entry_get_name` / `_get_value` | [`ListEntry::name`] / [`ListEntry::value`] |
//! | `udev_device_new_from_syspath` | [`Device::new_from_syspath`] |
//! | `udev_device_new_from_devnum` | [`Device::new_from_devnum`] |
//! | `udev_device_new_from_subsystem_sysname` | [`Device::new_from_subsystem_sysname`] |
//! | `udev_device_get_syspath` / `_devpath` / `_sysname` / `_sysnum` | [`Device::syspath`] / [`Device::devpath`] / [`Device::sysname`] / [`Device::sysnum`] |
//! | `udev_device_get_subsystem` / `_devtype` / `_driver` | [`Device::subsystem`] / [`Device::devtype`] / [`Device::driver`] |
//! | `udev_device_get_devnode` / `_devnum` | [`Device::devnode`] / [`Device::devnum`] |
//! | `udev_device_get_action` / `_seqnum` | [`Device::action`] / [`Device::seqnum`] |
//! | `udev_device_get_parent` | [`Device::parent`] |
//! | `udev_device_get_parent_with_subsystem_devtype` | [`Device::parent_with_subsystem_devtype`] |
//! | `udev_device_get_property_value` | [`Device::property_value`] |
//! | `udev_device_get_properties_list_entry` | [`Device::properties_list_entry`] (or [`Device::properties`]) |
//! | `udev_device_get_sysattr_value` | [`Device::sysattr_value`] |
//! | `udev_device_get_is_initialized` | [`Device::is_initialized`] |
//! | `udev_device_get_tags_list_entry` / `udev_device_has_tag` | [`Device::tags`] / [`Device::has_tag`] |
//! | `udev_device_get_devlinks_list_entry` | [`Device::devlinks`] |
//! | `udev_monitor_new_from_netlink(udev, name)` | [`Monitor::new_from_netlink`] |
//! | `udev_monitor_filter_add_match_subsystem_devtype` / `_tag` | [`Monitor::filter_add_match_subsystem_devtype`] / [`Monitor::filter_add_match_tag`] |
//! | `udev_monitor_enable_receiving` | [`Monitor::enable_receiving`] |
//! | `udev_monitor_get_fd` | [`Monitor::fd`] |
//! | `udev_monitor_receive_device` | [`Monitor::receive_device`] |
//! | `udev_*_ref` / `udev_*_unref` | `Clone` / `Drop` |
//!
//! Getters return `Option<&str>` where libudev returns a nullable string.
//! [`Device::seat`] returns `ID_SEAT` or the default `seat0`.

#![forbid(unsafe_code)]

pub mod database;
pub mod device;
pub mod enumerate;
pub mod glob;
pub mod input_class;
pub mod libinput_rules;
pub mod monitor;
pub mod udev;
pub mod wire;

pub use device::{Dev, Device};
pub use enumerate::{Enumerate, ListEntry};
pub use monitor::{Monitor, MonitorSource};
pub use udev::{Udev, UdevRoots};

/// The seat a device belongs to when it carries no `ID_SEAT` property.
pub const DEFAULT_SEAT: &str = "seat0";
