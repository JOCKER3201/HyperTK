//! HyperTK, no upstream counterpart: UPower over D-Bus, written from its
//! interface documentation (`org.freedesktop.UPower.xml`,
//! `org.freedesktop.UPower.Device.xml`; the enum values are theirs).
//! Owner: svc-system-power.
//!
//! - The daemon (`org.freedesktop.UPower` at `/org/freedesktop/UPower`):
//!   `OnBattery` from a property cache; `EnumerateDevices` and the
//!   `DeviceAdded(o)`/`DeviceRemoved(o)` signals (rules first) keep the
//!   device list; `GetDisplayDevice` (normally
//!   `/org/freedesktop/UPower/devices/DisplayDevice`) gives the composite
//!   device the panel shows (QML's `UPower.displayDevice`).
//! - Each [`PowerDevice`] is a property cache of
//!   `org.freedesktop.UPower.Device` (UPower emits `PropertiesChanged`).
//! - UPower absent: [`UPower::is_available`] false, no devices; when it
//!   appears everything loads ([`UPowerChange::Available`]).
//! - **Events.** The first load (and every load after the daemon came back)
//!   is announced by `Available(true)` alone, once the daemon's properties
//!   and those of every device (display device included) are loaded; the
//!   devices are then in [`UPower::devices`]. When the daemon goes away each
//!   device is reported by `DeviceRemoved`, then `Available(false)` follows
//!   and the list is empty (the display device's handle is kept and is the
//!   same one when the daemon returns). `DeviceAdded` comes when a new device's
//!   properties are loaded. `DeviceChanged` (and the device's own
//!   subscribers) report property changes, not the first load, and only
//!   while the daemon is available. A `DeviceAdded` or `DeviceRemoved` signal
//!   older than the last `EnumerateDevices` answer is skipped; one that
//!   arrives during a load makes the load enumerate again.
//!
//! Quickshell's `UPowerDevice` gives `percentage` as a fraction and
//! `isLaptopBattery` (a battery that powers the system); here
//! [`PowerDevice::percentage`] keeps UPower's 0–100 and
//! [`PowerDevice::fraction`] and [`PowerDevice::is_laptop_battery`] give
//! the others.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::rc::{Rc, Weak};
use std::time::Duration;

use hypertk_core::{Subscription, Task, spawn_local};
use hypertk_dbus::zvariant::OwnedObjectPath;
use hypertk_dbus::{
    Bus, Error, NameWatch, PropertiesChange, PropertyCache, SignalWatch, signal_rule,
};

use crate::logind::shared::{Callbacks, wait_loaded};

const DAEMON_INTERFACE: &str = "org.freedesktop.UPower";
const DEVICE_INTERFACE: &str = "org.freedesktop.UPower.Device";
/// How long a device's properties may take to load.
const LOAD_LIMIT: Duration = Duration::from_secs(5);

/// The bus name.
pub const UPOWER_NAME: &str = "org.freedesktop.UPower";
/// The daemon's object path.
pub const UPOWER_PATH: &str = "/org/freedesktop/UPower";

/// `Type` of a device (UPower's values 0 to 28).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum DeviceKind {
    /// 0.
    #[default]
    Unknown,
    /// 1.
    LinePower,
    /// 2.
    Battery,
    /// 3.
    Ups,
    /// 4.
    Monitor,
    /// 5.
    Mouse,
    /// 6.
    Keyboard,
    /// 7.
    Pda,
    /// 8.
    Phone,
    /// 9.
    MediaPlayer,
    /// 10.
    Tablet,
    /// 11.
    Computer,
    /// 12.
    GamingInput,
    /// 13.
    Pen,
    /// 14.
    Touchpad,
    /// 15.
    Modem,
    /// 16.
    Network,
    /// 17.
    Headset,
    /// 18.
    Speakers,
    /// 19.
    Headphones,
    /// 20.
    Video,
    /// 21.
    OtherAudio,
    /// 22.
    RemoteControl,
    /// 23.
    Printer,
    /// 24.
    Scanner,
    /// 25.
    Camera,
    /// 26.
    Wearable,
    /// 27.
    Toy,
    /// 28.
    BluetoothGeneric,
}

impl DeviceKind {
    /// From UPower's value (unknown values: `Unknown`).
    pub fn from_raw(value: u32) -> DeviceKind {
        const KINDS: [DeviceKind; 29] = [
            DeviceKind::Unknown,
            DeviceKind::LinePower,
            DeviceKind::Battery,
            DeviceKind::Ups,
            DeviceKind::Monitor,
            DeviceKind::Mouse,
            DeviceKind::Keyboard,
            DeviceKind::Pda,
            DeviceKind::Phone,
            DeviceKind::MediaPlayer,
            DeviceKind::Tablet,
            DeviceKind::Computer,
            DeviceKind::GamingInput,
            DeviceKind::Pen,
            DeviceKind::Touchpad,
            DeviceKind::Modem,
            DeviceKind::Network,
            DeviceKind::Headset,
            DeviceKind::Speakers,
            DeviceKind::Headphones,
            DeviceKind::Video,
            DeviceKind::OtherAudio,
            DeviceKind::RemoteControl,
            DeviceKind::Printer,
            DeviceKind::Scanner,
            DeviceKind::Camera,
            DeviceKind::Wearable,
            DeviceKind::Toy,
            DeviceKind::BluetoothGeneric,
        ];
        KINDS.get(value as usize).copied().unwrap_or_default()
    }
}

/// `State` of a device (UPower's values 0 to 6).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum DeviceState {
    /// 0.
    #[default]
    Unknown,
    /// 1.
    Charging,
    /// 2.
    Discharging,
    /// 3.
    Empty,
    /// 4.
    FullyCharged,
    /// 5.
    PendingCharge,
    /// 6.
    PendingDischarge,
}

impl DeviceState {
    /// From UPower's value (unknown values: `Unknown`).
    pub fn from_raw(value: u32) -> DeviceState {
        match value {
            1 => DeviceState::Charging,
            2 => DeviceState::Discharging,
            3 => DeviceState::Empty,
            4 => DeviceState::FullyCharged,
            5 => DeviceState::PendingCharge,
            6 => DeviceState::PendingDischarge,
            _ => DeviceState::Unknown,
        }
    }
}

/// `WarningLevel` of a device (UPower's values 0 to 5).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum WarningLevel {
    /// 0.
    #[default]
    Unknown,
    /// 1.
    None,
    /// 2 (UPSes only).
    Discharging,
    /// 3.
    Low,
    /// 4.
    Critical,
    /// 5.
    Action,
}

impl WarningLevel {
    /// From UPower's value.
    pub fn from_raw(value: u32) -> WarningLevel {
        match value {
            1 => WarningLevel::None,
            2 => WarningLevel::Discharging,
            3 => WarningLevel::Low,
            4 => WarningLevel::Critical,
            5 => WarningLevel::Action,
            _ => WarningLevel::Unknown,
        }
    }
}

/// One UPower device, kept current. A handle: clones are the same device.
/// `!Send`.
#[derive(Clone)]
pub struct PowerDevice {
    inner: Rc<DeviceInner>,
}

struct DeviceInner {
    path: String,
    cache: PropertyCache,
    callbacks: Rc<Callbacks<[String]>>,
}

impl PartialEq for PowerDevice {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }
}

impl fmt::Debug for PowerDevice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PowerDevice")
            .field("path", &self.inner.path)
            .field("loaded", &self.inner.cache.is_loaded())
            .finish_non_exhaustive()
    }
}

impl PowerDevice {
    fn new(bus: &Bus, path: &str) -> Result<PowerDevice, Error> {
        let cache = PropertyCache::new(bus, UPOWER_NAME, path, DEVICE_INTERFACE)?;
        Ok(PowerDevice {
            inner: Rc::new(DeviceInner {
                path: path.to_owned(),
                cache,
                callbacks: Callbacks::new(),
            }),
        })
    }

    fn string(&self, name: &str) -> String {
        self.inner.cache.get_as::<String>(name).unwrap_or_default()
    }

    fn boolean(&self, name: &str) -> bool {
        self.inner.cache.get_as::<bool>(name).unwrap_or(false)
    }

    fn number(&self, name: &str) -> f64 {
        self.inner.cache.get_as::<f64>(name).unwrap_or(0.0)
    }

    fn seconds(&self, name: &str) -> Duration {
        let seconds = self.inner.cache.get_as::<i64>(name).unwrap_or(0);
        Duration::from_secs(u64::try_from(seconds).unwrap_or(0))
    }

    fn raw(&self, name: &str) -> u32 {
        self.inner.cache.get_as::<u32>(name).unwrap_or(0)
    }

    /// The object path.
    pub fn path(&self) -> String {
        self.inner.path.clone()
    }

    /// Whether its properties are loaded.
    pub fn is_loaded(&self) -> bool {
        self.inner.cache.is_loaded()
    }

    /// `NativePath`.
    pub fn native_path(&self) -> String {
        self.string("NativePath")
    }

    /// `Type`.
    pub fn kind(&self) -> DeviceKind {
        DeviceKind::from_raw(self.raw("Type"))
    }

    /// `State`.
    pub fn state(&self) -> DeviceState {
        DeviceState::from_raw(self.raw("State"))
    }

    /// `Percentage`, 0 to 100.
    pub fn percentage(&self) -> f64 {
        self.number("Percentage")
    }

    /// `Percentage` ÷ 100 (Quickshell's `percentage`).
    pub fn fraction(&self) -> f64 {
        self.percentage() / 100.0
    }

    /// `TimeToEmpty` (zero: unknown).
    pub fn time_to_empty(&self) -> Duration {
        self.seconds("TimeToEmpty")
    }

    /// `TimeToFull` (zero: unknown).
    pub fn time_to_full(&self) -> Duration {
        self.seconds("TimeToFull")
    }

    /// `IconName`.
    pub fn icon_name(&self) -> String {
        self.string("IconName")
    }

    /// `IsPresent`.
    pub fn is_present(&self) -> bool {
        self.boolean("IsPresent")
    }

    /// `IsRechargeable`.
    pub fn is_rechargeable(&self) -> bool {
        self.boolean("IsRechargeable")
    }

    /// `PowerSupply`: it powers the system.
    pub fn power_supply(&self) -> bool {
        self.boolean("PowerSupply")
    }

    /// A battery that powers the system (`Type` Battery and `PowerSupply`;
    /// Quickshell's `isLaptopBattery`).
    pub fn is_laptop_battery(&self) -> bool {
        self.kind() == DeviceKind::Battery && self.power_supply()
    }

    /// `Energy`, `EnergyFull`, `EnergyRate` in Wh and W.
    pub fn energy(&self) -> (f64, f64, f64) {
        (
            self.number("Energy"),
            self.number("EnergyFull"),
            self.number("EnergyRate"),
        )
    }

    /// `WarningLevel`.
    pub fn warning_level(&self) -> WarningLevel {
        WarningLevel::from_raw(self.raw("WarningLevel"))
    }

    /// `Vendor` and `Model`.
    pub fn vendor_model(&self) -> (String, String) {
        (self.string("Vendor"), self.string("Model"))
    }

    /// Calls `callback` with the names of the properties that changed.
    pub fn subscribe(&self, callback: impl FnMut(&[String]) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }
}

/// What changed in [`UPower`].
#[derive(Clone, Debug, PartialEq)]
pub enum UPowerChange {
    /// The daemon appeared (true, after the first load) or went away.
    Available(bool),
    /// `OnBattery` changed.
    OnBattery(bool),
    /// A device was added.
    DeviceAdded(PowerDevice),
    /// A device was removed.
    DeviceRemoved(PowerDevice),
    /// Properties of a device changed (also the display device's).
    DeviceChanged(PowerDevice),
}

/// UPower. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct UPower {
    inner: Rc<UPowerInner>,
}

struct UPowerInner {
    bus: Bus,
    daemon: PropertyCache,
    available: Cell<bool>,
    /// The devices of `EnumerateDevices` and the ones added since, in order.
    devices: RefCell<Vec<PowerDevice>>,
    display: RefCell<Option<PowerDevice>>,
    /// Every device handle alive here, by path, with its forwarding of
    /// property changes.
    registry: RefCell<HashMap<String, Tracked>>,
    /// Devices added by a signal that are still loading.
    pending: RefCell<HashSet<String>>,
    /// Loads running (`load` calls); signals that arrive meanwhile set `dirty`.
    loading: Cell<u32>,
    dirty: Cell<bool>,
    /// Bumped by every load and every loss of the daemon; older work stops.
    generation: Cell<u64>,
    /// Receive position of the newest `EnumerateDevices` reply: older
    /// `DeviceAdded` and `DeviceRemoved` signals are already part of it.
    guard: Cell<zbus::message::Sequence>,
    callbacks: Rc<Callbacks<UPowerChange>>,
    tasks: RefCell<Vec<Task<()>>>,
    keep: RefCell<Keep>,
}

struct Tracked {
    device: PowerDevice,
    _forward: Subscription,
}

#[derive(Default)]
struct Keep {
    signals: Vec<SignalWatch>,
    owner: Option<(NameWatch, Subscription)>,
    daemon: Option<Subscription>,
}

impl fmt::Debug for UPower {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UPower")
            .field("available", &self.inner.available.get())
            .field("devices", &self.inner.devices.borrow().len())
            .finish_non_exhaustive()
    }
}

impl UPower {
    /// Follows UPower on `system` (loads on the loop's executor).
    pub fn new(system: &Bus) -> Result<UPower, Error> {
        let daemon = PropertyCache::new(system, UPOWER_NAME, UPOWER_PATH, DAEMON_INTERFACE)?;
        let inner = Rc::new(UPowerInner {
            bus: system.clone(),
            daemon,
            available: Cell::new(false),
            devices: RefCell::new(Vec::new()),
            display: RefCell::new(None),
            registry: RefCell::new(HashMap::new()),
            pending: RefCell::new(HashSet::new()),
            loading: Cell::new(0),
            dirty: Cell::new(false),
            generation: Cell::new(0),
            guard: Cell::new(zbus::message::Sequence::default()),
            callbacks: Callbacks::new(),
            tasks: RefCell::new(Vec::new()),
            keep: RefCell::new(Keep::default()),
        });
        let weak = Rc::downgrade(&inner);
        let subscription = inner.daemon.subscribe({
            let weak = weak.clone();
            move |change: &PropertiesChange| {
                let Some(inner) = weak.upgrade() else { return };
                if !change.reset
                    && inner.available.get()
                    && change.changed.iter().any(|name| name == "OnBattery")
                {
                    let callbacks = inner.callbacks.clone();
                    let on_battery = inner.daemon.get_as::<bool>("OnBattery").unwrap_or(false);
                    drop(inner);
                    callbacks.emit(&UPowerChange::OnBattery(on_battery));
                }
            }
        });
        inner.keep.borrow_mut().daemon = Some(subscription);
        let task = spawn_local(UPowerInner::start(weak));
        inner.tasks.borrow_mut().push(task);
        Ok(UPower { inner })
    }

    /// Whether the daemon is there and loaded.
    pub fn is_available(&self) -> bool {
        self.inner.available.get()
    }

    /// `OnBattery`.
    pub fn on_battery(&self) -> bool {
        self.inner
            .daemon
            .get_as::<bool>("OnBattery")
            .unwrap_or(false)
    }

    /// The display device (QML's `UPower.displayDevice`).
    pub fn display_device(&self) -> Option<PowerDevice> {
        self.inner.display.borrow().clone()
    }

    /// The devices of `EnumerateDevices`, in its order (added ones last).
    pub fn devices(&self) -> Vec<PowerDevice> {
        self.inner.devices.borrow().clone()
    }

    /// Calls `callback` for each change.
    pub fn subscribe(&self, callback: impl FnMut(&UPowerChange) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }
}

impl UPowerInner {
    /// Adds the signal rules first, then follows the daemon's name: its
    /// first answer loads.
    async fn start(weak: Weak<UPowerInner>) {
        let Some(bus) = weak.upgrade().map(|inner| inner.bus.clone()) else {
            return;
        };
        let mut signals = Vec::new();
        for member in ["DeviceAdded", "DeviceRemoved"] {
            let rule = match signal_rule(
                Some(UPOWER_NAME),
                Some(UPOWER_PATH),
                DAEMON_INTERFACE,
                Some(member),
            ) {
                Ok(rule) => rule,
                Err(error) => {
                    log::warn!("UPower signal rule failed: {error}");
                    return;
                }
            };
            let added = member == "DeviceAdded";
            let weak = weak.clone();
            let watch = SignalWatch::new(&bus, rule, move |message| {
                let Some(inner) = weak.upgrade() else { return };
                UPowerInner::on_device_signal(&inner, added, message);
            })
            .await;
            match watch {
                Ok(watch) => signals.push(watch),
                Err(error) => {
                    log::warn!("watching UPower's signals failed: {error}");
                    return;
                }
            }
        }
        let name_watch = match NameWatch::new(&bus, UPOWER_NAME) {
            Ok(watch) => watch,
            Err(error) => {
                log::warn!("watching UPower's name failed: {error}");
                return;
            }
        };
        let subscription = name_watch.subscribe({
            let weak = weak.clone();
            move |change| {
                let Some(inner) = weak.upgrade() else { return };
                if change.new_owner.is_some() {
                    UPowerInner::spawn_load(&inner);
                } else {
                    UPowerInner::lost(&inner);
                }
            }
        });
        let Some(inner) = weak.upgrade() else { return };
        let mut keep = inner.keep.borrow_mut();
        keep.signals = signals;
        keep.owner = Some((name_watch, subscription));
    }

    fn spawn(inner: &Rc<UPowerInner>, future: impl Future<Output = ()> + 'static) {
        let task = spawn_local(future);
        let mut tasks = inner.tasks.borrow_mut();
        tasks.retain(|task| !task.is_finished());
        tasks.push(task);
    }

    fn spawn_load(inner: &Rc<UPowerInner>) {
        let weak = Rc::downgrade(inner);
        UPowerInner::spawn(inner, async move {
            if let Err(error) = UPowerInner::load(&weak).await {
                log::debug!("loading UPower failed: {error}");
            }
        });
    }

    /// The device for `path`, created when it is new.
    fn device_for(inner: &Rc<UPowerInner>, path: &str) -> Result<(PowerDevice, bool), Error> {
        if let Some(tracked) = inner.registry.borrow().get(path) {
            return Ok((tracked.device.clone(), false));
        }
        let device = PowerDevice::new(&inner.bus, path)?;
        Ok((device, true))
    }

    /// Starts forwarding the device's property changes (after it loaded).
    fn track(inner: &Rc<UPowerInner>, device: &PowerDevice) {
        if inner.registry.borrow().contains_key(&device.inner.path) {
            return;
        }
        let weak_inner = Rc::downgrade(inner);
        let weak_device = Rc::downgrade(&device.inner);
        let forward = device
            .inner
            .cache
            .subscribe(move |change: &PropertiesChange| {
                let Some(device) = weak_device.upgrade().map(|inner| PowerDevice { inner }) else {
                    return;
                };
                device.inner.callbacks.emit(&change.changed);
                let Some(inner) = weak_inner.upgrade() else {
                    return;
                };
                if inner.available.get() {
                    let callbacks = inner.callbacks.clone();
                    drop(inner);
                    callbacks.emit(&UPowerChange::DeviceChanged(device));
                }
            });
        inner.registry.borrow_mut().insert(
            device.inner.path.clone(),
            Tracked {
                device: device.clone(),
                _forward: forward,
            },
        );
    }

    async fn call_paths(
        bus: &Bus,
        method: &str,
    ) -> Result<(Vec<String>, zbus::message::Sequence), Error> {
        let reply = bus
            .call(UPOWER_NAME, UPOWER_PATH, DAEMON_INTERFACE, method, &())
            .await?;
        let position = reply.recv_position();
        let paths: Vec<OwnedObjectPath> = reply.body().deserialize()?;
        Ok((
            paths.iter().map(|path| path.to_string()).collect(),
            position,
        ))
    }

    /// The daemon appeared (or came back, or answered the first time).
    async fn load(weak: &Weak<UPowerInner>) -> Result<(), Error> {
        let Some(inner) = weak.upgrade() else {
            return Ok(());
        };
        let generation = inner.generation.get() + 1;
        inner.generation.set(generation);
        inner.loading.set(inner.loading.get() + 1);
        let result = UPowerInner::load_inner(&inner, generation).await;
        inner.loading.set(inner.loading.get().saturating_sub(1));
        result
    }

    async fn load_inner(inner: &Rc<UPowerInner>, generation: u64) -> Result<(), Error> {
        let bus = inner.bus.clone();
        loop {
            inner.dirty.set(false);
            inner.daemon.refresh().await?;
            wait_loaded(&inner.daemon, LOAD_LIMIT).await;
            let (paths, position) = UPowerInner::call_paths(&bus, "EnumerateDevices").await?;
            inner.guard.set(position);
            // Without a display device (a daemon that lacks it) the list
            // stands alone.
            let display = {
                let reply = bus
                    .call(
                        UPOWER_NAME,
                        UPOWER_PATH,
                        DAEMON_INTERFACE,
                        "GetDisplayDevice",
                        &(),
                    )
                    .await;
                match reply {
                    Ok(reply) => reply
                        .body()
                        .deserialize::<OwnedObjectPath>()
                        .ok()
                        .map(|path| path.to_string()),
                    Err(error) => {
                        log::debug!("GetDisplayDevice failed: {error}");
                        None
                    }
                }
            };
            if inner.generation.get() != generation {
                return Ok(());
            }
            let mut devices = Vec::new();
            for path in &paths {
                let (device, _) = UPowerInner::device_for(inner, path)?;
                devices.push(device);
            }
            let display = match display {
                Some(path) => Some(UPowerInner::device_for(inner, &path)?.0),
                None => None,
            };
            for device in devices.iter().chain(display.iter()) {
                if !wait_loaded(&device.inner.cache, LOAD_LIMIT).await {
                    log::debug!("UPower device {} did not load", device.inner.path);
                }
                if inner.generation.get() != generation {
                    return Ok(());
                }
            }
            if inner.dirty.replace(false) {
                // A device came or went since the enumeration: ask again.
                continue;
            }
            for device in devices.iter().chain(display.iter()) {
                UPowerInner::track(inner, device);
            }
            let was_available = inner.available.replace(true);
            let old: Vec<PowerDevice> =
                std::mem::replace(&mut *inner.devices.borrow_mut(), devices.clone());
            *inner.display.borrow_mut() = display;
            // Devices that are gone from the registry (not the display one).
            let keep: HashSet<String> = devices
                .iter()
                .map(|device| device.inner.path.clone())
                .chain(
                    inner
                        .display
                        .borrow()
                        .iter()
                        .map(|device| device.inner.path.clone()),
                )
                .collect();
            inner
                .registry
                .borrow_mut()
                .retain(|path, _| keep.contains(path));
            let callbacks = inner.callbacks.clone();
            if !was_available {
                callbacks.emit(&UPowerChange::Available(true));
            } else {
                for device in old.iter().filter(|device| !devices.contains(device)) {
                    callbacks.emit(&UPowerChange::DeviceRemoved(device.clone()));
                }
                for device in devices.iter().filter(|device| !old.contains(device)) {
                    callbacks.emit(&UPowerChange::DeviceAdded(device.clone()));
                }
            }
            return Ok(());
        }
    }

    /// The daemon's name lost its owner.
    fn lost(inner: &Rc<UPowerInner>) {
        inner.generation.set(inner.generation.get() + 1);
        inner.pending.borrow_mut().clear();
        if !inner.available.replace(false) {
            return;
        }
        let devices = std::mem::take(&mut *inner.devices.borrow_mut());
        let display = inner
            .display
            .borrow()
            .as_ref()
            .map(|device| device.inner.path.clone());
        inner
            .registry
            .borrow_mut()
            .retain(|path, _| display.as_deref() == Some(path.as_str()));
        let callbacks = inner.callbacks.clone();
        for device in devices {
            callbacks.emit(&UPowerChange::DeviceRemoved(device));
        }
        callbacks.emit(&UPowerChange::Available(false));
    }

    /// `DeviceAdded(o)` or `DeviceRemoved(o)`.
    fn on_device_signal(inner: &Rc<UPowerInner>, added: bool, message: &zbus::Message) {
        if message.recv_position() <= inner.guard.get() {
            // Part of the enumeration already.
            return;
        }
        let Ok((path,)) = message.body().deserialize::<(OwnedObjectPath,)>() else {
            return;
        };
        let path = path.to_string();
        if inner.loading.get() > 0 {
            inner.dirty.set(true);
            return;
        }
        if !inner.available.get() {
            return;
        }
        if added {
            UPowerInner::add_device(inner, path);
        } else {
            UPowerInner::remove_device(inner, &path);
        }
    }

    fn add_device(inner: &Rc<UPowerInner>, path: String) {
        if inner
            .devices
            .borrow()
            .iter()
            .any(|device| device.inner.path == path)
            || !inner.pending.borrow_mut().insert(path.clone())
        {
            return;
        }
        let weak = Rc::downgrade(inner);
        let generation = inner.generation.get();
        UPowerInner::spawn(inner, async move {
            let Some(strong) = weak.upgrade() else { return };
            let device = UPowerInner::device_for(&strong, &path);
            drop(strong);
            let device = match device {
                Ok((device, _)) => device,
                Err(error) => {
                    log::debug!("UPower device {path} is not usable: {error}");
                    if let Some(inner) = weak.upgrade() {
                        inner.pending.borrow_mut().remove(&path);
                    }
                    return;
                }
            };
            let loaded = wait_loaded(&device.inner.cache, LOAD_LIMIT).await;
            let Some(inner) = weak.upgrade() else { return };
            // Removed meanwhile, or the daemon went away and came back.
            if !inner.pending.borrow_mut().remove(&path) || inner.generation.get() != generation {
                return;
            }
            if !loaded {
                log::debug!("UPower device {path} did not load");
            }
            UPowerInner::track(&inner, &device);
            inner.devices.borrow_mut().push(device.clone());
            let callbacks = inner.callbacks.clone();
            drop(inner);
            callbacks.emit(&UPowerChange::DeviceAdded(device));
        });
    }

    fn remove_device(inner: &Rc<UPowerInner>, path: &str) {
        inner.pending.borrow_mut().remove(path);
        let removed = {
            let mut devices = inner.devices.borrow_mut();
            devices
                .iter()
                .position(|device| device.inner.path == path)
                .map(|index| devices.remove(index))
        };
        let Some(device) = removed else { return };
        let is_display = inner
            .display
            .borrow()
            .as_ref()
            .is_some_and(|display| display == &device);
        if !is_display {
            inner.registry.borrow_mut().remove(path);
        }
        let callbacks = inner.callbacks.clone();
        callbacks.emit(&UPowerChange::DeviceRemoved(device));
    }
}
