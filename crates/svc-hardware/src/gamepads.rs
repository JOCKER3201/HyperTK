// Ported from mpvbackground 0.0.1 (MIT):
//   crates/daemon/src/gamepad.rs
// See LICENSES/MIT-mpvbackground.txt.
//
// PORT: calloop's loop, the hand-written inotify reader and libc's ioctl
//       become hypertk-core's EventLoop (add_fd, watch_path, Timer) and
//       rustix (ioctls through rustix::ioctl); the roots are parameters.

//! Gamepad activity for the screensaver. Owner: svc-hardware.
//!
//! The behaviour of mpvbackground's `gamepad.rs`, with its constants and
//! its tests carried over: an event device under `<dev>/input` (`event*`
//! names only) is a gamepad when it has `EV_KEY` and `EV_ABS` and one of
//! the buttons `BTN_JOYSTICK` (0x120) to `BTN_THUMBR` (0x13e)
//! (`is_gamepad`); its sysfs twin under `<sys>/class/input` gives the name
//! and the capability bitmaps before opening (`sysfs_info`). Devices are
//! opened read-only and non-blocking; `EACCES` (the ACL that udev or logind
//! adds may come late) is retried after the `RETRY_DELAYS`, then reported
//! once. Activity: a key press or release, or an axis that moved more than
//! its threshold from the baseline taken at open (`axis_threshold` from
//! `EVIOCGABS`'s `min`, `max`, `flat`; `axis_moved`), debounced to one
//! report per `DEBOUNCE` (1 s) per device. Hot-plug: an inotify watch on
//! `<dev>/input` (`CREATE`, `ATTRIB` (ACL changes), `DELETE`) probes or
//! forgets nodes; a device that goes away (`ENODEV`) is forgotten.
//!
//! [`GamepadsChange::Denied`] is for nodes that sysfs identifies as gamepads
//! and that stay unreadable after the retries (or when `ATTRIB` shows them
//! unreadable): a keyboard or mouse node that cannot be read is expected and
//! not reported. A node that is no event device at all (any other failure of
//! the probe) is skipped, its failure logged once at debug level. When
//! `<dev>/input` is removed (the watch ends) all gamepads are removed and
//! the watch starts again from `<dev>`.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use hypertk_core::{
    EventLoop, Interest, Readiness, Registration, Subscription, Timer, WatchEvent, WatchMask,
};

use crate::callbacks::Callbacks;
use crate::evdev::{self, ABS_MAX, EV_ABS, EV_KEY, KEY_MAX};
use crate::roots::Roots;
use crate::sysfs;

/// At most one activity report per device per this interval.
const DEBOUNCE: Duration = Duration::from_secs(1);

/// Delays of the retries after a node appears that is not yet readable (udev
/// applies its permissions and ACLs a moment after the node is created).
const RETRY_DELAYS: [Duration; 4] = [
    Duration::from_millis(100),
    Duration::from_millis(300),
    Duration::from_millis(1000),
    Duration::from_millis(2000),
];

/// A gamepad.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct GamepadInfo {
    /// The device node.
    pub path: PathBuf,
    /// The device's name.
    pub name: String,
}

/// What [`Gamepads`] reports.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum GamepadsChange {
    /// A gamepad was opened.
    Added(GamepadInfo),
    /// A gamepad went away.
    Removed(GamepadInfo),
    /// A gamepad was used (debounced).
    Activity(GamepadInfo),
    /// A gamepad node cannot be opened (permissions), reported once.
    Denied(PathBuf),
}

// ---------------------------------------------------------------------------
// Pure helpers (mpvbackground's, with their tests)
// ---------------------------------------------------------------------------

/// A gamepad or joystick reports keys (buttons in `BTN_JOYSTICK..=BTN_THUMBR`,
/// which includes `BTN_GAMEPAD`) and absolute axes. Keyboards and mice have no
/// such button; touchpads and tablets have no buttons in that range either.
fn is_gamepad(ev_bits: &[u8], key_bits: &[u8]) -> bool {
    evdev::bit_is_set(ev_bits, usize::from(EV_KEY))
        && evdev::bit_is_set(ev_bits, usize::from(EV_ABS))
        && evdev::any_bit_set(key_bits, evdev::BTN_JOYSTICK, evdev::BTN_THUMBR)
}

/// Movement of an axis (in raw units) that counts as activity: more than the
/// device's dead zone (`flat`), but at least 10 % of its range.
fn axis_threshold(min: i32, max: i32, flat: i32) -> i32 {
    let tenth = (i64::from(max) - i64::from(min)) / 10;
    i64::from(flat).max(tenth).clamp(0, i64::from(i32::MAX)) as i32
}

/// Whether `value` is farther than `threshold` from the `baseline`.
fn axis_moved(baseline: i32, value: i32, threshold: i32) -> bool {
    (i64::from(value) - i64::from(baseline)).abs() > i64::from(threshold)
}

/// `(name, is_gamepad)` of an evdev node from sysfs, which is world-readable
/// even when `/dev/input/eventN` is not.
fn sysfs_info(sysfs_dir: &Path, node: &str) -> Option<(String, bool)> {
    let device = sysfs_dir.join(node).join("device");
    let name = sysfs::read_trimmed(&device.join("name")).ok()?;
    let ev =
        evdev::parse_sysfs_bitmap(&std::fs::read_to_string(device.join("capabilities/ev")).ok()?)?;
    let key =
        evdev::parse_sysfs_bitmap(&std::fs::read_to_string(device.join("capabilities/key")).ok()?)?;
    Some((name, is_gamepad(&ev, &key)))
}

/// At most one `true` per interval.
struct Debounce {
    last: Option<Instant>,
}

impl Debounce {
    fn new() -> Debounce {
        Debounce { last: None }
    }

    fn ready(&mut self, now: Instant) -> bool {
        match self.last {
            Some(last) if now.saturating_duration_since(last) < DEBOUNCE => false,
            _ => {
                self.last = Some(now);
                true
            }
        }
    }
}

// ---------------------------------------------------------------------------
// One device
// ---------------------------------------------------------------------------

struct Axis {
    threshold: i32,
    /// The value at the previous activity report (at first: at open).
    baseline: i32,
}

struct Device {
    info: GamepadInfo,
    axes: HashMap<u16, Axis>,
    debounce: Debounce,
    carry: Vec<u8>,
}

impl Device {
    /// Feeds one input event; `true` when it counts as activity: a button
    /// press, or an axis that moved beyond its threshold since the previous
    /// activity on that axis.
    fn process(&mut self, kind: u16, code: u16, value: i32) -> bool {
        match kind {
            EV_KEY => value == 1,
            EV_ABS => match self.axes.get_mut(&code) {
                Some(axis) if axis_moved(axis.baseline, value, axis.threshold) => {
                    axis.baseline = value;
                    true
                }
                _ => false,
            },
            _ => false,
        }
    }
}

/// Opens `path`; `Ok(None)` when it is not a gamepad.
fn open_gamepad(path: &Path) -> io::Result<Option<(OwnedFd, Device)>> {
    let fd = evdev::open_event_device(path)?;
    let ev_bits = evdev::event_types(fd.as_fd())?;
    if !evdev::bit_is_set(&ev_bits, usize::from(EV_KEY))
        || !evdev::bit_is_set(&ev_bits, usize::from(EV_ABS))
    {
        return Ok(None);
    }
    let mut key_bits = [0u8; KEY_MAX / 8 + 1];
    evdev::code_bits(fd.as_fd(), EV_KEY, &mut key_bits)?;
    if !is_gamepad(&ev_bits, &key_bits) {
        return Ok(None);
    }
    let mut abs_bits = [0u8; ABS_MAX / 8 + 1];
    evdev::code_bits(fd.as_fd(), EV_ABS, &mut abs_bits)?;
    let mut axes = HashMap::new();
    for code in (0..=ABS_MAX as u16).filter(|&code| evdev::bit_is_set(&abs_bits, usize::from(code)))
    {
        let Ok(info) = evdev::abs_info(fd.as_fd(), code) else {
            continue;
        };
        if info.maximum <= info.minimum {
            continue;
        }
        axes.insert(
            code,
            Axis {
                threshold: axis_threshold(info.minimum, info.maximum, info.flat),
                baseline: info.value,
            },
        );
    }
    let name = evdev::device_name(fd.as_fd()).unwrap_or_else(|_| String::from("unknown device"));
    let device = Device {
        info: GamepadInfo {
            path: path.to_owned(),
            name,
        },
        axes,
        debounce: Debounce::new(),
        carry: Vec::new(),
    };
    Ok(Some((fd, device)))
}

// ---------------------------------------------------------------------------
// The service
// ---------------------------------------------------------------------------

/// An open gamepad node.
struct Open {
    generation: u64,
    fd: OwnedFd,
    device: RefCell<Device>,
    registration: RefCell<Option<Registration>>,
}

enum Probe {
    Added,
    Denied,
    Skipped,
}

struct Shared {
    event_loop: EventLoop,
    dev: PathBuf,
    input_dir: PathBuf,
    sysfs_dir: PathBuf,
    callbacks: Rc<Callbacks<GamepadsChange>>,
    devices: RefCell<BTreeMap<PathBuf, Rc<Open>>>,
    /// The nodes whose permission problem was reported.
    denied_reported: RefCell<HashSet<PathBuf>>,
    /// The nodes whose failure to probe was logged.
    failed_reported: RefCell<HashSet<PathBuf>>,
    /// Pending retries of nodes that were not yet readable.
    retries: RefCell<HashMap<PathBuf, Timer>>,
    /// The watch on `<dev>/input`, or on `<dev>` while `input` is missing.
    watch: RefCell<Option<Registration>>,
    next_generation: Cell<u64>,
}

/// The gamepads, kept current. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct Gamepads {
    inner: Rc<Shared>,
}

impl fmt::Debug for Gamepads {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Gamepads")
            .field("open", &self.inner.devices.borrow().len())
            .finish()
    }
}

impl Gamepads {
    /// Scans `<dev>/input` and watches it (module docs); a missing directory
    /// is an empty list (watched from `<dev>`).
    pub fn new(roots: &Roots) -> io::Result<Gamepads> {
        let event_loop = EventLoop::current().ok_or_else(crate::uevent::no_loop)?;
        let shared = Rc::new(Shared {
            event_loop,
            dev: roots.dev.clone(),
            input_dir: roots.input_dir(),
            sysfs_dir: roots.class("input"),
            callbacks: Callbacks::new(),
            devices: RefCell::new(BTreeMap::new()),
            denied_reported: RefCell::new(HashSet::new()),
            failed_reported: RefCell::new(HashSet::new()),
            retries: RefCell::new(HashMap::new()),
            watch: RefCell::new(None),
            next_generation: Cell::new(0),
        });
        // Watch first, scan second: a device plugged in between is seen
        // twice (`probe` skips known paths) instead of not at all.
        shared.watch_directory()?;
        shared.scan();
        log::debug!("gamepads: {} open", shared.devices.borrow().len());
        Ok(Gamepads { inner: shared })
    }

    /// The open gamepads, by path.
    pub fn list(&self) -> Vec<GamepadInfo> {
        self.inner
            .devices
            .borrow()
            .values()
            .map(|open| open.device.borrow().info.clone())
            .collect()
    }

    /// Calls `callback` for each change.
    pub fn subscribe(&self, callback: impl FnMut(&GamepadsChange) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }
}

impl Shared {
    /// Watches `<dev>/input` (create, attribute change, delete), or `<dev>`
    /// for its creation while it is missing.
    fn watch_directory(self: &Rc<Self>) -> io::Result<()> {
        let weak = Rc::downgrade(self);
        let registration = if self.input_dir.is_dir() {
            self.event_loop.watch_path(
                &self.input_dir,
                WatchMask::CREATE | WatchMask::ATTRIB | WatchMask::DELETE,
                move |event| {
                    if let Some(shared) = weak.upgrade() {
                        shared.on_input_event(event);
                    }
                },
            )?
        } else {
            self.event_loop
                .watch_path(&self.dev, WatchMask::CREATE, move |event| {
                    if let Some(shared) = weak.upgrade() {
                        shared.on_dev_event(event);
                    }
                })?
        };
        *self.watch.borrow_mut() = Some(registration);
        Ok(())
    }

    /// `<dev>` changed while `input` was missing.
    fn on_dev_event(self: &Rc<Self>, event: &WatchEvent) {
        let is_input = event.name.as_deref().is_some_and(|name| name == "input");
        if is_input && self.input_dir.is_dir() {
            if let Err(error) = self.watch_directory() {
                log::warn!(
                    "gamepads: cannot watch {}: {error}",
                    self.input_dir.display()
                );
                return;
            }
            self.scan();
        }
    }

    /// `<dev>/input` changed.
    fn on_input_event(self: &Rc<Self>, event: &WatchEvent) {
        if event.mask.intersects(WatchMask::IGNORED) {
            // The directory is gone (a test tree, or devtmpfs remounted):
            // everything in it went away; wait for it to come back.
            self.forget_all();
            if let Err(error) = self.watch_directory() {
                log::warn!("gamepads: cannot watch {}: {error}", self.dev.display());
            }
            return;
        }
        let Some(name) = event.name.as_deref().and_then(|name| name.to_str()) else {
            return;
        };
        if !evdev::is_event_node_name(name) {
            return;
        }
        let path = self.input_dir.join(name);
        if event.mask.intersects(WatchMask::DELETE) {
            self.denied_reported.borrow_mut().remove(&path);
            self.failed_reported.borrow_mut().remove(&path);
            self.retries.borrow_mut().remove(&path);
            self.forget(&path, None);
        } else if event.mask.intersects(WatchMask::CREATE) {
            self.probe_with_retries(path, 0);
        } else if event.mask.intersects(WatchMask::ATTRIB) {
            // Permissions changed (udev applied its ACL): try right away.
            if let Probe::Denied = self.probe(&path) {
                self.report_denied(&path);
            }
        }
    }

    /// Opens `path` and registers it when it is a readable gamepad.
    fn probe(self: &Rc<Self>, path: &Path) -> Probe {
        if self.devices.borrow().contains_key(path) {
            return Probe::Skipped;
        }
        match open_gamepad(path) {
            Ok(Some((fd, device))) => match self.register(fd, device) {
                Ok(()) => Probe::Added,
                Err(error) => {
                    log::warn!("gamepads: cannot watch {}: {error}", path.display());
                    Probe::Skipped
                }
            },
            Ok(None) => Probe::Skipped,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Probe::Denied,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Probe::Skipped,
            Err(error) => {
                if self.failed_reported.borrow_mut().insert(path.to_owned()) {
                    log::debug!("gamepads: cannot probe {}: {error}", path.display());
                }
                Probe::Skipped
            }
        }
    }

    fn register(self: &Rc<Self>, fd: OwnedFd, device: Device) -> io::Result<()> {
        let generation = self.next_generation.get();
        self.next_generation.set(generation + 1);
        let info = device.info.clone();
        let path = info.path.clone();
        log::info!("gamepad found: {} ({})", path.display(), info.name);
        self.denied_reported.borrow_mut().remove(&path);
        let open = Rc::new(Open {
            generation,
            fd,
            device: RefCell::new(device),
            registration: RefCell::new(None),
        });
        let weak = Rc::downgrade(self);
        let watched = path.clone();
        let registration =
            self.event_loop
                .add_fd(open.fd.as_fd(), Interest::READABLE, move |_: Readiness| {
                    if let Some(shared) = weak.upgrade() {
                        shared.device_ready(&watched, generation);
                    }
                })?;
        *open.registration.borrow_mut() = Some(registration);
        self.devices.borrow_mut().insert(path, open);
        self.callbacks.emit(&GamepadsChange::Added(info));
        Ok(())
    }

    /// The node has events (or hung up).
    fn device_ready(self: &Rc<Self>, path: &Path, generation: u64) {
        let open = match self.devices.borrow().get(path) {
            Some(open) if open.generation == generation => open.clone(),
            _ => return,
        };
        let drained = {
            let mut device = open.device.borrow_mut();
            evdev::drain(open.fd.as_fd(), &mut device.carry)
        };
        let mut active = false;
        {
            let mut device = open.device.borrow_mut();
            for event in &drained.events {
                active |= device.process(event.kind, event.code, event.value);
            }
        }
        if active {
            let (ready, info) = {
                let mut device = open.device.borrow_mut();
                (
                    device.debounce.ready(self.event_loop.now()),
                    device.info.clone(),
                )
            };
            if ready {
                self.callbacks.emit(&GamepadsChange::Activity(info));
            }
        }
        if let Some(error) = drained.failure {
            let info = open.device.borrow().info.clone();
            if evdev::is_device_gone(&error) {
                log::info!("gamepad removed: {} ({})", info.path.display(), info.name);
            } else {
                log::warn!(
                    "dropping gamepad {} ({}): {error}",
                    info.path.display(),
                    info.name
                );
            }
            self.forget(path, Some(generation));
        }
    }

    /// Forgets the device at `path` (of `generation`, when given: a node that
    /// was opened again is not the one that failed) and tells the
    /// subscribers.
    fn forget(&self, path: &Path, generation: Option<u64>) {
        let removed = {
            let mut devices = self.devices.borrow_mut();
            match devices.get(path) {
                Some(open) if generation.is_none_or(|wanted| open.generation == wanted) => {
                    devices.remove(path)
                }
                _ => None,
            }
        };
        if let Some(open) = removed {
            let info = open.device.borrow().info.clone();
            // Dropping `open` removes the descriptor from the loop.
            drop(open);
            log::info!("gamepad removed: {}", path.display());
            self.callbacks.emit(&GamepadsChange::Removed(info));
        }
    }

    fn forget_all(&self) {
        let paths: Vec<PathBuf> = self.devices.borrow().keys().cloned().collect();
        for path in paths {
            self.forget(&path, None);
        }
        self.retries.borrow_mut().clear();
    }

    /// Reports a node that cannot be read, once. Only nodes that sysfs
    /// identifies as gamepads are worth a report: keyboards and mice are
    /// expected to be denied.
    fn report_denied(&self, path: &Path) {
        if !self.denied_reported.borrow_mut().insert(path.to_owned()) {
            return;
        }
        let node = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        match sysfs_info(&self.sysfs_dir, node) {
            Some((name, true)) => {
                log::warn!(
                    "cannot read {} ({name}): permission denied; gamepad input will not count as activity",
                    path.display()
                );
                self.callbacks
                    .emit(&GamepadsChange::Denied(path.to_owned()));
            }
            Some((_, false)) => {}
            None => log::debug!("cannot read {}: permission denied", path.display()),
        }
    }

    /// Hot-plug: probes `path`, retrying while it is still unreadable.
    fn probe_with_retries(self: &Rc<Self>, path: PathBuf, attempt: usize) {
        match self.probe(&path) {
            Probe::Denied => match RETRY_DELAYS.get(attempt) {
                Some(&delay) => {
                    let weak = Rc::downgrade(self);
                    let again = path.clone();
                    let timer = Timer::new(&self.event_loop, move || {
                        if let Some(shared) = weak.upgrade() {
                            shared.probe_with_retries(again.clone(), attempt + 1);
                        }
                    });
                    match timer {
                        Ok(timer) => {
                            timer.start(delay);
                            // Replacing an entry drops the timer that just ran.
                            self.retries.borrow_mut().insert(path, timer);
                        }
                        Err(error) => log::warn!("gamepads: cannot schedule a retry: {error}"),
                    }
                }
                None => {
                    self.retries.borrow_mut().remove(&path);
                    self.report_denied(&path);
                }
            },
            Probe::Added | Probe::Skipped => {
                self.retries.borrow_mut().remove(&path);
            }
        }
    }

    /// Probes every `eventN` node of the directory.
    fn scan(self: &Rc<Self>) {
        let names = match sysfs::entry_names(&self.input_dir) {
            Ok(names) => names,
            Err(error) => {
                log::warn!(
                    "gamepads: cannot list {}: {error}",
                    self.input_dir.display()
                );
                return;
            }
        };
        for name in names.iter().filter(|name| evdev::is_event_node_name(name)) {
            let path = self.input_dir.join(name);
            if let Probe::Denied = self.probe(&path) {
                self.report_denied(&path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use hypertk_core::testing::ShortTempDir;
    use rustix::pipe::{PipeFlags, pipe_with};

    use super::*;
    use crate::evdev::InputEvent;

    // --- the decisions of mpvbackground's gamepad.rs, with its tests ---

    fn bits_with(set: &[usize], len: usize) -> Vec<u8> {
        let mut bits = vec![0u8; len];
        for &bit in set {
            bits[bit / 8] |= 1 << (bit % 8);
        }
        bits
    }

    #[test]
    fn classification() {
        let ev = |set: &[usize]| bits_with(set, evdev::EV_MAX / 8 + 1);
        let keys = |set: &[usize]| bits_with(set, KEY_MAX / 8 + 1);
        let (key, abs, rel) = (usize::from(EV_KEY), usize::from(EV_ABS), 2);

        // Xbox-style pad: BTN_SOUTH (0x130) + sticks.
        assert!(is_gamepad(&ev(&[key, abs]), &keys(&[0x130, 0x131])));
        // Flight stick: BTN_TRIGGER (0x120).
        assert!(is_gamepad(&ev(&[key, abs]), &keys(&[0x120])));
        // Last button of the range (BTN_THUMBR).
        assert!(is_gamepad(&ev(&[key, abs]), &keys(&[0x13e])));
        // Just outside the range.
        assert!(!is_gamepad(&ev(&[key, abs]), &keys(&[0x11f, 0x13f])));
        // Pad without axes (hypothetical) and axes without buttons.
        assert!(!is_gamepad(&ev(&[key]), &keys(&[0x130])));
        assert!(!is_gamepad(&ev(&[abs]), &keys(&[])));
        // Keyboard and mouse.
        assert!(!is_gamepad(&ev(&[key]), &keys(&[30, 31, 32])));
        assert!(!is_gamepad(&ev(&[key, rel]), &keys(&[0x110, 0x111, 0x112])));
        // Touchpad / tablet: BTN_TOUCH (0x14a) and BTN_TOOL_* with absolute axes.
        assert!(!is_gamepad(&ev(&[key, abs]), &keys(&[0x14a, 0x145])));
    }

    #[test]
    fn axis_thresholds() {
        // 16-bit stick with a small dead zone: 10 % of the range wins.
        assert_eq!(axis_threshold(-32768, 32767, 128), 6553);
        // Large dead zone wins.
        assert_eq!(axis_threshold(0, 255, 40), 40);
        // 8-bit axis without dead zone.
        assert_eq!(axis_threshold(0, 255, 0), 25);
        // D-pad hat: any change counts.
        assert_eq!(axis_threshold(-1, 1, 0), 0);
        // Extreme ranges do not overflow.
        assert_eq!(axis_threshold(i32::MIN, i32::MAX, 0), 429_496_729);
        // Bogus negative flat.
        assert_eq!(axis_threshold(0, 100, -5), 10);
    }

    #[test]
    fn axis_movement() {
        assert!(
            !axis_moved(0, 100, 100),
            "exactly the threshold is not more than it"
        );
        assert!(axis_moved(0, 101, 100));
        assert!(axis_moved(0, -101, 100));
        assert!(!axis_moved(500, 450, 100));
        assert!(axis_moved(i32::MIN, i32::MAX, 10), "no overflow");
        assert!(axis_moved(0, 1, 0));
        assert!(!axis_moved(5, 5, 0));
    }

    #[test]
    fn debounce_allows_one_per_second() {
        let t0 = Instant::now();
        let mut debounce = Debounce::new();
        assert!(debounce.ready(t0));
        assert!(!debounce.ready(t0 + Duration::from_millis(1)));
        assert!(!debounce.ready(t0 + Duration::from_millis(999)));
        assert!(debounce.ready(t0 + Duration::from_millis(1000)));
        assert!(!debounce.ready(t0 + Duration::from_millis(1500)));
        assert!(debounce.ready(t0 + Duration::from_millis(2000)));
    }

    fn test_device(path: &str) -> Device {
        let mut axes = HashMap::new();
        // A stick and a hat.
        axes.insert(
            0,
            Axis {
                threshold: axis_threshold(-32768, 32767, 128),
                baseline: 0,
            },
        );
        axes.insert(
            0x10,
            Axis {
                threshold: 0,
                baseline: 0,
            },
        );
        Device {
            info: GamepadInfo {
                path: PathBuf::from(path),
                name: "Test pad".to_owned(),
            },
            axes,
            debounce: Debounce::new(),
            carry: Vec::new(),
        }
    }

    #[test]
    fn button_press_is_activity_release_and_repeat_are_not() {
        let mut device = test_device("/dev/input/event99");
        assert!(device.process(EV_KEY, 0x130, 1));
        assert!(!device.process(EV_KEY, 0x130, 0));
        assert!(!device.process(EV_KEY, 0x130, 2));
        assert!(!device.process(0, 0, 0), "EV_SYN");
    }

    #[test]
    fn stick_activity_is_measured_from_the_last_report() {
        let mut device = test_device("/dev/input/event99");
        assert!(!device.process(EV_ABS, 0, 3000), "inside the dead zone");
        assert!(!device.process(EV_ABS, 0, -6000), "still inside");
        assert!(device.process(EV_ABS, 0, 20000), "pushed over");
        assert!(
            !device.process(EV_ABS, 0, 21000),
            "small wobble after the report"
        );
        assert!(
            device.process(EV_ABS, 0, 0),
            "back to centre is movement again"
        );
        assert!(!device.process(EV_ABS, 5, 30000), "unknown axis");
    }

    #[test]
    fn hat_switch_counts_on_any_change() {
        let mut device = test_device("/dev/input/event99");
        assert!(device.process(EV_ABS, 0x10, 1));
        assert!(!device.process(EV_ABS, 0x10, 1));
        assert!(device.process(EV_ABS, 0x10, 0));
    }

    #[test]
    fn denied_gamepads_are_classified_through_sysfs() {
        let Ok(dir) = ShortTempDir::new("gpsys") else {
            return;
        };
        let device = dir.path().join("event7/device");
        std::fs::create_dir_all(device.join("capabilities")).unwrap();
        std::fs::write(device.join("name"), "Fancy Pad\n").unwrap();
        std::fs::write(device.join("capabilities/ev"), "b\n").unwrap();
        // Words are listed most significant first. 0x130 = 304 is bit 48 of
        // the fifth 64-bit word (4 * 64 + 48), the eighth from the left of 12.
        let mut words = ["0"; 12];
        words[7] = "1000000000000";
        std::fs::write(device.join("capabilities/key"), words.join(" ")).unwrap();
        let (name, pad) = sysfs_info(dir.path(), "event7").unwrap();
        assert_eq!(name, "Fancy Pad");
        if size_of::<std::ffi::c_ulong>() == 8 {
            assert!(pad);
        }
        assert!(sysfs_info(dir.path(), "event8").is_none());
    }

    // --- the service, with a pipe standing in for an event device ---

    fn pipe() -> (OwnedFd, OwnedFd) {
        pipe_with(PipeFlags::NONBLOCK | PipeFlags::CLOEXEC).unwrap()
    }

    fn send(fd: &OwnedFd, events: &[InputEvent]) {
        let bytes: Vec<u8> = events.iter().flat_map(InputEvent::encode).collect();
        assert_eq!(rustix::io::write(fd, &bytes).unwrap(), bytes.len());
    }

    fn press(code: u16) -> InputEvent {
        InputEvent {
            kind: EV_KEY,
            code,
            value: 1,
        }
    }

    /// Dispatches the loop for `duration`.
    fn run(event_loop: &EventLoop, duration: Duration) {
        let deadline = Instant::now() + duration;
        while Instant::now() < deadline {
            event_loop.dispatch(Some(Duration::from_millis(5))).unwrap();
        }
    }

    #[test]
    fn activity_is_debounced_per_device_and_a_hangup_removes_the_device() {
        let event_loop = EventLoop::new().unwrap();
        let dir = ShortTempDir::new("gpact").unwrap();
        let roots = Roots::new(dir.path(), dir.path());
        let gamepads = Gamepads::new(&roots).unwrap();
        assert!(gamepads.list().is_empty());
        let changes = Rc::new(RefCell::new(Vec::new()));
        let sink = changes.clone();
        let _subscription = gamepads.subscribe(move |change: &GamepadsChange| {
            sink.borrow_mut().push(change.clone());
        });

        let (read_a, write_a) = pipe();
        let (read_b, write_b) = pipe();
        let first = test_device("/dev/input/event90");
        let second = test_device("/dev/input/event91");
        let (info_a, info_b) = (first.info.clone(), second.info.clone());
        gamepads.inner.register(read_a, first).unwrap();
        gamepads.inner.register(read_b, second).unwrap();
        assert_eq!(gamepads.list(), vec![info_a.clone(), info_b.clone()]);

        // Two presses on one device within the debounce interval: one report;
        // the other device has its own interval.
        send(&write_a, &[press(0x130)]);
        run(&event_loop, Duration::from_millis(40));
        send(&write_a, &[press(0x131)]);
        send(&write_b, &[press(0x130)]);
        run(&event_loop, Duration::from_millis(40));
        // A release and a sync are no activity.
        send(
            &write_b,
            &[
                InputEvent {
                    kind: EV_KEY,
                    code: 0x130,
                    value: 0,
                },
                InputEvent {
                    kind: 0,
                    code: 0,
                    value: 0,
                },
            ],
        );
        run(&event_loop, Duration::from_millis(40));
        {
            let changes = changes.borrow();
            let activity: Vec<_> = changes
                .iter()
                .filter(|change| matches!(change, GamepadsChange::Activity(_)))
                .collect();
            assert_eq!(
                activity,
                vec![
                    &GamepadsChange::Activity(info_a.clone()),
                    &GamepadsChange::Activity(info_b.clone()),
                ]
            );
        }

        // The writer closing is a device that cannot be read any more.
        drop(write_a);
        run(&event_loop, Duration::from_millis(40));
        assert_eq!(gamepads.list(), vec![info_b.clone()]);
        assert_eq!(
            changes.borrow().last(),
            Some(&GamepadsChange::Removed(info_a))
        );
        drop(write_b);
        run(&event_loop, Duration::from_millis(40));
        assert!(gamepads.list().is_empty());
    }
}
