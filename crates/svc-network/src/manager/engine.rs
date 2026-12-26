//! HyperTK, no upstream counterpart: the cache behind
//! [`NetworkManager`](crate::NetworkManager): NetworkManager's objects from
//! one `ObjectManager`, the profiles' settings, the announced lists, and the
//! snapshots built from them.
//!
//! Loading and announcing:
//!
//! - The service is *available* after the first `GetManagedObjects` and the
//!   `GetSettings` of every profile it listed. The lists seen then are
//!   announced silently (`Available(true)` stands for all of them).
//! - Afterwards every change of the object manager is followed by a
//!   comparison of the visible lists (devices, access points per device,
//!   active connections, profiles) with the announced ones; additions and
//!   removals are emitted from that comparison, so it does not matter
//!   whether NetworkManager names an object in a list property before or
//!   after it exports the object. Property changes follow as the change of
//!   the object they belong to.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::net::Ipv4Addr;
use std::rc::{Rc, Weak};

use hypertk_core::{Task, Timer, spawn_local};
use hypertk_dbus::zvariant::{OwnedObjectPath, OwnedValue};
use hypertk_dbus::{
    Bus, ObjectManager, ObjectManagerChange, SignalWatch, Subscription, signal_rule,
};

use super::callbacks::Callbacks;
use super::{
    AccessPoint, ActiveConnection, Connection, Device, Ip4Address, ManagerState, NM_BUS_NAME,
    NM_OBJECT_MANAGER_PATH, NM_PATH, NM_SETTINGS_PATH, NetworkChange, WifiDetails,
};
use crate::error::Error;
use crate::settings::{ConnectionSettings, SettingsMap};
use crate::types::{
    ActiveState, ApFlags, ApSecurityFlags, Connectivity, DeviceState, DeviceStateReason,
    DeviceType, NmState, VpnState, WifiCapabilities, WifiMode,
};

pub(crate) const IFACE_MANAGER: &str = "org.freedesktop.NetworkManager";
pub(crate) const IFACE_DEVICE: &str = "org.freedesktop.NetworkManager.Device";
pub(crate) const IFACE_WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
pub(crate) const IFACE_WIRED: &str = "org.freedesktop.NetworkManager.Device.Wired";
pub(crate) const IFACE_ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
pub(crate) const IFACE_ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
pub(crate) const IFACE_VPN: &str = "org.freedesktop.NetworkManager.VPN.Connection";
pub(crate) const IFACE_IP4: &str = "org.freedesktop.NetworkManager.IP4Config";
pub(crate) const IFACE_SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
pub(crate) const IFACE_PROFILE: &str = "org.freedesktop.NetworkManager.Settings.Connection";

/// The `NMDeviceState` of a failed device.
const DEVICE_FAILED: u32 = 120;

/// The manager properties that [`ManagerState`] reads.
const MANAGER_PROPERTIES: &[&str] = &[
    "State",
    "Connectivity",
    "NetworkingEnabled",
    "WirelessEnabled",
    "WirelessHardwareEnabled",
    "PrimaryConnection",
    "PrimaryConnectionType",
    "ActivatingConnection",
    "Version",
];

/// What the service has announced: the visible lists as of the last
/// comparison.
#[derive(Clone, Default, PartialEq)]
struct Lists {
    devices: Vec<String>,
    /// (device, its access points) for every visible device.
    access_points: Vec<(String, Vec<String>)>,
    actives: Vec<String>,
    connections: Vec<String>,
}

#[derive(Default)]
struct State {
    available: bool,
    /// Bumped by every reset; a load of an older generation is dropped.
    generation: u64,
    watches_ready: bool,
    /// The settings of every profile read so far, by profile path.
    profiles: HashMap<String, ConnectionSettings>,
    /// Profiles whose `GetSettings` is running.
    loading: HashSet<String>,
    /// Profiles that were updated while the first load ran.
    stale: HashSet<String>,
    announced: Lists,
}

/// The timer and the number of handles of one scanned device.
pub(crate) struct ScanEntry {
    pub(crate) handles: usize,
    pub(crate) _timer: Timer,
}

/// The shared state of a [`NetworkManager`](crate::NetworkManager).
pub(crate) struct Inner {
    pub(crate) bus: Bus,
    pub(crate) objects: ObjectManager,
    pub(crate) callbacks: Rc<Callbacks<NetworkChange>>,
    state: RefCell<State>,
    pub(crate) scans: RefCell<HashMap<String, ScanEntry>>,
    me: Weak<Inner>,
    // Kept for their drop: they stop when the service goes away.
    load_task: RefCell<Option<Task<()>>>,
    driver: RefCell<Option<Task<()>>>,
    watches: RefCell<Vec<SignalWatch>>,
    subscription: RefCell<Option<Subscription>>,
    /// Set while `Inner` is being dropped (callbacks do nothing then).
    closed: Cell<bool>,
}

impl Inner {
    pub(crate) fn start(bus: &Bus) -> Result<Rc<Inner>, Error> {
        let objects = ObjectManager::new(bus, NM_BUS_NAME, NM_OBJECT_MANAGER_PATH)?;
        let inner = Rc::new_cyclic(|me| Inner {
            bus: bus.clone(),
            objects: objects.clone(),
            callbacks: Callbacks::new(),
            state: RefCell::new(State::default()),
            scans: RefCell::new(HashMap::new()),
            me: me.clone(),
            load_task: RefCell::new(None),
            driver: RefCell::new(None),
            watches: RefCell::new(Vec::new()),
            subscription: RefCell::new(None),
            closed: Cell::new(false),
        });
        let weak = Rc::downgrade(&inner);
        let subscription = objects.subscribe(move |change| {
            if let Some(inner) = weak.upgrade() {
                inner.on_change(change);
            }
        });
        *inner.subscription.borrow_mut() = Some(subscription);
        let weak = Rc::downgrade(&inner);
        let driver = spawn_local(async move {
            Inner::install_watches(weak).await;
        });
        *inner.driver.borrow_mut() = Some(driver);
        Ok(inner)
    }

    /// Adds the two signal watches (rules first), then loads.
    async fn install_watches(weak: Weak<Inner>) {
        let Some(inner) = weak.upgrade() else { return };
        let bus = inner.bus.clone();
        drop(inner);
        let mut watches = Vec::new();
        let failed = signal_rule(Some(NM_BUS_NAME), None, IFACE_DEVICE, Some("StateChanged"));
        let updated = signal_rule(Some(NM_BUS_NAME), None, IFACE_PROFILE, Some("Updated"));
        for (rule, is_state) in [(failed, true), (updated, false)] {
            let rule = match rule {
                Ok(rule) => rule,
                Err(error) => {
                    log::warn!("a NetworkManager signal rule is invalid: {error}");
                    continue;
                }
            };
            let target = weak.clone();
            let watch = SignalWatch::new(&bus, rule, move |message| {
                if let Some(inner) = target.upgrade() {
                    if is_state {
                        inner.on_device_state_changed(message);
                    } else {
                        inner.on_profile_updated(message);
                    }
                }
            })
            .await;
            match watch {
                Ok(watch) => watches.push(watch),
                Err(error) => log::warn!("watching NetworkManager's signals failed: {error}"),
            }
        }
        let Some(inner) = weak.upgrade() else { return };
        *inner.watches.borrow_mut() = watches;
        inner.state.borrow_mut().watches_ready = true;
        inner.begin_load();
    }

    // ---- loading ---------------------------------------------------------

    fn on_change(&self, change: &ObjectManagerChange) {
        if self.closed.get() {
            return;
        }
        match change {
            ObjectManagerChange::Reset => self.on_reset(),
            ObjectManagerChange::Added { path, interfaces } => {
                if !self.is_available() {
                    return;
                }
                if interfaces.iter().any(|name| name == IFACE_PROFILE) {
                    self.fetch_profile(path.clone(), false);
                }
                self.sync_and_emit();
            }
            ObjectManagerChange::Removed { path, interfaces } => {
                if !self.is_available() {
                    return;
                }
                if interfaces.iter().any(|name| name == IFACE_PROFILE) {
                    self.state.borrow_mut().profiles.remove(path);
                }
                self.sync_and_emit();
            }
            ObjectManagerChange::PropertiesChanged {
                path,
                interface,
                changed,
            } => self.on_properties(path, interface, changed),
        }
    }

    fn on_reset(&self) {
        if self.objects.is_loaded() {
            self.state.borrow_mut().generation += 1;
            self.begin_load();
            return;
        }
        let was_available = {
            let mut state = self.state.borrow_mut();
            state.generation += 1;
            let was = state.available;
            state.available = false;
            state.profiles.clear();
            state.loading.clear();
            state.stale.clear();
            state.announced = Lists::default();
            was
        };
        let task = self.load_task.borrow_mut().take();
        drop(task);
        if was_available {
            self.callbacks.emit(&NetworkChange::Available(false));
        }
    }

    /// Starts the load of the profiles when the watches are in place and
    /// the object manager has its objects.
    fn begin_load(&self) {
        let generation = {
            let state = self.state.borrow();
            if !state.watches_ready || !self.objects.is_loaded() {
                return;
            }
            state.generation
        };
        let weak = self.me.clone();
        let task = spawn_local(Inner::load(weak, generation));
        // Replacing the task cancels an older load.
        *self.load_task.borrow_mut() = Some(task);
    }

    async fn load(weak: Weak<Inner>, generation: u64) {
        let Some(inner) = weak.upgrade() else { return };
        let bus = inner.bus.clone();
        let paths = inner.objects.objects_with(IFACE_PROFILE);
        drop(inner);
        let reads: Vec<_> = paths
            .into_iter()
            .map(|path| {
                let bus = bus.clone();
                let read = spawn_local({
                    let path = path.clone();
                    async move { read_settings(&bus, &path).await }
                });
                (path, read)
            })
            .collect();
        let mut profiles = HashMap::new();
        for (path, read) in reads {
            match read.await {
                Ok(settings) => {
                    profiles.insert(path, settings);
                }
                Err(error) => log::debug!("GetSettings of {path} failed: {error}"),
            }
        }
        let Some(inner) = weak.upgrade() else { return };
        let stale = {
            let mut state = inner.state.borrow_mut();
            if state.generation != generation {
                return;
            }
            state.profiles = profiles;
            state.loading.clear();
            state.available = true;
            std::mem::take(&mut state.stale)
        };
        // Announced silently: `Available(true)` stands for what is there.
        let lists = inner.current_lists();
        inner.state.borrow_mut().announced = lists;
        inner.callbacks.emit(&NetworkChange::Available(true));
        // Profiles that appeared or changed while loading.
        for path in stale {
            inner.fetch_profile(path, true);
        }
        for path in inner.objects.objects_with(IFACE_PROFILE) {
            if !inner.state.borrow().profiles.contains_key(&path) {
                inner.fetch_profile(path, false);
            }
        }
    }

    /// Reads a profile's settings in the background and announces it.
    fn fetch_profile(&self, path: String, updated: bool) {
        {
            let mut state = self.state.borrow_mut();
            if !state.loading.insert(path.clone()) {
                if updated {
                    state.stale.insert(path);
                }
                return;
            }
        }
        let weak = self.me.clone();
        let bus = self.bus.clone();
        spawn_local(async move {
            let result = read_settings(&bus, &path).await;
            let Some(inner) = weak.upgrade() else { return };
            inner.state.borrow_mut().loading.remove(&path);
            match result {
                Ok(settings) => {
                    inner.store_profile(&path, settings, updated);
                    // An update that arrived while this read ran.
                    let again = inner.state.borrow_mut().stale.remove(&path);
                    if again && inner.is_available() {
                        inner.fetch_profile(path, true);
                    }
                }
                Err(error) => log::debug!("GetSettings of {path} failed: {error}"),
            }
        })
        .detach();
    }

    /// Puts read settings into the cache and announces what that changes.
    pub(crate) fn store_profile(&self, path: &str, settings: ConnectionSettings, updated: bool) {
        if !self.is_available() || !self.has_interface(path, IFACE_PROFILE) {
            return;
        }
        let known = {
            let mut state = self.state.borrow_mut();
            state.profiles.insert(path.to_owned(), settings).is_some()
        };
        self.sync_and_emit();
        if known && updated {
            self.callbacks
                .emit(&NetworkChange::Connection(path.to_owned()));
        }
    }

    fn on_profile_updated(&self, message: &zbus::Message) {
        if self.closed.get() {
            return;
        }
        let Some(path) = message.header().path().map(|path| path.to_string()) else {
            return;
        };
        let (available, known) = {
            let state = self.state.borrow();
            (state.available, state.profiles.contains_key(&path))
        };
        if available {
            if known {
                self.fetch_profile(path, true);
            }
        } else {
            self.state.borrow_mut().stale.insert(path);
        }
    }

    fn on_device_state_changed(&self, message: &zbus::Message) {
        if self.closed.get() || !self.is_available() {
            return;
        }
        let Some(path) = message.header().path().map(|path| path.to_string()) else {
            return;
        };
        let Ok((new, _old, reason)) = message.body().deserialize::<(u32, u32, u32)>() else {
            return;
        };
        if new != DEVICE_FAILED || !self.state.borrow().announced.devices.contains(&path) {
            return;
        }
        self.callbacks.emit(&NetworkChange::DeviceFailed {
            device: path,
            reason: DeviceStateReason(reason),
        });
    }

    // ---- changes ---------------------------------------------------------

    fn on_properties(&self, path: &str, interface: &str, changed: &[String]) {
        if !self.is_available() {
            return;
        }
        // The lists first (an `AccessPoints` or `Devices` change), then the
        // property change of the object.
        self.sync_and_emit();
        let announced = self.state.borrow().announced.clone();
        let mut events = Vec::new();
        match interface {
            IFACE_MANAGER if path == NM_PATH => {
                if changed
                    .iter()
                    .any(|name| MANAGER_PROPERTIES.contains(&name.as_str()))
                {
                    events.push(NetworkChange::Manager);
                }
            }
            IFACE_DEVICE | IFACE_WIRELESS | IFACE_WIRED => {
                if announced.devices.iter().any(|device| device == path) {
                    events.push(NetworkChange::Device(path.to_owned()));
                }
            }
            IFACE_IP4 => {
                for device in &announced.devices {
                    let ip4 = self.path_property(device, IFACE_DEVICE, "Ip4Config");
                    if ip4.as_deref() == Some(path) {
                        events.push(NetworkChange::Device(device.clone()));
                    }
                }
            }
            IFACE_ACCESS_POINT => {
                if announced
                    .access_points
                    .iter()
                    .any(|(_, list)| list.iter().any(|ap| ap == path))
                {
                    events.push(NetworkChange::AccessPoint(path.to_owned()));
                }
            }
            IFACE_ACTIVE | IFACE_VPN => {
                if announced.actives.iter().any(|active| active == path) {
                    events.push(NetworkChange::ActiveConnection(path.to_owned()));
                }
            }
            IFACE_PROFILE if announced.connections.iter().any(|profile| profile == path) => {
                events.push(NetworkChange::Connection(path.to_owned()));
            }
            _ => {}
        }
        for event in events {
            self.callbacks.emit(&event);
        }
    }

    /// Compares the visible lists with the announced ones and emits the
    /// differences.
    fn sync_and_emit(&self) {
        let current = self.current_lists();
        let events = {
            let mut state = self.state.borrow_mut();
            if !state.available {
                return;
            }
            let events = diff_lists(&state.announced, &current);
            state.announced = current;
            events
        };
        for event in events {
            self.callbacks.emit(&event);
        }
    }

    // ---- reading the cache -----------------------------------------------

    pub(crate) fn is_available(&self) -> bool {
        self.state.borrow().available
    }

    fn has_interface(&self, path: &str, interface: &str) -> bool {
        self.objects
            .interfaces(path)
            .iter()
            .any(|name| name == interface)
    }

    fn property<T: TryFrom<OwnedValue>>(
        &self,
        path: &str,
        interface: &str,
        name: &str,
    ) -> Option<T> {
        self.objects.property_as(path, interface, name)
    }

    fn string(&self, path: &str, interface: &str, name: &str) -> String {
        self.property::<String>(path, interface, name)
            .unwrap_or_default()
    }

    fn flag(&self, path: &str, interface: &str, name: &str) -> bool {
        self.property::<bool>(path, interface, name)
            .unwrap_or(false)
    }

    /// An object path property; `/` and a missing property are `None`.
    fn path_property(&self, path: &str, interface: &str, name: &str) -> Option<String> {
        let value = self.property::<OwnedObjectPath>(path, interface, name)?;
        (value.as_str() != "/").then(|| value.as_str().to_owned())
    }

    /// An object path array property.
    fn path_list(&self, path: &str, interface: &str, name: &str) -> Vec<String> {
        self.property::<Vec<OwnedObjectPath>>(path, interface, name)
            .unwrap_or_default()
            .into_iter()
            .map(|path| path.as_str().to_owned())
            .collect()
    }

    fn current_lists(&self) -> Lists {
        let devices = self.visible_devices();
        let access_points = devices
            .iter()
            .filter(|device| self.has_interface(device, IFACE_WIRELESS))
            .map(|device| (device.clone(), self.visible_access_points(device)))
            .collect();
        Lists {
            devices,
            access_points,
            actives: self.visible_actives(),
            connections: self.visible_connections(),
        }
    }

    fn visible_devices(&self) -> Vec<String> {
        let present: HashSet<String> = self
            .objects
            .objects_with(IFACE_DEVICE)
            .into_iter()
            .collect();
        self.path_list(NM_PATH, IFACE_MANAGER, "Devices")
            .into_iter()
            .filter(|path| present.contains(path))
            .collect()
    }

    fn visible_access_points(&self, device: &str) -> Vec<String> {
        let present: HashSet<String> = self
            .objects
            .objects_with(IFACE_ACCESS_POINT)
            .into_iter()
            .collect();
        self.path_list(device, IFACE_WIRELESS, "AccessPoints")
            .into_iter()
            .filter(|path| present.contains(path))
            .collect()
    }

    fn visible_actives(&self) -> Vec<String> {
        let present: HashSet<String> = self
            .objects
            .objects_with(IFACE_ACTIVE)
            .into_iter()
            .collect();
        self.path_list(NM_PATH, IFACE_MANAGER, "ActiveConnections")
            .into_iter()
            .filter(|path| present.contains(path))
            .collect()
    }

    fn visible_connections(&self) -> Vec<String> {
        let state = self.state.borrow();
        self.path_list(NM_SETTINGS_PATH, IFACE_SETTINGS, "Connections")
            .into_iter()
            .filter(|path| {
                state.profiles.contains_key(path) && self.has_interface(path, IFACE_PROFILE)
            })
            .collect()
    }

    // ---- snapshots -------------------------------------------------------

    pub(crate) fn manager_state(&self) -> ManagerState {
        if !self.is_available() {
            return ManagerState::default();
        }
        ManagerState {
            state: NmState::from_u32(self.property(NM_PATH, IFACE_MANAGER, "State").unwrap_or(0)),
            connectivity: Connectivity::from_u32(
                self.property(NM_PATH, IFACE_MANAGER, "Connectivity")
                    .unwrap_or(0),
            ),
            networking_enabled: self.flag(NM_PATH, IFACE_MANAGER, "NetworkingEnabled"),
            wireless_enabled: self.flag(NM_PATH, IFACE_MANAGER, "WirelessEnabled"),
            wireless_hardware_enabled: self.flag(NM_PATH, IFACE_MANAGER, "WirelessHardwareEnabled"),
            primary_connection: self.path_property(NM_PATH, IFACE_MANAGER, "PrimaryConnection"),
            primary_connection_type: self.string(NM_PATH, IFACE_MANAGER, "PrimaryConnectionType"),
            activating_connection: self.path_property(
                NM_PATH,
                IFACE_MANAGER,
                "ActivatingConnection",
            ),
            version: self.string(NM_PATH, IFACE_MANAGER, "Version"),
        }
    }

    pub(crate) fn devices(&self) -> Vec<Device> {
        if !self.is_available() {
            return Vec::new();
        }
        self.visible_devices()
            .iter()
            .filter_map(|path| self.build_device(path))
            .collect()
    }

    pub(crate) fn device(&self, path: &str) -> Option<Device> {
        if !self.is_available() || !self.visible_devices().iter().any(|device| device == path) {
            return None;
        }
        self.build_device(path)
    }

    fn build_device(&self, path: &str) -> Option<Device> {
        self.objects.properties(path, IFACE_DEVICE)?;
        let (_, reason) = self
            .property::<(u32, u32)>(path, IFACE_DEVICE, "StateReason")
            .unwrap_or((0, 0));
        let ip4_config = self.path_property(path, IFACE_DEVICE, "Ip4Config");
        let (ip4_addresses, ip4_gateway) = match &ip4_config {
            Some(config) => (
                self.ip4_addresses(config),
                self.string(config, IFACE_IP4, "Gateway"),
            ),
            None => (Vec::new(), String::new()),
        };
        let mut hw_address = self.string(path, IFACE_DEVICE, "HwAddress");
        if hw_address.is_empty() {
            hw_address = self.string(path, IFACE_WIRED, "HwAddress");
        }
        if hw_address.is_empty() {
            hw_address = self.string(path, IFACE_WIRELESS, "HwAddress");
        }
        let wifi = self
            .has_interface(path, IFACE_WIRELESS)
            .then(|| WifiDetails {
                mode: WifiMode::from_u32(self.property(path, IFACE_WIRELESS, "Mode").unwrap_or(0)),
                capabilities: WifiCapabilities(
                    self.property(path, IFACE_WIRELESS, "WirelessCapabilities")
                        .unwrap_or(0),
                ),
                access_points: self.visible_access_points(path),
                active_access_point: self.path_property(path, IFACE_WIRELESS, "ActiveAccessPoint"),
                bitrate: self.property(path, IFACE_WIRELESS, "Bitrate").unwrap_or(0),
                last_scan: self
                    .property::<i64>(path, IFACE_WIRELESS, "LastScan")
                    .filter(|&time| time >= 0),
                permanent_hw_address: self.string(path, IFACE_WIRELESS, "PermHwAddress"),
            });
        let wired_speed = self.has_interface(path, IFACE_WIRED).then(|| {
            self.property::<u32>(path, IFACE_WIRED, "Speed")
                .unwrap_or(0)
        });
        Some(Device {
            path: path.to_owned(),
            interface: self.string(path, IFACE_DEVICE, "Interface"),
            ip_interface: self.string(path, IFACE_DEVICE, "IpInterface"),
            device_type: DeviceType::from_u32(
                self.property(path, IFACE_DEVICE, "DeviceType").unwrap_or(0),
            ),
            state: DeviceState::from_u32(self.property(path, IFACE_DEVICE, "State").unwrap_or(0)),
            state_reason: DeviceStateReason(reason),
            active_connection: self.path_property(path, IFACE_DEVICE, "ActiveConnection"),
            ip4_addresses,
            ip4_gateway,
            hw_address,
            driver: self.string(path, IFACE_DEVICE, "Driver"),
            managed: self.flag(path, IFACE_DEVICE, "Managed"),
            autoconnect: self.flag(path, IFACE_DEVICE, "Autoconnect"),
            real: self.flag(path, IFACE_DEVICE, "Real"),
            available_connections: self.path_list(path, IFACE_DEVICE, "AvailableConnections"),
            wifi,
            wired_speed,
        })
    }

    /// `IP4Config.AddressData`: `address` and `prefix` of every entry.
    fn ip4_addresses(&self, config: &str) -> Vec<Ip4Address> {
        let Some(entries) =
            self.property::<Vec<HashMap<String, OwnedValue>>>(config, IFACE_IP4, "AddressData")
        else {
            return Vec::new();
        };
        entries
            .iter()
            .filter_map(|entry| {
                let address: Ipv4Addr = entry
                    .get("address")?
                    .downcast_ref::<&str>()
                    .ok()?
                    .parse()
                    .ok()?;
                let prefix = entry.get("prefix")?.downcast_ref::<u32>().ok()?;
                Some(Ip4Address { address, prefix })
            })
            .collect()
    }

    pub(crate) fn access_points(&self, device: &str) -> Vec<AccessPoint> {
        if !self.is_available() || !self.visible_devices().iter().any(|path| path == device) {
            return Vec::new();
        }
        self.visible_access_points(device)
            .iter()
            .filter_map(|path| self.build_access_point(device, path))
            .collect()
    }

    pub(crate) fn access_point(&self, path: &str) -> Option<AccessPoint> {
        if !self.is_available() {
            return None;
        }
        let lists = self.current_lists();
        let device = lists
            .access_points
            .iter()
            .find(|(_, list)| list.iter().any(|ap| ap == path))?
            .0
            .clone();
        self.build_access_point(&device, path)
    }

    fn build_access_point(&self, device: &str, path: &str) -> Option<AccessPoint> {
        self.objects.properties(path, IFACE_ACCESS_POINT)?;
        let property = |name: &str| {
            self.property::<u32>(path, IFACE_ACCESS_POINT, name)
                .unwrap_or(0)
        };
        Some(AccessPoint {
            path: path.to_owned(),
            device: device.to_owned(),
            ssid: self
                .property::<Vec<u8>>(path, IFACE_ACCESS_POINT, "Ssid")
                .unwrap_or_default(),
            strength: self
                .property::<u8>(path, IFACE_ACCESS_POINT, "Strength")
                .unwrap_or(0),
            frequency: property("Frequency"),
            bssid: self.string(path, IFACE_ACCESS_POINT, "HwAddress"),
            flags: ApFlags(property("Flags")),
            wpa_flags: ApSecurityFlags(property("WpaFlags")),
            rsn_flags: ApSecurityFlags(property("RsnFlags")),
            mode: WifiMode::from_u32(property("Mode")),
            max_bitrate: property("MaxBitrate"),
            last_seen: self
                .property::<i32>(path, IFACE_ACCESS_POINT, "LastSeen")
                .unwrap_or(-1),
        })
    }

    pub(crate) fn active_connections(&self) -> Vec<ActiveConnection> {
        if !self.is_available() {
            return Vec::new();
        }
        self.visible_actives()
            .iter()
            .filter_map(|path| self.build_active(path))
            .collect()
    }

    pub(crate) fn active_connection(&self, path: &str) -> Option<ActiveConnection> {
        if !self.is_available() || !self.visible_actives().iter().any(|active| active == path) {
            return None;
        }
        self.build_active(path)
    }

    fn build_active(&self, path: &str) -> Option<ActiveConnection> {
        self.objects.properties(path, IFACE_ACTIVE)?;
        let vpn_state = self
            .has_interface(path, IFACE_VPN)
            .then(|| VpnState::from_u32(self.property(path, IFACE_VPN, "VpnState").unwrap_or(0)));
        Some(ActiveConnection {
            path: path.to_owned(),
            connection: self
                .path_property(path, IFACE_ACTIVE, "Connection")
                .unwrap_or_default(),
            id: self.string(path, IFACE_ACTIVE, "Id"),
            uuid: self.string(path, IFACE_ACTIVE, "Uuid"),
            connection_type: self.string(path, IFACE_ACTIVE, "Type"),
            state: ActiveState::from_u32(self.property(path, IFACE_ACTIVE, "State").unwrap_or(0)),
            state_flags: self.property(path, IFACE_ACTIVE, "StateFlags").unwrap_or(0),
            devices: self.path_list(path, IFACE_ACTIVE, "Devices"),
            specific_object: self.path_property(path, IFACE_ACTIVE, "SpecificObject"),
            vpn: self.flag(path, IFACE_ACTIVE, "Vpn"),
            vpn_state,
            default4: self.flag(path, IFACE_ACTIVE, "Default"),
        })
    }

    /// The active connection holds the IPv4 or IPv6 default route
    /// (`Default`, `Default6`).
    pub(crate) fn holds_default_route(&self, path: &str) -> bool {
        self.flag(path, IFACE_ACTIVE, "Default") || self.flag(path, IFACE_ACTIVE, "Default6")
    }

    pub(crate) fn connections(&self) -> Vec<Connection> {
        if !self.is_available() {
            return Vec::new();
        }
        self.visible_connections()
            .iter()
            .filter_map(|path| self.build_connection(path))
            .collect()
    }

    pub(crate) fn connection(&self, path: &str) -> Option<Connection> {
        if !self.is_available()
            || !self
                .visible_connections()
                .iter()
                .any(|profile| profile == path)
        {
            return None;
        }
        self.build_connection(path)
    }

    fn build_connection(&self, path: &str) -> Option<Connection> {
        let settings = self.state.borrow().profiles.get(path)?.clone();
        self.objects.properties(path, IFACE_PROFILE)?;
        Some(Connection {
            path: path.to_owned(),
            settings,
            unsaved: self.flag(path, IFACE_PROFILE, "Unsaved"),
            flags: self.property(path, IFACE_PROFILE, "Flags").unwrap_or(0),
            filename: self.string(path, IFACE_PROFILE, "Filename"),
        })
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.closed.set(true);
    }
}

/// Reads `GetSettings` of a profile.
pub(crate) async fn read_settings(bus: &Bus, path: &str) -> Result<ConnectionSettings, Error> {
    let reply = bus
        .call(NM_BUS_NAME, path, IFACE_PROFILE, "GetSettings", &())
        .await
        .map_err(super::map_error)?;
    let map: SettingsMap = reply.body().deserialize()?;
    Ok(ConnectionSettings::from_map(map))
}

/// The events that turn `old` into `new`: removals first (children before
/// their devices), then additions.
fn diff_lists(old: &Lists, new: &Lists) -> Vec<NetworkChange> {
    let mut events = Vec::new();
    let old_aps: HashMap<&str, &Vec<String>> = old
        .access_points
        .iter()
        .map(|(device, list)| (device.as_str(), list))
        .collect();
    let new_aps: HashMap<&str, &Vec<String>> = new
        .access_points
        .iter()
        .map(|(device, list)| (device.as_str(), list))
        .collect();
    let empty = Vec::new();
    for (device, list) in &old.access_points {
        let now = new_aps.get(device.as_str()).copied().unwrap_or(&empty);
        for path in list.iter().filter(|path| !now.contains(path)) {
            events.push(NetworkChange::AccessPointRemoved {
                device: device.clone(),
                path: path.clone(),
            });
        }
    }
    for path in old
        .actives
        .iter()
        .filter(|path| !new.actives.contains(path))
    {
        events.push(NetworkChange::ActiveConnectionRemoved(path.clone()));
    }
    for path in old
        .connections
        .iter()
        .filter(|path| !new.connections.contains(path))
    {
        events.push(NetworkChange::ConnectionRemoved(path.clone()));
    }
    for path in old
        .devices
        .iter()
        .filter(|path| !new.devices.contains(path))
    {
        events.push(NetworkChange::DeviceRemoved(path.clone()));
    }
    for path in new
        .devices
        .iter()
        .filter(|path| !old.devices.contains(path))
    {
        events.push(NetworkChange::DeviceAdded(path.clone()));
    }
    for path in new
        .connections
        .iter()
        .filter(|path| !old.connections.contains(path))
    {
        events.push(NetworkChange::ConnectionAdded(path.clone()));
    }
    for path in new
        .actives
        .iter()
        .filter(|path| !old.actives.contains(path))
    {
        events.push(NetworkChange::ActiveConnectionAdded(path.clone()));
    }
    for (device, list) in &new.access_points {
        let before = old_aps.get(device.as_str()).copied().unwrap_or(&empty);
        for path in list.iter().filter(|path| !before.contains(path)) {
            events.push(NetworkChange::AccessPointAdded {
                device: device.clone(),
                path: path.clone(),
            });
        }
    }
    events
}
