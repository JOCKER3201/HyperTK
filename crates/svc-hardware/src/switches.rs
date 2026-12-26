//! HyperTK, no upstream counterpart: switches through evdev, written from
//! the kernel's input interface (`include/uapi/linux/input.h`: `struct
//! input_event`, `EVIOCGNAME`, `EVIOCGSW`; `input-event-codes.h`: `EV_SW` =
//! 0x05, `SW_LID` = 0x00, `SW_TABLET_MODE` = 0x01). Owner: svc-hardware.
//!
//! [`Switch::find`] looks for the first `<sys>/class/input/event*` whose
//! `device/capabilities/sw` bitmap (hex words, most significant first, as
//! sysfs prints them) has the switch's bit, opens `<dev>/input/event<N>`
//! read-only, non-blocking, close-on-exec, reads the name (`EVIOCGNAME`)
//! and the state (`EVIOCGSW`), and then follows `EV_SW` events of that code
//! on the loop. The device going away (`ENODEV` on read) leaves the last
//! state and ends the subscription callbacks. The QML shell gets tablet mode
//! from HyperDE; this is the native source.
//!
//! A change takes effect at the `EV_SYN` / `SYN_REPORT` that closes it (the
//! evdev convention: a report is one consistent state), then the callbacks
//! run if the state differs. `SYN_DROPPED` (the client's buffer overflowed)
//! is handled as the kernel's input documentation says
//! (`Documentation/input/event-codes.rst`, "EV_SYN"): every event up to and
//! including the next `SYN_REPORT` is ignored, and at that `SYN_REPORT` the
//! state is read from the device with `EVIOCGSW` (a [`Switch::from_fd`]
//! stand-in, which has no device to ask, keeps its last state).
//!
//! [`Switch::find`] skips candidates that cannot be used as event devices
//! (also a regular file in a fixture tree) and returns `Ok(None)` when none
//! works; only when the first failure was a refused permission (the user is
//! not allowed to read the input devices) is that error returned, so that the
//! caller can say so.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use hypertk_core::{EventLoop, Interest, Readiness, Registration, Subscription};

use crate::callbacks::Callbacks;
use crate::evdev;
use crate::roots::Roots;
use crate::sysfs;

/// Which switch.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SwitchKind {
    /// `SW_TABLET_MODE`: on in tablet mode.
    TabletMode,
    /// `SW_LID`: on when the lid is closed.
    Lid,
}

impl SwitchKind {
    /// The `SW_*` code.
    pub fn code(self) -> u16 {
        match self {
            SwitchKind::Lid => 0x00,
            SwitchKind::TabletMode => 0x01,
        }
    }
}

struct Inner {
    kind: SwitchKind,
    path: PathBuf,
    name: String,
    fd: OwnedFd,
    /// Whether the descriptor is an event device (`EVIOCGSW` works), not a
    /// stand-in.
    is_device: bool,
    state: Cell<bool>,
    /// The state the events since the last `SYN_REPORT` ask for.
    pending: Cell<Option<bool>>,
    /// A `SYN_DROPPED` came: the events up to the next `SYN_REPORT` are
    /// ignored and the state is read from the device there.
    dropped: Cell<bool>,
    /// Tests: the state a stand-in's "device" reports (`EVIOCGSW`).
    #[cfg(test)]
    test_device_state: Cell<Option<bool>>,
    carry: RefCell<Vec<u8>>,
    callbacks: Rc<Callbacks<bool>>,
    registration: RefCell<Option<Registration>>,
}

/// One switch. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct Switch {
    inner: Rc<Inner>,
}

impl fmt::Debug for Switch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Switch")
            .field("kind", &self.inner.kind)
            .field("name", &self.inner.name)
            .field("state", &self.inner.state.get())
            .finish()
    }
}

impl Switch {
    /// The first device with the switch (module docs), if any. Candidates are
    /// the event devices whose `sw` capability has the bit, in the order of
    /// their numbers; one that cannot be opened or is not an event device is
    /// skipped. When none could be used and the first failure was a refused
    /// permission, that error is returned (the caller may want to say that
    /// the user needs access to the input devices); otherwise `Ok(None)`.
    pub fn find(roots: &Roots, kind: SwitchKind) -> io::Result<Option<Switch>> {
        let class = roots.class("input");
        let mut denied = None;
        for node in sysfs::entry_names(&class)? {
            if !evdev::is_event_node_name(&node) {
                continue;
            }
            let capabilities = class
                .join(&node)
                .join("device")
                .join("capabilities")
                .join("sw");
            let Ok(text) = std::fs::read_to_string(&capabilities) else {
                continue;
            };
            let Some(bits) = evdev::parse_sysfs_bitmap(&text) else {
                log::debug!(
                    "{}: cannot parse the switch bitmap {text:?}",
                    capabilities.display()
                );
                continue;
            };
            if !evdev::bit_is_set(&bits, usize::from(kind.code())) {
                continue;
            }
            let path = roots.input_dir().join(&node);
            match Switch::open(&path, kind) {
                Ok(switch) => return Ok(Some(switch)),
                Err(error) => {
                    log::debug!("{}: cannot use it as a switch: {error}", path.display());
                    if error.kind() == io::ErrorKind::PermissionDenied && denied.is_none() {
                        denied = Some(error);
                    }
                }
            }
        }
        match denied {
            Some(error) => Err(error),
            None => Ok(None),
        }
    }

    /// The switch of the event device at `path`.
    pub fn open(path: &Path, kind: SwitchKind) -> io::Result<Switch> {
        let fd = evdev::open_event_device(path)?;
        let name = evdev::device_name(fd.as_fd())?;
        let state = evdev::switch_state(&fd, kind.code())?;
        Switch::create(fd, kind, path.to_owned(), name, state, true)
    }

    /// Events read from `fd` (tests: a socket that carries `input_event`
    /// records); `state` is the initial state (no `EVIOCGSW` on a socket).
    pub fn from_fd(fd: OwnedFd, kind: SwitchKind, name: &str, state: bool) -> io::Result<Switch> {
        Switch::create(fd, kind, PathBuf::new(), name.to_owned(), state, false)
    }

    fn create(
        fd: OwnedFd,
        kind: SwitchKind,
        path: PathBuf,
        name: String,
        state: bool,
        is_device: bool,
    ) -> io::Result<Switch> {
        let event_loop = EventLoop::current().ok_or_else(crate::uevent::no_loop)?;
        let flags = rustix::fs::fcntl_getfl(&fd)?;
        rustix::fs::fcntl_setfl(&fd, flags | rustix::fs::OFlags::NONBLOCK)?;
        let inner = Rc::new(Inner {
            kind,
            path,
            name,
            fd,
            is_device,
            state: Cell::new(state),
            pending: Cell::new(None),
            dropped: Cell::new(false),
            #[cfg(test)]
            test_device_state: Cell::new(None),
            carry: RefCell::new(Vec::new()),
            callbacks: Callbacks::new(),
            registration: RefCell::new(None),
        });
        let weak: Weak<Inner> = Rc::downgrade(&inner);
        let registration =
            event_loop.add_fd(inner.fd.as_fd(), Interest::READABLE, move |_: Readiness| {
                if let Some(inner) = weak.upgrade() {
                    inner.read_ready();
                }
            })?;
        *inner.registration.borrow_mut() = Some(registration);
        Ok(Switch { inner })
    }

    /// Which switch.
    pub fn kind(&self) -> SwitchKind {
        self.inner.kind
    }

    /// The device node (empty for `from_fd`).
    pub fn path(&self) -> PathBuf {
        self.inner.path.clone()
    }

    /// The device's name.
    pub fn name(&self) -> String {
        self.inner.name.clone()
    }

    /// Whether the switch is on.
    pub fn state(&self) -> bool {
        self.inner.state.get()
    }

    /// Calls `callback` with each new state.
    pub fn subscribe(&self, callback: impl FnMut(&bool) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }
}

impl Inner {
    fn read_ready(&self) {
        let drained = {
            let mut carry = self.carry.borrow_mut();
            evdev::drain(self.fd.as_fd(), &mut carry)
        };
        for event in drained.events {
            match (event.kind, event.code) {
                (evdev::EV_SYN, evdev::SYN_DROPPED) => {
                    // Events were lost: ignore what comes up to the next
                    // report, then ask the device.
                    self.pending.set(None);
                    self.dropped.set(true);
                }
                (evdev::EV_SYN, evdev::SYN_REPORT) if self.dropped.get() => {
                    self.dropped.set(false);
                    self.pending.set(None);
                    match self.device_state() {
                        Some(Ok(state)) => self.set_state(state),
                        Some(Err(error)) => log::warn!("{}: {error}", self.path.display()),
                        None => {}
                    }
                }
                _ if self.dropped.get() => {}
                (evdev::EV_SW, code) if code == self.kind.code() => {
                    self.pending.set(Some(event.value != 0));
                }
                (evdev::EV_SYN, evdev::SYN_REPORT) => {
                    if let Some(state) = self.pending.take() {
                        self.set_state(state);
                    }
                }
                _ => {}
            }
        }
        if let Some(error) = drained.failure {
            if evdev::is_device_gone(&error) {
                log::info!("{}: the device went away", self.path.display());
            } else if error.kind() != io::ErrorKind::UnexpectedEof {
                log::warn!("{}: reading events failed: {error}", self.path.display());
            }
            // The last state stays; nothing more will arrive.
            self.registration.borrow_mut().take();
        }
    }

    /// The state the device reports (`EVIOCGSW`); `None` for a stand-in.
    fn device_state(&self) -> Option<io::Result<bool>> {
        #[cfg(test)]
        if let Some(state) = self.test_device_state.get() {
            return Some(Ok(state));
        }
        self.is_device
            .then(|| evdev::switch_state(&self.fd, self.kind.code()))
    }

    fn set_state(&self, state: bool) {
        if self.state.replace(state) != state {
            self.callbacks.emit(&state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::{Duration, Instant};

    use rustix::net::{AddressFamily, SocketFlags, SocketType};

    /// A `struct input_event` as a 64-bit kernel writes it (a zero time
    /// stamp, `type`, `code`, `value`).
    fn input_event(kind: u16, code: u16, value: i32) -> Vec<u8> {
        let mut bytes = vec![0u8; 16];
        bytes.extend_from_slice(&kind.to_ne_bytes());
        bytes.extend_from_slice(&code.to_ne_bytes());
        bytes.extend_from_slice(&value.to_ne_bytes());
        bytes
    }

    fn send(fd: &OwnedFd, bytes: &[u8]) {
        assert_eq!(rustix::io::write(fd, bytes).unwrap(), bytes.len());
    }

    fn run_for(event_loop: &EventLoop, duration: Duration) {
        let end = Instant::now() + duration;
        while Instant::now() < end {
            event_loop.dispatch(Some(Duration::from_millis(5))).unwrap();
        }
    }

    #[test]
    fn after_syn_dropped_the_events_up_to_the_report_are_ignored_and_the_device_is_read_there() {
        if cfg!(not(target_pointer_width = "64")) {
            return;
        }
        let event_loop = EventLoop::new().unwrap();
        let (ours, kernel) = rustix::net::socketpair(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC,
            None,
        )
        .unwrap();
        let switch = Switch::from_fd(ours, SwitchKind::TabletMode, "Test switch", false).unwrap();
        let states = Rc::new(RefCell::new(Vec::new()));
        let _subscription = {
            let states = states.clone();
            switch.subscribe(move |state| states.borrow_mut().push(*state))
        };
        let (ev_syn, ev_sw, syn_report, syn_dropped) = (0x00, 0x05, 0x00, 0x03);
        let tablet = SwitchKind::TabletMode.code();

        // The overflow, then a half event of the lost stream: nothing yet,
        // and the device is not asked at the SYN_DROPPED.
        switch.inner.test_device_state.set(Some(false));
        let mut packet = input_event(ev_syn, syn_dropped, 0);
        packet.extend(input_event(ev_sw, tablet, 1));
        send(&kernel, &packet);
        run_for(&event_loop, Duration::from_millis(40));
        assert!(!switch.state());
        // The device changes before the report; the report reads it (the
        // EV_SW 1 before it is ignored, the device says on).
        switch.inner.test_device_state.set(Some(true));
        let mut packet = input_event(ev_sw, tablet, 0);
        packet.extend(input_event(ev_syn, syn_report, 0));
        send(&kernel, &packet);
        run_for(&event_loop, Duration::from_millis(40));
        assert!(
            switch.state(),
            "the state the device reports at the SYN_REPORT"
        );
        assert_eq!(*states.borrow(), [true]);

        // Afterwards events count again.
        switch.inner.test_device_state.set(None);
        let mut packet = input_event(ev_sw, tablet, 0);
        packet.extend(input_event(ev_syn, syn_report, 0));
        send(&kernel, &packet);
        run_for(&event_loop, Duration::from_millis(40));
        assert!(!switch.state());
        assert_eq!(*states.borrow(), [true, false]);

        // A stand-in without a device keeps its state across a drop: the
        // events in between do not count.
        let mut packet = input_event(ev_syn, syn_dropped, 0);
        packet.extend(input_event(ev_sw, tablet, 1));
        packet.extend(input_event(ev_syn, syn_report, 0));
        send(&kernel, &packet);
        run_for(&event_loop, Duration::from_millis(40));
        assert!(!switch.state());
        assert_eq!(states.borrow().len(), 2);
    }

    #[test]
    fn the_codes_are_the_headers() {
        // include/uapi/linux/input-event-codes.h: SW_LID 0x00, SW_TABLET_MODE 0x01.
        assert_eq!(SwitchKind::Lid.code(), 0x00);
        assert_eq!(SwitchKind::TabletMode.code(), 0x01);
    }
}
