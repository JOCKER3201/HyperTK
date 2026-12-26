//! HyperTK, no upstream counterpart: kernel uevents, written from the
//! kernel's documented format (a `NETLINK_KOBJECT_UEVENT` datagram of the
//! kernel multicast group 1: `ACTION@DEVPATH\0`, then `KEY=VALUE\0` pairs
//! with at least `ACTION`, `DEVPATH`, `SUBSYSTEM`, `SEQNUM`). Owner:
//! svc-hardware.
//!
//! [`Uevents::open`] binds a non-blocking, close-on-exec netlink socket to
//! group 1 (no root needed) and reads it on the loop; messages of udev's
//! group (they start with `libudev\0`) and anything that does not parse are
//! skipped. [`Uevents::from_fd`] reads the same datagrams from any datagram
//! socket (tests send them through a `socketpair`). Subscribers filter by
//! subsystem. Backlight brightness changes arrive as `change` events of the
//! `backlight` subsystem (the kernel's backlight class sends one when the
//! brightness changes, also by a hotkey).

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::rc::{Rc, Weak};

use hypertk_core::{EventLoop, Interest, Readiness, Registration, Subscription};
use rustix::fs::OFlags;
use rustix::net::{AddressFamily, SocketFlags, SocketType, netlink};

/// The kernel's uevent multicast group (`1 << 0`; udev's is group 2).
const KERNEL_GROUP: u32 = 1;

/// The receive buffer to ask for: 256 KiB, of which the kernel grants what
/// `net.core.rmem_max` allows (a burst of uevents at boot is large).
const RECEIVE_BUFFER: usize = 256 * 1024;

/// The least receive buffer worth running with (a warning below it).
const MINIMUM_RECEIVE_BUFFER: usize = 128 * 1024;

/// The largest datagram read (the kernel's `UEVENT_BUFFER_SIZE` is 2 KiB and
/// its environment limit 4 KiB).
const DATAGRAM: usize = 16 * 1024;

/// The prefix of udev's own messages.
const LIBUDEV_PREFIX: &[u8] = b"libudev\0";

/// One uevent.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Uevent {
    /// `ACTION` (`add`, `remove`, `change`, `move`, `online`, `offline`,
    /// `bind`, `unbind`).
    pub action: String,
    /// `DEVPATH` (below `/sys`, with a leading `/`).
    pub devpath: String,
    /// `SUBSYSTEM`.
    pub subsystem: String,
    /// Every `KEY=VALUE` pair, the three above included.
    pub vars: BTreeMap<String, String>,
}

impl Uevent {
    /// Parses one datagram; `None` for udev's messages and anything without
    /// `ACTION`, `DEVPATH` and `SUBSYSTEM` (the header's `ACTION@DEVPATH`
    /// stands in for the first two when the pairs lack them).
    pub fn parse(datagram: &[u8]) -> Option<Uevent> {
        if datagram.starts_with(LIBUDEV_PREFIX) {
            return None;
        }
        let mut fields = datagram.split(|&byte| byte == 0);
        let header = std::str::from_utf8(fields.next()?).ok()?;
        let (header_action, header_devpath) = header.split_once('@')?;
        let mut vars = BTreeMap::new();
        for field in fields {
            if field.is_empty() {
                continue;
            }
            let Ok(field) = std::str::from_utf8(field) else {
                continue;
            };
            if let Some((key, value)) = field.split_once('=') {
                vars.insert(key.to_owned(), value.to_owned());
            }
        }
        let action = vars
            .entry("ACTION".to_owned())
            .or_insert_with(|| header_action.to_owned())
            .clone();
        let devpath = vars
            .entry("DEVPATH".to_owned())
            .or_insert_with(|| header_devpath.to_owned())
            .clone();
        let subsystem = vars.get("SUBSYSTEM")?.clone();
        if action.is_empty() || devpath.is_empty() {
            return None;
        }
        Some(Uevent {
            action,
            devpath,
            subsystem,
            vars,
        })
    }

    /// The datagram the kernel would send for this event (tests): the
    /// header `ACTION@DEVPATH`, then `ACTION`, `DEVPATH`, `SUBSYSTEM`, then
    /// the other pairs of [`vars`](Uevent::vars), each followed by a NUL.
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(format!("{}@{}", self.action, self.devpath).as_bytes());
        bytes.push(0);
        let mut push = |key: &str, value: &str| {
            bytes.extend_from_slice(format!("{key}={value}").as_bytes());
            bytes.push(0);
        };
        push("ACTION", &self.action);
        push("DEVPATH", &self.devpath);
        push("SUBSYSTEM", &self.subsystem);
        for (key, value) in &self.vars {
            if !matches!(key.as_str(), "ACTION" | "DEVPATH" | "SUBSYSTEM") {
                push(key, value);
            }
        }
        bytes
    }
}

type Callback = Rc<RefCell<dyn FnMut(&Uevent)>>;

struct Subscriber {
    id: u64,
    subsystem: Option<String>,
    callback: Callback,
}

struct Shared {
    fd: OwnedFd,
    subscribers: RefCell<Vec<Subscriber>>,
    next_id: Cell<u64>,
    registration: RefCell<Option<Registration>>,
}

/// A uevent source on the loop. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct Uevents {
    inner: Rc<Shared>,
}

impl fmt::Debug for Uevents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Uevents").finish_non_exhaustive()
    }
}

impl Uevents {
    /// The kernel's uevents (module docs).
    pub fn open() -> io::Result<Uevents> {
        let fd = rustix::net::socket_with(
            AddressFamily::NETLINK,
            SocketType::DGRAM,
            SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
            Some(netlink::KOBJECT_UEVENT),
        )?;
        if let Err(error) = rustix::net::sockopt::set_socket_recv_buffer_size(&fd, RECEIVE_BUFFER) {
            log::warn!("cannot enlarge the uevent receive buffer: {error}");
        }
        match rustix::net::sockopt::socket_recv_buffer_size(&fd) {
            Ok(size) if size < MINIMUM_RECEIVE_BUFFER => {
                log::warn!("the uevent receive buffer is only {size} bytes; events may be lost")
            }
            _ => {}
        }
        rustix::net::bind(&fd, &netlink::SocketAddrNetlink::new(0, KERNEL_GROUP))?;
        Uevents::from_fd(fd)
    }

    /// Uevents read from a datagram socket (tests).
    pub fn from_fd(fd: OwnedFd) -> io::Result<Uevents> {
        let event_loop = EventLoop::current().ok_or_else(no_loop)?;
        let flags = rustix::fs::fcntl_getfl(&fd)?;
        rustix::fs::fcntl_setfl(&fd, flags | OFlags::NONBLOCK)?;
        let inner = Rc::new(Shared {
            fd,
            subscribers: RefCell::new(Vec::new()),
            next_id: Cell::new(1),
            registration: RefCell::new(None),
        });
        let weak = Rc::downgrade(&inner);
        let registration =
            event_loop.add_fd(inner.fd.as_fd(), Interest::READABLE, move |_: Readiness| {
                if let Some(shared) = weak.upgrade() {
                    shared.read_ready();
                }
            })?;
        *inner.registration.borrow_mut() = Some(registration);
        Ok(Uevents { inner })
    }

    /// Calls `callback` for each event of `subsystem` (`None`: every event).
    pub fn subscribe(
        &self,
        subsystem: Option<&str>,
        callback: impl FnMut(&Uevent) + 'static,
    ) -> Subscription {
        let id = self.inner.next_id.get();
        self.inner.next_id.set(id + 1);
        self.inner.subscribers.borrow_mut().push(Subscriber {
            id,
            subsystem: subsystem.map(str::to_owned),
            callback: Rc::new(RefCell::new(callback)),
        });
        let weak: Weak<Shared> = Rc::downgrade(&self.inner);
        Subscription::new(move || {
            if let Some(shared) = weak.upgrade() {
                let removed = {
                    let mut subscribers = shared.subscribers.borrow_mut();
                    subscribers
                        .iter()
                        .position(|subscriber| subscriber.id == id)
                        .map(|index| subscribers.remove(index))
                };
                drop(removed);
            }
        })
    }
}

impl Uevents {
    /// What happens when the kernel reports lost events (`ENOBUFS`): one
    /// synthetic `change` event per subscribed subsystem.
    #[cfg(test)]
    pub(crate) fn resynchronise(&self) {
        self.inner.resynchronise();
    }
}

/// The error of a constructor called on a thread without an `EventLoop`.
pub(crate) fn no_loop() -> io::Error {
    io::Error::other("this thread has no hypertk_core::EventLoop")
}

impl Shared {
    /// Reads every datagram that is waiting.
    fn read_ready(&self) {
        let mut buffer = vec![0u8; DATAGRAM];
        loop {
            match rustix::io::read(&self.fd, &mut buffer[..]) {
                Ok(0) => {
                    // An empty datagram is legal on a datagram socket.
                }
                Ok(count) => {
                    if let Some(event) = Uevent::parse(&buffer[..count]) {
                        self.deliver(&event);
                    }
                }
                Err(rustix::io::Errno::AGAIN) => return,
                Err(rustix::io::Errno::INTR) => {}
                Err(rustix::io::Errno::NOBUFS) => {
                    log::warn!(
                        "uevents were lost (receive buffer full); asking everyone to re-read"
                    );
                    self.resynchronise();
                }
                Err(error) => {
                    log::warn!("reading uevents failed: {error}; no more will arrive");
                    self.registration.borrow_mut().take();
                    return;
                }
            }
        }
    }

    /// One synthetic `change` per subscribed subsystem, so every subscriber
    /// reads its device again.
    fn resynchronise(&self) {
        let mut subsystems: Vec<String> = self
            .subscribers
            .borrow()
            .iter()
            .filter_map(|subscriber| subscriber.subsystem.clone())
            .collect();
        subsystems.sort();
        subsystems.dedup();
        if subsystems.is_empty() && !self.subscribers.borrow().is_empty() {
            subsystems.push(String::new());
        }
        for subsystem in subsystems {
            self.deliver(&Uevent {
                action: "change".to_owned(),
                devpath: String::new(),
                subsystem,
                vars: BTreeMap::new(),
            });
        }
    }

    fn deliver(&self, event: &Uevent) {
        let snapshot: Vec<(u64, Callback)> = self
            .subscribers
            .borrow()
            .iter()
            .filter(|subscriber| {
                subscriber
                    .subsystem
                    .as_deref()
                    .is_none_or(|wanted| wanted == event.subsystem)
            })
            .map(|subscriber| (subscriber.id, subscriber.callback.clone()))
            .collect();
        for (id, callback) in snapshot {
            let still = self
                .subscribers
                .borrow()
                .iter()
                .any(|subscriber| subscriber.id == id);
            if !still {
                continue;
            }
            match callback.try_borrow_mut() {
                Ok(mut callback) => callback(event),
                Err(_) => log::warn!("a uevent callback was re-entered; skipped"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::net::{AddressFamily, SocketFlags, SocketType};

    /// A datagram as the kernel writes it for a backlight change.
    const KERNEL_DATAGRAM: &[u8] = b"change@/devices/pci0000:00/0000:00:02.0/backlight/acpi_video0\0ACTION=change\0DEVPATH=/devices/pci0000:00/0000:00:02.0/backlight/acpi_video0\0SUBSYSTEM=backlight\0SEQNUM=4711\0";

    #[test]
    fn parses_the_kernels_format() {
        let event = Uevent::parse(KERNEL_DATAGRAM).expect("a uevent");
        assert_eq!(event.action, "change");
        assert_eq!(
            event.devpath,
            "/devices/pci0000:00/0000:00:02.0/backlight/acpi_video0"
        );
        assert_eq!(event.subsystem, "backlight");
        assert_eq!(event.vars.get("SEQNUM").map(String::as_str), Some("4711"));
        assert_eq!(event.vars.len(), 4);
    }

    #[test]
    fn skips_udev_messages_and_incomplete_ones() {
        assert_eq!(Uevent::parse(b"libudev\0\xfe\xed\xca\xfe rest"), None);
        // No SUBSYSTEM.
        assert_eq!(
            Uevent::parse(b"add@/devices/x\0ACTION=add\0DEVPATH=/devices/x\0"),
            None
        );
        // No header separator.
        assert_eq!(Uevent::parse(b"garbage\0SUBSYSTEM=x\0"), None);
        assert_eq!(Uevent::parse(b""), None);
        // The header stands in for ACTION and DEVPATH.
        let event = Uevent::parse(b"add@/devices/x\0SUBSYSTEM=leds\0").unwrap();
        assert_eq!(
            (event.action.as_str(), event.devpath.as_str()),
            ("add", "/devices/x")
        );
    }

    #[test]
    fn lost_events_make_every_subscriber_read_again() {
        let _event_loop = EventLoop::new().unwrap();
        let (ours, _kernel) = rustix::net::socketpair(
            AddressFamily::UNIX,
            SocketType::DGRAM,
            SocketFlags::CLOEXEC,
            None,
        )
        .unwrap();
        let uevents = Uevents::from_fd(ours).unwrap();
        let seen = |subsystem: Option<&str>| {
            let list = Rc::new(RefCell::new(Vec::new()));
            let sink = list.clone();
            let subscription = uevents.subscribe(subsystem, move |event: &Uevent| {
                sink.borrow_mut().push(event.clone());
            });
            (list, subscription)
        };
        let (all, _all) = seen(None);
        let (backlights, _backlights) = seen(Some("backlight"));
        let (leds, _leds) = seen(Some("leds"));
        let (twice, _twice) = seen(Some("leds"));
        uevents.resynchronise();
        let synthetic = |subsystem: &str| Uevent {
            action: "change".to_owned(),
            devpath: String::new(),
            subsystem: subsystem.to_owned(),
            vars: BTreeMap::new(),
        };
        assert_eq!(*backlights.borrow(), [synthetic("backlight")]);
        assert_eq!(*leds.borrow(), [synthetic("leds")]);
        assert_eq!(*twice.borrow(), [synthetic("leds")]);
        assert_eq!(*all.borrow(), [synthetic("backlight"), synthetic("leds")]);

        // Only a subscriber of everything: one event without a subsystem.
        let (only, subscription) = {
            let list = Rc::new(RefCell::new(Vec::new()));
            let sink = list.clone();
            (
                list,
                uevents.subscribe(None, move |event: &Uevent| {
                    sink.borrow_mut().push(event.clone())
                }),
            )
        };
        drop((_all, _backlights, _leds, _twice));
        uevents.resynchronise();
        assert_eq!(*only.borrow(), [synthetic("")]);
        drop(subscription);
    }

    #[test]
    fn encode_and_parse_agree() {
        let mut event = Uevent {
            action: "add".to_owned(),
            devpath: "/devices/virtual/leds/white:torch".to_owned(),
            subsystem: "leds".to_owned(),
            vars: BTreeMap::new(),
        };
        event.vars.insert("SEQNUM".to_owned(), "9".to_owned());
        let datagram = event.encode();
        assert!(datagram.starts_with(b"add@/devices/virtual/leds/white:torch\0ACTION=add\0"));
        let parsed = Uevent::parse(&datagram).unwrap();
        assert_eq!(parsed.action, "add");
        assert_eq!(parsed.subsystem, "leds");
        assert_eq!(parsed.vars.get("SEQNUM").map(String::as_str), Some("9"));
        // Encoding the parsed event again gives the same bytes.
        assert_eq!(parsed.encode(), datagram);
    }
}
