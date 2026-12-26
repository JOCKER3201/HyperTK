//! HyperTK, no upstream counterpart: rfkill, written from the kernel's
//! user-space interface (`include/uapi/linux/rfkill.h`, its constants and
//! the event layout: `struct rfkill_event { __u32 idx; __u8 type; __u8 op;
//! __u8 soft; __u8 hard; }`, 8 bytes; newer kernels append `__u8
//! hard_block_reasons` (`rfkill_event_ext`, 9 bytes) and accept either size;
//! `Documentation/driver-api/rfkill.rst`). Owner: svc-hardware.
//!
//! - [`Rfkill::open`] opens `<dev>/rfkill` read-write, non-blocking,
//!   close-on-exec (read-only after `EACCES`: then the setters fail with
//!   `PermissionDenied`). On open the kernel sends an `ADD` event for every
//!   device; later `ADD`, `DEL` and `CHANGE` events keep the list. Events
//!   are read on the loop (records of 8 bytes or more; the first 8 are
//!   parsed). Names come from `<sys>/class/rfkill/rfkill<idx>/name`
//!   (missing: `""`).
//! - Writes are whole events: [`Rfkill::set_blocked`] = `CHANGE` with `idx`
//!   and `soft`; [`Rfkill::set_type_blocked`] = `CHANGE_ALL` with `type`.
//! - Airplane mode follows the QML shell's `Core/js/rfkillOutput.js` (after
//!   DankMaterialShell's rfkill manager): on while there is a wireless
//!   radio (`wlan`, `bluetooth`, `uwb`, `wimax`, `wwan`, `nfc`) and every
//!   one is blocked, softly or by its switch; turning it on or off writes
//!   one `CHANGE_ALL` for type `ALL` (as `rfkill block all` does).
//! - [`Rfkill::from_fd`] and [`Rfkill::open`] read the events that are waiting
//!   (the kernel's `ADD` for every device) before they return, so
//!   [`Rfkill::devices`] is complete at once; subscribers hear what comes
//!   later. A `CHANGE` is reported when the soft or hard block differs from
//!   what was known. [`Rfkill::set_blocked`] sends the device's own type (all
//!   for an index nobody announced); a read-only [`Rfkill`] fails its writes
//!   with `PermissionDenied`. End of file or a read error ends the events
//!   (logged); the devices stay as they were.
//! - The replacement of the QML shell's `rfkill -J` (its parser stays the
//!   fallback in hyper-shell-logic).

use std::cell::{Cell, RefCell};
use std::fmt;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use hypertk_core::{EventLoop, Interest, Readiness, Registration, Subscription};
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;

use crate::callbacks::Callbacks;
use crate::roots::Roots;
use crate::sysfs;

/// `RFKILL_EVENT_SIZE_V1`: the bytes of `struct rfkill_event` that every
/// kernel reads and writes.
const EVENT_SIZE: usize = 8;

/// Room for one record of any size a kernel sends (the extended event is 9
/// bytes).
const READ_BUFFER: usize = 64;

/// `enum rfkill_type`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum RfkillType {
    /// 0: every type (writes only).
    All,
    /// 1.
    Wlan,
    /// 2.
    Bluetooth,
    /// 3.
    Uwb,
    /// 4.
    Wimax,
    /// 5.
    Wwan,
    /// 6.
    Gps,
    /// 7.
    Fm,
    /// 8.
    Nfc,
    /// Any other value.
    Other(u8),
}

impl RfkillType {
    /// From the kernel's value.
    pub fn from_raw(value: u8) -> RfkillType {
        match value {
            0 => RfkillType::All,
            1 => RfkillType::Wlan,
            2 => RfkillType::Bluetooth,
            3 => RfkillType::Uwb,
            4 => RfkillType::Wimax,
            5 => RfkillType::Wwan,
            6 => RfkillType::Gps,
            7 => RfkillType::Fm,
            8 => RfkillType::Nfc,
            other => RfkillType::Other(other),
        }
    }

    /// The kernel's value.
    pub fn raw(self) -> u8 {
        match self {
            RfkillType::All => 0,
            RfkillType::Wlan => 1,
            RfkillType::Bluetooth => 2,
            RfkillType::Uwb => 3,
            RfkillType::Wimax => 4,
            RfkillType::Wwan => 5,
            RfkillType::Gps => 6,
            RfkillType::Fm => 7,
            RfkillType::Nfc => 8,
            RfkillType::Other(other) => other,
        }
    }

    /// util-linux rfkill's name (`all`, `wlan`, `bluetooth`, `uwb`,
    /// `wimax`, `wwan`, `gps`, `fm`, `nfc`; `unknown` otherwise).
    pub fn name(self) -> &'static str {
        match self {
            RfkillType::All => "all",
            RfkillType::Wlan => "wlan",
            RfkillType::Bluetooth => "bluetooth",
            RfkillType::Uwb => "uwb",
            RfkillType::Wimax => "wimax",
            RfkillType::Wwan => "wwan",
            RfkillType::Gps => "gps",
            RfkillType::Fm => "fm",
            RfkillType::Nfc => "nfc",
            RfkillType::Other(_) => "unknown",
        }
    }

    /// Whether airplane mode covers it (`rfkillOutput.js` `WIRELESS_TYPES`).
    pub fn is_wireless(self) -> bool {
        matches!(
            self,
            RfkillType::Wlan
                | RfkillType::Bluetooth
                | RfkillType::Uwb
                | RfkillType::Wimax
                | RfkillType::Wwan
                | RfkillType::Nfc
        )
    }
}

/// `enum rfkill_operation`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum RfkillOp {
    /// 0.
    Add,
    /// 1.
    Del,
    /// 2.
    Change,
    /// 3.
    ChangeAll,
}

/// One rfkill event record.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct RfkillEvent {
    /// `idx`.
    pub index: u32,
    /// `type`.
    pub kind: RfkillType,
    /// `op`.
    pub op: RfkillOp,
    /// `soft`.
    pub soft: bool,
    /// `hard`.
    pub hard: bool,
}

impl RfkillEvent {
    /// Parses a record of at least 8 bytes (native-endian `idx`); `None`
    /// for a short record or an unknown op.
    pub fn parse(bytes: &[u8]) -> Option<RfkillEvent> {
        let record = bytes.get(..EVENT_SIZE)?;
        let op = match record[5] {
            0 => RfkillOp::Add,
            1 => RfkillOp::Del,
            2 => RfkillOp::Change,
            3 => RfkillOp::ChangeAll,
            _ => return None,
        };
        Some(RfkillEvent {
            index: u32::from_ne_bytes([record[0], record[1], record[2], record[3]]),
            kind: RfkillType::from_raw(record[4]),
            op,
            soft: record[6] != 0,
            hard: record[7] != 0,
        })
    }

    /// The 8-byte record.
    pub fn encode(&self) -> [u8; 8] {
        let index = self.index.to_ne_bytes();
        let op = match self.op {
            RfkillOp::Add => 0,
            RfkillOp::Del => 1,
            RfkillOp::Change => 2,
            RfkillOp::ChangeAll => 3,
        };
        [
            index[0],
            index[1],
            index[2],
            index[3],
            self.kind.raw(),
            op,
            u8::from(self.soft),
            u8::from(self.hard),
        ]
    }
}

/// One rfkill device.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct RfkillDevice {
    /// `idx`.
    pub index: u32,
    /// `type`.
    pub kind: RfkillType,
    /// The sysfs name (`phy0`, `hci0`, ...).
    pub name: String,
    /// Soft-blocked.
    pub soft: bool,
    /// Hard-blocked (a switch).
    pub hard: bool,
}

/// What changed.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum RfkillChange {
    /// A device appeared.
    Added(RfkillDevice),
    /// A device's blocks changed.
    Changed(RfkillDevice),
    /// A device went away.
    Removed(RfkillDevice),
}

struct Inner {
    fd: OwnedFd,
    writable: bool,
    roots: Roots,
    devices: RefCell<Vec<RfkillDevice>>,
    callbacks: Rc<Callbacks<RfkillChange>>,
    registration: RefCell<Option<Registration>>,
    /// Set while `read_ready` runs, so that a callback cannot re-enter it.
    reading: Cell<bool>,
}

/// `/dev/rfkill` on the loop. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct Rfkill {
    inner: Rc<Inner>,
}

impl fmt::Debug for Rfkill {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Rfkill")
            .field("devices", &self.inner.devices.borrow().len())
            .field("writable", &self.inner.writable)
            .finish()
    }
}

impl Rfkill {
    /// Opens `<dev>/rfkill` (module docs).
    pub fn open(roots: &Roots) -> io::Result<Rfkill> {
        let path = roots.rfkill();
        let flags = OFlags::NONBLOCK | OFlags::CLOEXEC;
        let (fd, writable) = match rustix::fs::open(&path, OFlags::RDWR | flags, Mode::empty()) {
            Ok(fd) => (fd, true),
            Err(Errno::ACCESS | Errno::PERM) => (
                rustix::fs::open(&path, OFlags::RDONLY | flags, Mode::empty())?,
                false,
            ),
            Err(error) => return Err(error.into()),
        };
        Rfkill::from_fd(fd, roots, writable)
    }

    /// Reads events from (and, when `writable`, writes them to) `fd`, a
    /// `SOCK_SEQPACKET` socket in tests that stands in for the kernel.
    pub fn from_fd(fd: OwnedFd, roots: &Roots, writable: bool) -> io::Result<Rfkill> {
        let event_loop = EventLoop::current().ok_or_else(crate::uevent::no_loop)?;
        let flags = rustix::fs::fcntl_getfl(&fd)?;
        rustix::fs::fcntl_setfl(&fd, flags | OFlags::NONBLOCK)?;
        let inner = Rc::new(Inner {
            fd,
            writable,
            roots: roots.clone(),
            devices: RefCell::new(Vec::new()),
            callbacks: Callbacks::new(),
            registration: RefCell::new(None),
            reading: Cell::new(false),
        });
        let weak: Weak<Inner> = Rc::downgrade(&inner);
        let registration =
            event_loop.add_fd(inner.fd.as_fd(), Interest::READABLE, move |_: Readiness| {
                if let Some(inner) = weak.upgrade() {
                    inner.read_ready();
                }
            })?;
        *inner.registration.borrow_mut() = Some(registration);
        // The kernel queued an ADD for every device when the file was
        // opened: take them now, so that `devices` is complete at once.
        inner.read_ready();
        Ok(Rfkill { inner })
    }

    /// The devices, by index.
    pub fn devices(&self) -> Vec<RfkillDevice> {
        self.inner.devices.borrow().clone()
    }

    /// Soft-blocks or unblocks one device.
    pub fn set_blocked(&self, index: u32, blocked: bool) -> io::Result<()> {
        // `RFKILL_OP_CHANGE` ignores the type; the device's own is the
        // honest one to send.
        let kind = self
            .inner
            .devices
            .borrow()
            .iter()
            .find(|device| device.index == index)
            .map_or(RfkillType::All, |device| device.kind);
        self.inner.write(&RfkillEvent {
            index,
            kind,
            op: RfkillOp::Change,
            soft: blocked,
            hard: false,
        })
    }

    /// Soft-blocks or unblocks every device of a type.
    pub fn set_type_blocked(&self, kind: RfkillType, blocked: bool) -> io::Result<()> {
        self.inner.write(&RfkillEvent {
            index: 0,
            kind,
            op: RfkillOp::ChangeAll,
            soft: blocked,
            hard: false,
        })
    }

    /// Whether there is a wireless radio.
    pub fn has_radios(&self) -> bool {
        self.inner
            .devices
            .borrow()
            .iter()
            .any(|device| device.kind.is_wireless())
    }

    /// Airplane mode (module docs).
    pub fn airplane_mode(&self) -> bool {
        let devices = self.inner.devices.borrow();
        let mut radios = devices
            .iter()
            .filter(|device| device.kind.is_wireless())
            .peekable();
        radios.peek().is_some() && radios.all(|device| device.soft || device.hard)
    }

    /// Turns airplane mode on or off (one `CHANGE_ALL` for `ALL`).
    pub fn set_airplane_mode(&self, on: bool) -> io::Result<()> {
        self.set_type_blocked(RfkillType::All, on)
    }

    /// Calls `callback` for each change.
    pub fn subscribe(&self, callback: impl FnMut(&RfkillChange) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }
}

impl Inner {
    /// Writes one whole event.
    fn write(&self, event: &RfkillEvent) -> io::Result<()> {
        if !self.writable {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "/dev/rfkill is open read-only",
            ));
        }
        let bytes = event.encode();
        let written = rustix::io::write(&self.fd, &bytes)?;
        if written == bytes.len() {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::WriteZero,
                format!("short write to rfkill: {written} of {} bytes", bytes.len()),
            ))
        }
    }

    /// Reads every record that is waiting.
    fn read_ready(&self) {
        if self.reading.replace(true) {
            // Re-entered from a callback: the outer loop reads on.
            return;
        }
        let mut buffer = [0u8; READ_BUFFER];
        loop {
            match rustix::io::read(&self.fd, &mut buffer[..]) {
                Ok(0) => {
                    log::debug!("rfkill: end of file; no more events will arrive");
                    self.registration.borrow_mut().take();
                    break;
                }
                Ok(count) => match RfkillEvent::parse(&buffer[..count]) {
                    Some(event) => self.apply(&event),
                    None => log::debug!("rfkill: skipped a record of {count} bytes"),
                },
                Err(Errno::AGAIN) => break,
                Err(Errno::INTR) => {}
                Err(error) => {
                    log::warn!("rfkill: reading failed: {error}; no more events will arrive");
                    self.registration.borrow_mut().take();
                    break;
                }
            }
        }
        self.reading.set(false);
    }

    fn apply(&self, event: &RfkillEvent) {
        match event.op {
            RfkillOp::Add => {
                let device = self.device_from(event);
                let replaced = {
                    let mut devices = self.devices.borrow_mut();
                    let replaced = devices
                        .iter()
                        .position(|known| known.index == device.index)
                        .map(|position| devices.remove(position));
                    devices.push(device.clone());
                    devices.sort_by_key(|device| device.index);
                    replaced
                };
                drop(replaced);
                self.callbacks.emit(&RfkillChange::Added(device));
            }
            RfkillOp::Del => {
                let removed = {
                    let mut devices = self.devices.borrow_mut();
                    devices
                        .iter()
                        .position(|device| device.index == event.index)
                        .map(|position| devices.remove(position))
                };
                if let Some(device) = removed {
                    self.callbacks.emit(&RfkillChange::Removed(device));
                }
            }
            RfkillOp::Change => {
                let outcome = {
                    let mut devices = self.devices.borrow_mut();
                    match devices
                        .iter_mut()
                        .find(|device| device.index == event.index)
                    {
                        Some(device) => {
                            let differs = device.soft != event.soft || device.hard != event.hard;
                            device.soft = event.soft;
                            device.hard = event.hard;
                            if device.name.is_empty() {
                                device.name = read_name(&self.roots, event.index);
                            }
                            differs.then(|| device.clone())
                        }
                        None => None,
                    }
                };
                let known = self
                    .devices
                    .borrow()
                    .iter()
                    .any(|device| device.index == event.index);
                if let Some(device) = outcome {
                    self.callbacks.emit(&RfkillChange::Changed(device));
                } else if !known {
                    // A CHANGE for a device never announced: it is new.
                    self.apply(&RfkillEvent {
                        op: RfkillOp::Add,
                        ..*event
                    });
                }
            }
            // The kernel only reads these.
            RfkillOp::ChangeAll => {}
        }
    }

    fn device_from(&self, event: &RfkillEvent) -> RfkillDevice {
        RfkillDevice {
            index: event.index,
            kind: event.kind,
            name: read_name(&self.roots, event.index),
            soft: event.soft,
            hard: event.hard,
        }
    }
}

/// `<sys>/class/rfkill/rfkill<idx>/name`, `""` when missing.
fn read_name(roots: &Roots, index: u32) -> String {
    let path: PathBuf = roots
        .class("rfkill")
        .join(format!("rfkill{index}"))
        .join("name");
    sysfs::read_trimmed(&path).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_follow_rfkill_h() {
        // include/uapi/linux/rfkill.h: struct rfkill_event { __u32 idx; __u8
        // type; __u8 op; __u8 soft, hard; }: idx 1, RFKILL_TYPE_BLUETOOTH (2),
        // RFKILL_OP_CHANGE (2), soft 1, hard 0.
        let mut bytes = 1u32.to_ne_bytes().to_vec();
        bytes.extend_from_slice(&[2, 2, 1, 0]);
        let event = RfkillEvent::parse(&bytes).unwrap();
        assert_eq!(
            event,
            RfkillEvent {
                index: 1,
                kind: RfkillType::Bluetooth,
                op: RfkillOp::Change,
                soft: true,
                hard: false,
            }
        );
        assert_eq!(event.encode().as_slice(), bytes.as_slice());
        // The extended record (a ninth byte, hard_block_reasons) parses.
        bytes.push(1);
        assert_eq!(RfkillEvent::parse(&bytes), Some(event));
        // Short records and unknown operations do not.
        assert_eq!(RfkillEvent::parse(&bytes[..7]), None);
        let mut unknown = bytes.clone();
        unknown[5] = 9;
        assert_eq!(RfkillEvent::parse(&unknown), None);
    }

    #[test]
    fn the_type_numbers_are_the_kernels() {
        for (raw, kind, name) in [
            (0, RfkillType::All, "all"),
            (1, RfkillType::Wlan, "wlan"),
            (2, RfkillType::Bluetooth, "bluetooth"),
            (3, RfkillType::Uwb, "uwb"),
            (4, RfkillType::Wimax, "wimax"),
            (5, RfkillType::Wwan, "wwan"),
            (6, RfkillType::Gps, "gps"),
            (7, RfkillType::Fm, "fm"),
            (8, RfkillType::Nfc, "nfc"),
        ] {
            assert_eq!(RfkillType::from_raw(raw), kind);
            assert_eq!(kind.raw(), raw);
            assert_eq!(kind.name(), name);
        }
        assert_eq!(RfkillType::from_raw(42), RfkillType::Other(42));
        assert_eq!(RfkillType::Other(42).raw(), 42);
        assert_eq!(RfkillType::Other(42).name(), "unknown");
        // rfkillOutput.js WIRELESS_TYPES.
        let wireless: Vec<&str> = (0..=9)
            .map(RfkillType::from_raw)
            .filter(|kind| kind.is_wireless())
            .map(RfkillType::name)
            .collect();
        assert_eq!(
            wireless,
            ["wlan", "bluetooth", "uwb", "wimax", "wwan", "nfc"]
        );
    }
}
