//! HyperTK, no upstream counterpart: BlueZ adapters and devices
//! (`org.bluez` on the system bus), written from BlueZ 5.88's
//! `doc/org.bluez.Adapter.rst`, `Device.rst` and `Battery.rst`.
//!
//! **Loading.** [`hypertk_dbus::ObjectManager`] on `org.bluez` at `/`:
//! objects with `org.bluez.Adapter1` are adapters, objects with
//! `org.bluez.Device1` devices (`Adapter` property: their adapter), and
//! `org.bluez.Battery1` on a device object gives its battery. bluetoothd
//! leaving the bus empties both lists (`Available(false)`), coming back
//! loads again. Properties follow `PropertiesChanged` through the manager.
//!
//! **What the QML shell reads** (Quickshell's `Bluetooth`,
//! `BluetoothAdapter`, `BluetoothDevice`; `BluetoothTile.qml`,
//! `QuickSettingsModel.qml`, `TileDetails.qml`): `defaultAdapter`,
//! `enabled` (= `Powered`), `discovering`, `devices`; a device's `name`
//! (= `Alias`), `connected`, `paired`, `bonded`, `pairing`, `state`
//! (`Connecting` while a connect is pending), `batteryAvailable`,
//! `battery` (0 to 1), `icon`; `connect()`, `disconnect()`, `pair()`.
//!
//! **Local states.** BlueZ has no "connecting" property: a device's
//! [`DeviceState`] is `Connecting` from a [`Bluetooth::connect`] call until
//! its reply, `Disconnecting` likewise for [`Bluetooth::disconnect`], else
//! `Connected` or `Disconnected` from `Connected`; `pairing` is true from
//! [`Bluetooth::pair`] until its reply (Quickshell does the same). Each
//! local change is a [`BluetoothChange::Device`].
//!
//! **Discovery** is a session of the calling connection in BlueZ
//! (`StartDiscovery` until `StopDiscovery` or until the connection closes);
//! several clients may discover at once and `Discovering` stays true while
//! any does.
//!
//! **Pairing** asks the agent of the calling connection, else the default
//! agent: create [`PairingAgent`](crate::PairingAgent) on the same `Bus`
//! (the shell's shared system bus) so that the shell's own `pair` calls
//! reach its prompt.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use hypertk_core::{Subscription, sleep};
use hypertk_dbus::zvariant::{OwnedObjectPath, Value};
use hypertk_dbus::{Bus, InterfaceProperties, ObjectManager, ObjectManagerChange};

use crate::error::Error;

pub(crate) mod shared;

use self::shared::Callbacks;

/// BlueZ's bus name.
pub const BLUEZ_BUS_NAME: &str = "org.bluez";

/// `Adapter1.PowerState` (experimental in BlueZ; derived from `Powered`
/// when absent: `On` or `Off`). Quickshell's `BluetoothAdapterState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum AdapterPowerState {
    /// `"on"`
    On,
    /// `"off"`
    #[default]
    Off,
    /// `"off-enabling"`: turning on.
    TurningOn,
    /// `"on-disabling"`: turning off.
    TurningOff,
    /// `"off-blocked"`: blocked by rfkill.
    Blocked,
}

impl AdapterPowerState {
    /// From the property's string (unknown strings: from `powered`).
    pub fn parse(text: &str, powered: bool) -> AdapterPowerState {
        match text {
            "on" => AdapterPowerState::On,
            "off" => AdapterPowerState::Off,
            "off-enabling" => AdapterPowerState::TurningOn,
            "on-disabling" => AdapterPowerState::TurningOff,
            "off-blocked" => AdapterPowerState::Blocked,
            _ if powered => AdapterPowerState::On,
            _ => AdapterPowerState::Off,
        }
    }
}

/// An adapter (`org.bluez.Adapter1`), a snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adapter {
    /// The object path (`/org/bluez/hci0`).
    pub path: String,
    /// The last path element (`hci0`; Quickshell's `adapterId`).
    pub id: String,
    /// `Address`.
    pub address: String,
    /// `AddressType` (`public`, `random`).
    pub address_type: String,
    /// `Name` (the system name).
    pub name: String,
    /// `Alias` (Quickshell's `name`).
    pub alias: String,
    /// `Class`.
    pub class: u32,
    /// `Powered` (Quickshell's `enabled`).
    pub powered: bool,
    /// `PowerState`.
    pub power_state: AdapterPowerState,
    /// `Discoverable`.
    pub discoverable: bool,
    /// `DiscoverableTimeout` in seconds (0: forever).
    pub discoverable_timeout: u32,
    /// `Pairable`.
    pub pairable: bool,
    /// `PairableTimeout` in seconds (0: forever).
    pub pairable_timeout: u32,
    /// `Discovering`.
    pub discovering: bool,
}

/// A device's connection state (Quickshell's `BluetoothDeviceState`; the
/// transitions are local, see the module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum DeviceState {
    /// Not connected.
    #[default]
    Disconnected,
    /// A connection is being made.
    Connecting,
    /// Connected.
    Connected,
    /// The connection is being closed.
    Disconnecting,
}

/// A device (`org.bluez.Device1`, with `org.bluez.Battery1`), a snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BluetoothDevice {
    /// The object path (`/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF`).
    pub path: String,
    /// `Adapter`: its adapter's path.
    pub adapter: String,
    /// `Address`.
    pub address: String,
    /// `AddressType`.
    pub address_type: String,
    /// `Name` (optional in BlueZ; Quickshell's `deviceName`).
    pub name: Option<String>,
    /// `Alias` (the name to show; BlueZ falls back to the address).
    pub alias: String,
    /// `Icon` (a freedesktop icon name: `audio-headset`, `input-keyboard`,
    /// `phone`, ...).
    pub icon: Option<String>,
    /// `Class`.
    pub class: Option<u32>,
    /// `Appearance`.
    pub appearance: Option<u16>,
    /// `UUIDs`.
    pub uuids: Vec<String>,
    /// `Paired`.
    pub paired: bool,
    /// `Bonded`.
    pub bonded: bool,
    /// `Trusted`.
    pub trusted: bool,
    /// `Blocked`.
    pub blocked: bool,
    /// `Connected`.
    pub connected: bool,
    /// `LegacyPairing`.
    pub legacy_pairing: bool,
    /// `RSSI` (only while discovered).
    pub rssi: Option<i16>,
    /// `Battery1.Percentage` (0 to 100), when the device reports one.
    pub battery_percentage: Option<u8>,
    /// The local connection state.
    pub state: DeviceState,
    /// A `pair` call is pending.
    pub pairing: bool,
}

impl BluetoothDevice {
    /// The battery as 0 to 1 (Quickshell's `battery`; `None`:
    /// `batteryAvailable` false).
    pub fn battery(&self) -> Option<f64> {
        self.battery_percentage.map(|p| f64::from(p) / 100.0)
    }
}

/// What changed; read the new values with the getters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BluetoothChange {
    /// bluetoothd loaded (true) or gone (false).
    Available(bool),
    /// An adapter appeared (its object path).
    AdapterAdded(String),
    /// An adapter vanished (its object path).
    AdapterRemoved(String),
    /// A property of the adapter.
    Adapter(String),
    /// The default adapter changed (to the path, or none).
    DefaultAdapter(Option<String>),
    /// A device appeared (its object path).
    DeviceAdded(String),
    /// A device vanished (its object path).
    DeviceRemoved(String),
    /// A property of the device, its battery, or its local state.
    Device(String),
}

const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const BATTERY: &str = "org.bluez.Battery1";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// How long a successful `Connect`, `Disconnect` or `Pair` waits for the
/// property that proves it (BlueZ sends `PropertiesChanged` before the
/// reply, but the two reach this code through different tasks).
const SETTLE_LIMIT: Duration = Duration::from_millis(250);

/// BlueZ. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct Bluetooth {
    inner: Rc<Inner>,
}

struct Inner {
    bus: Bus,
    manager: ObjectManager,
    callbacks: Rc<Callbacks<BluetoothChange>>,
    known: RefCell<Known>,
    local: RefCell<HashMap<String, Local>>,
    generation: Cell<u64>,
    subscription: RefCell<Option<Subscription>>,
}

/// What the last announced state looked like (the diff base of every
/// change).
#[derive(Default)]
struct Known {
    available: bool,
    adapters: BTreeSet<String>,
    devices: BTreeSet<String>,
    default: Option<String>,
}

impl Known {
    fn sorted_adapters(&self) -> Vec<String> {
        sorted(self.adapters.iter().cloned().collect())
    }

    /// The first adapter by path.
    fn first_adapter(&self) -> Option<String> {
        self.sorted_adapters().into_iter().next()
    }
}

/// The local, call-bound part of a device's state; each field holds the
/// generation of the call that set it.
#[derive(Default)]
struct Local {
    transition: Option<(DeviceState, u64)>,
    pairing: Option<u64>,
}

/// Which local field a call sets.
#[derive(Clone, Copy)]
enum Slot {
    Transition(DeviceState),
    Pairing,
}

/// Compares `hciN` path segments by their number (`hci2` before `hci10`),
/// everything else as text.
fn path_cmp(a: &str, b: &str) -> Ordering {
    let mut left = a.split('/');
    let mut right = b.split('/');
    loop {
        match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let order = match (hci_number(x), hci_number(y)) {
                    (Some(m), Some(n)) => m.cmp(&n).then_with(|| x.cmp(y)),
                    _ => x.cmp(y),
                };
                if order != Ordering::Equal {
                    return order;
                }
            }
        }
    }
}

fn hci_number(segment: &str) -> Option<u64> {
    let digits = segment.strip_prefix("hci")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

fn sorted(mut paths: Vec<String>) -> Vec<String> {
    paths.sort_by(|a, b| path_cmp(a, b));
    paths
}

/// One property converted to `T`.
fn get<T: TryFrom<hypertk_dbus::zvariant::OwnedValue>>(
    properties: &InterfaceProperties,
    name: &str,
) -> Option<T> {
    let value = properties.get(name)?.try_clone().ok()?;
    T::try_from(value).ok()
}

fn last_segment(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

impl Bluetooth {
    /// Starts loading from `system`. Fails only when the bus refuses the
    /// match rules.
    pub fn new(system: &Bus) -> Result<Bluetooth, Error> {
        let manager = ObjectManager::new(system, BLUEZ_BUS_NAME, "/")?;
        let inner = Rc::new(Inner {
            bus: system.clone(),
            manager: manager.clone(),
            callbacks: Callbacks::new(),
            known: RefCell::new(Known::default()),
            local: RefCell::new(HashMap::new()),
            generation: Cell::new(0),
            subscription: RefCell::new(None),
        });
        let weak = Rc::downgrade(&inner);
        let subscription = manager.subscribe(move |change| {
            if let Some(inner) = weak.upgrade() {
                inner.on_change(change);
            }
        });
        *inner.subscription.borrow_mut() = Some(subscription);
        // The manager may have loaded before this subscription existed (it
        // cannot: it loads on the loop), but a late `Bluetooth` on a shared
        // bus starts from whatever is there.
        if manager.is_loaded() {
            inner.on_change(&ObjectManagerChange::Reset);
        }
        Ok(Bluetooth { inner })
    }

    /// bluetoothd is on the bus and loaded.
    pub fn is_available(&self) -> bool {
        self.inner.known.borrow().available
    }

    /// Every adapter, by path (`hci0` before `hci1` before `hci10`: the
    /// number after `hci` compared numerically).
    pub fn adapters(&self) -> Vec<Adapter> {
        let paths = self.inner.known.borrow().sorted_adapters();
        paths
            .iter()
            .filter_map(|path| self.inner.adapter(path))
            .collect()
    }

    /// The default adapter: the first of [`Bluetooth::adapters`]
    /// (Quickshell's `defaultAdapter` is its first adapter; usually there
    /// is only one).
    pub fn default_adapter(&self) -> Option<Adapter> {
        let path = self.inner.known.borrow().default.clone()?;
        self.inner.adapter(&path)
    }

    /// One adapter.
    pub fn adapter(&self, path: &str) -> Option<Adapter> {
        if !self.inner.known.borrow().adapters.contains(path) {
            return None;
        }
        self.inner.adapter(path)
    }

    /// Every device of every adapter, by path.
    pub fn devices(&self) -> Vec<BluetoothDevice> {
        let paths = {
            let known = self.inner.known.borrow();
            sorted(known.devices.iter().cloned().collect())
        };
        paths
            .iter()
            .filter_map(|path| self.inner.device(path))
            .collect()
    }

    /// The devices of one adapter, by path.
    pub fn adapter_devices(&self, adapter: &str) -> Vec<BluetoothDevice> {
        self.devices()
            .into_iter()
            .filter(|device| device.adapter == adapter)
            .collect()
    }

    /// One device.
    pub fn device(&self, path: &str) -> Option<BluetoothDevice> {
        if !self.inner.known.borrow().devices.contains(path) {
            return None;
        }
        self.inner.device(path)
    }

    /// Sets `Powered` (the tile's switch).
    pub async fn set_powered(&self, adapter: &str, powered: bool) -> Result<(), Error> {
        self.set_adapter_property(adapter, "Powered", Value::from(powered))
            .await
    }

    /// Sets `Discoverable`.
    pub async fn set_discoverable(&self, adapter: &str, discoverable: bool) -> Result<(), Error> {
        self.set_adapter_property(adapter, "Discoverable", Value::from(discoverable))
            .await
    }

    /// Sets `DiscoverableTimeout`.
    pub async fn set_discoverable_timeout(&self, adapter: &str, seconds: u32) -> Result<(), Error> {
        self.set_adapter_property(adapter, "DiscoverableTimeout", Value::from(seconds))
            .await
    }

    /// Sets `Pairable`.
    pub async fn set_pairable(&self, adapter: &str, pairable: bool) -> Result<(), Error> {
        self.set_adapter_property(adapter, "Pairable", Value::from(pairable))
            .await
    }

    /// Sets `PairableTimeout`.
    pub async fn set_pairable_timeout(&self, adapter: &str, seconds: u32) -> Result<(), Error> {
        self.set_adapter_property(adapter, "PairableTimeout", Value::from(seconds))
            .await
    }

    /// Sets the adapter's `Alias` (empty: back to the system name).
    pub async fn set_adapter_alias(&self, adapter: &str, alias: &str) -> Result<(), Error> {
        self.set_adapter_property(adapter, "Alias", Value::from(alias))
            .await
    }

    /// `StartDiscovery()` (the details' device search).
    pub async fn start_discovery(&self, adapter: &str) -> Result<(), Error> {
        self.inner.require_adapter(adapter)?;
        self.inner
            .bus
            .call(BLUEZ_BUS_NAME, adapter, ADAPTER, "StartDiscovery", &())
            .await?;
        Ok(())
    }

    /// `StopDiscovery()`.
    pub async fn stop_discovery(&self, adapter: &str) -> Result<(), Error> {
        self.inner.require_adapter(adapter)?;
        self.inner
            .bus
            .call(BLUEZ_BUS_NAME, adapter, ADAPTER, "StopDiscovery", &())
            .await?;
        Ok(())
    }

    /// `Device1.Connect()`; the device is `Connecting` until the reply.
    pub async fn connect(&self, device: &str) -> Result<(), Error> {
        self.timed_call(
            device,
            Slot::Transition(DeviceState::Connecting),
            "Connect",
            |d| d.connected,
        )
        .await
    }

    /// `Device1.Disconnect()`; `Disconnecting` until the reply.
    pub async fn disconnect(&self, device: &str) -> Result<(), Error> {
        self.timed_call(
            device,
            Slot::Transition(DeviceState::Disconnecting),
            "Disconnect",
            |d| !d.connected,
        )
        .await
    }

    /// `Device1.Pair()`; `pairing` until the reply. The agent's questions
    /// arrive at the [`PairingAgent`](crate::PairingAgent)'s prompt
    /// meanwhile.
    pub async fn pair(&self, device: &str) -> Result<(), Error> {
        self.timed_call(device, Slot::Pairing, "Pair", |d| d.paired)
            .await
    }

    /// `Device1.CancelPairing()`.
    pub async fn cancel_pairing(&self, device: &str) -> Result<(), Error> {
        self.inner.require_device(device)?;
        self.inner
            .bus
            .call(BLUEZ_BUS_NAME, device, DEVICE, "CancelPairing", &())
            .await?;
        Ok(())
    }

    /// `Adapter1.RemoveDevice(device)` on the device's adapter (Quickshell's
    /// `forget()`: removes the pairing too).
    pub async fn remove_device(&self, device: &str) -> Result<(), Error> {
        self.inner.require_device(device)?;
        let adapter = self
            .inner
            .manager
            .property_as::<OwnedObjectPath>(device, DEVICE, "Adapter")
            .map(|path| path.to_string())
            .ok_or_else(|| Error::NotFound(format!("the adapter of {device}")))?;
        let object = OwnedObjectPath::try_from(device).map_err(hypertk_dbus::Error::from)?;
        self.inner
            .bus
            .call(
                BLUEZ_BUS_NAME,
                &adapter,
                ADAPTER,
                "RemoveDevice",
                &(object,),
            )
            .await?;
        Ok(())
    }

    /// Sets `Trusted`.
    pub async fn set_trusted(&self, device: &str, trusted: bool) -> Result<(), Error> {
        self.set_device_property(device, "Trusted", Value::from(trusted))
            .await
    }

    /// Sets `Blocked`.
    pub async fn set_blocked(&self, device: &str, blocked: bool) -> Result<(), Error> {
        self.set_device_property(device, "Blocked", Value::from(blocked))
            .await
    }

    /// Sets the device's `Alias` (empty: back to the remote name).
    pub async fn set_device_alias(&self, device: &str, alias: &str) -> Result<(), Error> {
        self.set_device_property(device, "Alias", Value::from(alias))
            .await
    }

    /// Calls `callback` for every change, in order.
    pub fn subscribe(&self, callback: impl FnMut(&BluetoothChange) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }

    async fn set_adapter_property(
        &self,
        adapter: &str,
        name: &str,
        value: Value<'_>,
    ) -> Result<(), Error> {
        self.inner.require_adapter(adapter)?;
        self.inner.set_property(adapter, ADAPTER, name, value).await
    }

    async fn set_device_property(
        &self,
        device: &str,
        name: &str,
        value: Value<'_>,
    ) -> Result<(), Error> {
        self.inner.require_device(device)?;
        self.inner.set_property(device, DEVICE, name, value).await
    }

    /// A device method whose duration shows in the device's local state:
    /// the slot is set, the call made, and after a successful reply the
    /// slot is kept until `settled` holds for the cached device (or
    /// [`SETTLE_LIMIT`] passed), so that the state never falls back to the
    /// old value between the reply and the property change.
    async fn timed_call(
        &self,
        device: &str,
        slot: Slot,
        method: &str,
        settled: fn(&BluetoothDevice) -> bool,
    ) -> Result<(), Error> {
        self.inner.require_device(device)?;
        let _guard = LocalGuard::begin(&self.inner, device, slot);
        self.inner
            .bus
            .call(BLUEZ_BUS_NAME, device, DEVICE, method, &())
            .await?;
        let deadline = Instant::now() + SETTLE_LIMIT;
        while Instant::now() < deadline {
            match self.inner.device(device) {
                Some(snapshot) if !settled(&snapshot) => {}
                _ => break,
            }
            sleep(Duration::from_millis(5)).await;
        }
        Ok(())
    }
}

/// Holds a device's local state while a call runs; dropping it (the call
/// ended, failed or was cancelled) restores the property-derived state.
struct LocalGuard {
    inner: Weak<Inner>,
    device: String,
    slot: Slot,
    generation: u64,
}

impl LocalGuard {
    fn begin(inner: &Rc<Inner>, device: &str, slot: Slot) -> LocalGuard {
        let generation = inner.generation.get() + 1;
        inner.generation.set(generation);
        {
            let mut local = inner.local.borrow_mut();
            let entry = local.entry(device.to_owned()).or_default();
            match slot {
                Slot::Transition(state) => entry.transition = Some((state, generation)),
                Slot::Pairing => entry.pairing = Some(generation),
            }
        }
        inner
            .callbacks
            .emit(&BluetoothChange::Device(device.to_owned()));
        LocalGuard {
            inner: Rc::downgrade(inner),
            device: device.to_owned(),
            slot,
            generation,
        }
    }
}

impl Drop for LocalGuard {
    fn drop(&mut self) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let changed = {
            let mut local = inner.local.borrow_mut();
            let Some(entry) = local.get_mut(&self.device) else {
                return;
            };
            let changed = match self.slot {
                Slot::Transition(_) => match entry.transition {
                    Some((_, generation)) if generation == self.generation => {
                        entry.transition = None;
                        true
                    }
                    _ => false,
                },
                Slot::Pairing => match entry.pairing {
                    Some(generation) if generation == self.generation => {
                        entry.pairing = None;
                        true
                    }
                    _ => false,
                },
            };
            if entry.transition.is_none() && entry.pairing.is_none() {
                local.remove(&self.device);
            }
            changed
        };
        if changed {
            inner
                .callbacks
                .emit(&BluetoothChange::Device(self.device.clone()));
        }
    }
}

impl Inner {
    fn require_adapter(&self, path: &str) -> Result<(), Error> {
        if !self.known.borrow().available {
            return Err(Error::Unavailable);
        }
        if self.known.borrow().adapters.contains(path) {
            Ok(())
        } else {
            Err(Error::NotFound(path.to_owned()))
        }
    }

    fn require_device(&self, path: &str) -> Result<(), Error> {
        if !self.known.borrow().available {
            return Err(Error::Unavailable);
        }
        if self.known.borrow().devices.contains(path) {
            Ok(())
        } else {
            Err(Error::NotFound(path.to_owned()))
        }
    }

    /// `org.freedesktop.DBus.Properties.Set`; the new value arrives as
    /// `PropertiesChanged`.
    async fn set_property(
        &self,
        path: &str,
        interface: &str,
        name: &str,
        value: Value<'_>,
    ) -> Result<(), Error> {
        self.bus
            .call(
                BLUEZ_BUS_NAME,
                path,
                PROPERTIES,
                "Set",
                &(interface, name, value),
            )
            .await?;
        Ok(())
    }

    fn adapter(&self, path: &str) -> Option<Adapter> {
        let properties = self.manager.properties(path, ADAPTER)?;
        let text = |name: &str| get::<String>(&properties, name).unwrap_or_default();
        let powered = get::<bool>(&properties, "Powered").unwrap_or(false);
        let name = text("Name");
        let alias = get::<String>(&properties, "Alias").unwrap_or_else(|| name.clone());
        let power_state = match get::<String>(&properties, "PowerState") {
            Some(state) => AdapterPowerState::parse(&state, powered),
            None => AdapterPowerState::parse("", powered),
        };
        Some(Adapter {
            path: path.to_owned(),
            id: last_segment(path).to_owned(),
            address: text("Address"),
            address_type: text("AddressType"),
            name,
            alias,
            class: get(&properties, "Class").unwrap_or(0),
            powered,
            power_state,
            discoverable: get(&properties, "Discoverable").unwrap_or(false),
            discoverable_timeout: get(&properties, "DiscoverableTimeout").unwrap_or(180),
            pairable: get(&properties, "Pairable").unwrap_or(false),
            pairable_timeout: get(&properties, "PairableTimeout").unwrap_or(0),
            discovering: get(&properties, "Discovering").unwrap_or(false),
        })
    }

    fn device(&self, path: &str) -> Option<BluetoothDevice> {
        let properties = self.manager.properties(path, DEVICE)?;
        let address = get::<String>(&properties, "Address").unwrap_or_default();
        let alias = get::<String>(&properties, "Alias")
            .or_else(|| get::<String>(&properties, "Name"))
            .unwrap_or_else(|| address.replace(':', "-"));
        let connected = get::<bool>(&properties, "Connected").unwrap_or(false);
        let (transition, pairing) = match self.local.borrow().get(path) {
            Some(local) => (
                local.transition.map(|(state, _)| state),
                local.pairing.is_some(),
            ),
            None => (None, false),
        };
        let state = transition.unwrap_or(if connected {
            DeviceState::Connected
        } else {
            DeviceState::Disconnected
        });
        Some(BluetoothDevice {
            path: path.to_owned(),
            adapter: get::<OwnedObjectPath>(&properties, "Adapter")
                .map(|adapter| adapter.to_string())
                .unwrap_or_default(),
            address,
            address_type: get(&properties, "AddressType").unwrap_or_default(),
            name: get(&properties, "Name"),
            alias,
            icon: get(&properties, "Icon"),
            class: get(&properties, "Class"),
            appearance: get(&properties, "Appearance"),
            uuids: get(&properties, "UUIDs").unwrap_or_default(),
            paired: get(&properties, "Paired").unwrap_or(false),
            bonded: get(&properties, "Bonded").unwrap_or(false),
            trusted: get(&properties, "Trusted").unwrap_or(false),
            blocked: get(&properties, "Blocked").unwrap_or(false),
            connected,
            legacy_pairing: get(&properties, "LegacyPairing").unwrap_or(false),
            rssi: get(&properties, "RSSI"),
            battery_percentage: self.manager.property_as::<u8>(path, BATTERY, "Percentage"),
            state,
            pairing,
        })
    }

    fn emit_all(&self, changes: Vec<BluetoothChange>) {
        for change in changes {
            self.callbacks.emit(&change);
        }
    }

    /// Recomputes the default adapter; the change to announce, if any.
    fn default_change(&self) -> Option<BluetoothChange> {
        let mut known = self.known.borrow_mut();
        let first = known.first_adapter();
        if first == known.default {
            return None;
        }
        known.default = first.clone();
        Some(BluetoothChange::DefaultAdapter(first))
    }

    fn on_change(&self, change: &ObjectManagerChange) {
        let changes = match change {
            ObjectManagerChange::Reset => self.reset(),
            ObjectManagerChange::Added { path, interfaces } => self.added(path, interfaces),
            ObjectManagerChange::Removed { path, interfaces } => self.removed(path, interfaces),
            ObjectManagerChange::PropertiesChanged {
                path, interface, ..
            } => self.properties_changed(path, interface),
        };
        self.emit_all(changes);
    }

    /// The first load, a reload, or bluetoothd leaving.
    fn reset(&self) -> Vec<BluetoothChange> {
        let loaded = self.manager.is_loaded();
        let new_adapters: BTreeSet<String> = if loaded {
            self.manager.objects_with(ADAPTER).into_iter().collect()
        } else {
            BTreeSet::new()
        };
        let new_devices: BTreeSet<String> = if loaded {
            self.manager.objects_with(DEVICE).into_iter().collect()
        } else {
            BTreeSet::new()
        };
        let mut changes = Vec::new();
        let (was, old_adapters, old_devices, old_default) = {
            let mut known = self.known.borrow_mut();
            let old = (
                known.available,
                std::mem::replace(&mut known.adapters, new_adapters.clone()),
                std::mem::replace(&mut known.devices, new_devices.clone()),
                known.default.clone(),
            );
            known.available = loaded;
            old
        };
        match (was, loaded) {
            (false, false) => {}
            (false, true) => {
                // Loaded: announced by `Available(true)` alone.
                let first = self.known.borrow().first_adapter();
                self.known.borrow_mut().default = first;
                changes.push(BluetoothChange::Available(true));
            }
            (true, false) => {
                for device in sorted(old_devices.into_iter().collect()) {
                    changes.push(BluetoothChange::DeviceRemoved(device));
                }
                for adapter in sorted(old_adapters.into_iter().collect()) {
                    changes.push(BluetoothChange::AdapterRemoved(adapter));
                }
                self.known.borrow_mut().default = None;
                if old_default.is_some() {
                    changes.push(BluetoothChange::DefaultAdapter(None));
                }
                changes.push(BluetoothChange::Available(false));
                self.local.borrow_mut().clear();
            }
            (true, true) => {
                for device in sorted(old_devices.difference(&new_devices).cloned().collect()) {
                    self.local.borrow_mut().remove(&device);
                    changes.push(BluetoothChange::DeviceRemoved(device));
                }
                for adapter in sorted(old_adapters.difference(&new_adapters).cloned().collect()) {
                    changes.push(BluetoothChange::AdapterRemoved(adapter));
                }
                for adapter in sorted(new_adapters.difference(&old_adapters).cloned().collect()) {
                    changes.push(BluetoothChange::AdapterAdded(adapter));
                }
                for device in sorted(new_devices.difference(&old_devices).cloned().collect()) {
                    changes.push(BluetoothChange::DeviceAdded(device));
                }
                changes.extend(self.default_change());
                for adapter in sorted(new_adapters.intersection(&old_adapters).cloned().collect()) {
                    changes.push(BluetoothChange::Adapter(adapter));
                }
                for device in sorted(new_devices.intersection(&old_devices).cloned().collect()) {
                    changes.push(BluetoothChange::Device(device));
                }
            }
        }
        changes
    }

    fn added(&self, path: &str, interfaces: &[String]) -> Vec<BluetoothChange> {
        let has = |name: &str| interfaces.iter().any(|interface| interface == name);
        let mut changes = Vec::new();
        if !self.known.borrow().available {
            return changes;
        }
        if has(ADAPTER) {
            let new = self.known.borrow_mut().adapters.insert(path.to_owned());
            changes.push(if new {
                BluetoothChange::AdapterAdded(path.to_owned())
            } else {
                BluetoothChange::Adapter(path.to_owned())
            });
            changes.extend(self.default_change());
        }
        if has(DEVICE) {
            let new = self.known.borrow_mut().devices.insert(path.to_owned());
            changes.push(if new {
                BluetoothChange::DeviceAdded(path.to_owned())
            } else {
                BluetoothChange::Device(path.to_owned())
            });
        } else if has(BATTERY) && self.known.borrow().devices.contains(path) {
            changes.push(BluetoothChange::Device(path.to_owned()));
        }
        changes
    }

    fn removed(&self, path: &str, interfaces: &[String]) -> Vec<BluetoothChange> {
        let has = |name: &str| interfaces.iter().any(|interface| interface == name);
        let mut changes = Vec::new();
        if has(DEVICE) && self.known.borrow_mut().devices.remove(path) {
            self.local.borrow_mut().remove(path);
            changes.push(BluetoothChange::DeviceRemoved(path.to_owned()));
        } else if has(BATTERY) && self.known.borrow().devices.contains(path) {
            changes.push(BluetoothChange::Device(path.to_owned()));
        }
        if has(ADAPTER) && self.known.borrow_mut().adapters.remove(path) {
            changes.push(BluetoothChange::AdapterRemoved(path.to_owned()));
            changes.extend(self.default_change());
        }
        changes
    }

    fn properties_changed(&self, path: &str, interface: &str) -> Vec<BluetoothChange> {
        let known = self.known.borrow();
        match interface {
            ADAPTER if known.adapters.contains(path) => {
                vec![BluetoothChange::Adapter(path.to_owned())]
            }
            DEVICE | BATTERY if known.devices.contains(path) => {
                vec![BluetoothChange::Device(path.to_owned())]
            }
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapters_sort_by_number_and_devices_stay_with_their_adapter() {
        let paths = vec![
            "/org/bluez/hci10/dev_AA".to_owned(),
            "/org/bluez/hci10".to_owned(),
            "/org/bluez/hci2/dev_BB".to_owned(),
            "/org/bluez/hci2".to_owned(),
            "/org/bluez/hci0".to_owned(),
            "/org/bluez/hci0/dev_CC".to_owned(),
        ];
        assert_eq!(
            sorted(paths),
            [
                "/org/bluez/hci0",
                "/org/bluez/hci0/dev_CC",
                "/org/bluez/hci2",
                "/org/bluez/hci2/dev_BB",
                "/org/bluez/hci10",
                "/org/bluez/hci10/dev_AA",
            ]
        );
    }

    #[test]
    fn only_digits_make_an_adapter_number() {
        assert_eq!(hci_number("hci7"), Some(7));
        assert_eq!(hci_number("hci"), None);
        assert_eq!(hci_number("hci+1"), None);
        assert_eq!(hci_number("dev_AA"), None);
    }

    #[test]
    fn a_device_battery_is_a_fraction() {
        let device = BluetoothDevice {
            path: String::new(),
            adapter: String::new(),
            address: String::new(),
            address_type: String::new(),
            name: None,
            alias: String::new(),
            icon: None,
            class: None,
            appearance: None,
            uuids: Vec::new(),
            paired: false,
            bonded: false,
            trusted: false,
            blocked: false,
            connected: false,
            legacy_pairing: false,
            rssi: None,
            battery_percentage: Some(100),
            state: DeviceState::default(),
            pairing: false,
        };
        assert_eq!(device.battery(), Some(1.0));
    }
}
