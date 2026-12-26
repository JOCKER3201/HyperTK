//! HyperTK, no upstream counterpart: NetworkManager (`org.freedesktop.NetworkManager`
//! on the system bus), written from the installed interface XMLs
//! (`org.freedesktop.NetworkManager.xml`, `.Device.xml`,
//! `.Device.Wireless.xml`, `.Device.Wired.xml`, `.AccessPoint.xml`,
//! `.Connection.Active.xml`, `.VPN.Connection.xml`, `.IP4Config.xml`,
//! `.Settings.xml`, `.Settings.Connection.xml`).
//!
//! **Loading.** The service reads every object through
//! `org.freedesktop.DBus.ObjectManager` at `/org/freedesktop` (NetworkManager
//! exports its manager, devices, access points, active connections,
//! settings connections and IP configurations there), with
//! [`hypertk_dbus::ObjectManager`]: `GetManagedObjects`, then
//! `InterfacesAdded`, `InterfacesRemoved` and `PropertiesChanged` of every
//! object below `/org/freedesktop`. Saved profiles' settings are not
//! properties: they are read with `Settings.Connection.GetSettings` for
//! every `org.freedesktop.NetworkManager.Settings.Connection` object when it
//! appears and again on its `Updated` signal (a `SignalWatch` with the
//! interface and member, sender NetworkManager). `Device.StateChanged`
//! (new, old, reason) is watched for [`NetworkChange::DeviceFailed`].
//! [`NetworkManager::is_available`] is true once the first
//! `GetManagedObjects` and the settings of the profiles it listed are in;
//! NetworkManager leaving the bus clears everything
//! (`Available(false)`), coming back loads again.
//!
//! **Snapshots.** Getters return plain data ([`Device`], [`AccessPoint`],
//! [`ActiveConnection`], [`Connection`], ...) taken from the cache; objects
//! are named by their D-Bus paths. A [`NetworkChange`] names what changed;
//! read the new values with the getters.
//!
//! **Order of lists.** Devices, access points and active connections in
//! the order of the manager's `Devices`, the device's `AccessPoints` and the
//! manager's `ActiveConnections` properties; saved profiles in the order of
//! `Settings.Connections`; [`NetworkManager::connection_summaries`] as
//! nmcli sorts `connection show` (see there).
//!
//! **Methods** return once NetworkManager answered (an activation is
//! accepted, not finished: follow the active connection's state, and
//! [`NetworkChange::DeviceFailed`] for failures).

pub(crate) mod callbacks;
mod engine;

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::rc::{Rc, Weak};
use std::time::Duration;

use hypertk_core::{EventLoop, Subscription, Timer, spawn_local};
use hypertk_dbus::Bus;
use hypertk_dbus::zvariant::{DynamicType, ObjectPath, OwnedObjectPath, Value};
use serde::Serialize;

use crate::error::Error;
use crate::settings::ConnectionSettings;
use crate::settings::SettingsMap;
use crate::types::{
    ActiveState, ApFlags, ApSecurityFlags, Connectivity, DeviceState, DeviceStateReason,
    DeviceType, NmState, VpnState, WifiCapabilities, WifiMode, WifiSecurity,
};
use engine::{
    IFACE_DEVICE, IFACE_MANAGER, IFACE_PROFILE, IFACE_SETTINGS, IFACE_WIRELESS, Inner, ScanEntry,
    read_settings,
};

/// NetworkManager's bus name.
pub const NM_BUS_NAME: &str = "org.freedesktop.NetworkManager";
/// The manager object.
pub const NM_PATH: &str = "/org/freedesktop/NetworkManager";
/// Where NetworkManager's `ObjectManager` lives.
pub const NM_OBJECT_MANAGER_PATH: &str = "/org/freedesktop";
/// The settings object.
pub const NM_SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";

/// How often a [`ScanHandle`] asks for a scan: HyperTK's choice, the scan
/// interval of Android's Wi-Fi picker (10 s).
pub const SCAN_INTERVAL: Duration = Duration::from_secs(10);

/// The manager's own properties.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ManagerState {
    /// `State`.
    pub state: NmState,
    /// `Connectivity`.
    pub connectivity: Connectivity,
    /// `NetworkingEnabled`.
    pub networking_enabled: bool,
    /// `WirelessEnabled` (Quickshell's `Networking.wifiEnabled`).
    pub wireless_enabled: bool,
    /// `WirelessHardwareEnabled` (the hardware switch).
    pub wireless_hardware_enabled: bool,
    /// `PrimaryConnection` (an active connection; `None` for `/`).
    pub primary_connection: Option<String>,
    /// `PrimaryConnectionType` (`802-3-ethernet`, `802-11-wireless`, ...).
    pub primary_connection_type: String,
    /// `ActivatingConnection` (`None` for `/`).
    pub activating_connection: Option<String>,
    /// `Version`.
    pub version: String,
}

/// An IPv4 address of a device (`IP4Config.AddressData`: `address` and
/// `prefix`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Ip4Address {
    /// The address.
    pub address: Ipv4Addr,
    /// The prefix length in bits.
    pub prefix: u32,
}

/// The Wi-Fi part of a device (`Device.Wireless`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct WifiDetails {
    /// `Mode` (`AccessPoint` while the hotspot runs).
    pub mode: WifiMode,
    /// `WirelessCapabilities`.
    pub capabilities: WifiCapabilities,
    /// `AccessPoints`, in that order.
    pub access_points: Vec<String>,
    /// `ActiveAccessPoint` (`None` for `/`).
    pub active_access_point: Option<String>,
    /// `Bitrate` in kbit/s.
    pub bitrate: u32,
    /// `LastScan` (`CLOCK_BOOTTIME` milliseconds; `None` for -1).
    pub last_scan: Option<i64>,
    /// `PermHwAddress`.
    pub permanent_hw_address: String,
}

/// A network device (`Device`).
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// The object path.
    pub path: String,
    /// `Interface` (Quickshell's `NetworkDevice.name`, e.g. `wlan0`).
    pub interface: String,
    /// `IpInterface`.
    pub ip_interface: String,
    /// `DeviceType`.
    pub device_type: DeviceType,
    /// `State`.
    pub state: DeviceState,
    /// The reason of `StateReason`.
    pub state_reason: DeviceStateReason,
    /// `ActiveConnection` (`None` for `/`).
    pub active_connection: Option<String>,
    /// The addresses of the `Ip4Config` object (empty without one).
    pub ip4_addresses: Vec<Ip4Address>,
    /// `Gateway` of the `Ip4Config` object (empty without one).
    pub ip4_gateway: String,
    /// `HwAddress` (Quickshell's `address`).
    pub hw_address: String,
    /// `Driver`.
    pub driver: String,
    /// `Managed`.
    pub managed: bool,
    /// `Autoconnect`.
    pub autoconnect: bool,
    /// `Real` (false for software devices that do not exist yet).
    pub real: bool,
    /// `AvailableConnections` (profiles that could be activated here).
    pub available_connections: Vec<String>,
    /// `Device.Wireless` for Wi-Fi devices.
    pub wifi: Option<WifiDetails>,
    /// `Device.Wired.Speed` in Mbit/s, for Ethernet devices.
    pub wired_speed: Option<u32>,
}

impl Device {
    /// `State` is `Activated` (Quickshell's `connected`).
    pub fn is_connected(&self) -> bool {
        self.state == DeviceState::Activated
    }

    /// A Wi-Fi device that can be an access point
    /// (`WirelessCapabilities & AP`).
    pub fn can_be_access_point(&self) -> bool {
        self.wifi
            .as_ref()
            .is_some_and(|wifi| wifi.capabilities.contains(WifiCapabilities::AP))
    }
}

/// A Wi-Fi access point (`AccessPoint`).
#[derive(Clone, Debug, PartialEq)]
pub struct AccessPoint {
    /// The object path.
    pub path: String,
    /// The device whose `AccessPoints` lists it.
    pub device: String,
    /// `Ssid` (raw bytes; may be empty for hidden networks).
    pub ssid: Vec<u8>,
    /// `Strength`, 0 to 100 (percent).
    pub strength: u8,
    /// `Frequency` in MHz.
    pub frequency: u32,
    /// `HwAddress`: the BSSID.
    pub bssid: String,
    /// `Flags`.
    pub flags: ApFlags,
    /// `WpaFlags`.
    pub wpa_flags: ApSecurityFlags,
    /// `RsnFlags`.
    pub rsn_flags: ApSecurityFlags,
    /// `Mode`.
    pub mode: WifiMode,
    /// `MaxBitrate` in kbit/s.
    pub max_bitrate: u32,
    /// `LastSeen` (`CLOCK_BOOTTIME` seconds; -1 never seen).
    pub last_seen: i32,
}

impl AccessPoint {
    /// The SSID as text (lossy UTF-8; what Quickshell's `name` shows).
    pub fn ssid_text(&self) -> String {
        String::from_utf8_lossy(&self.ssid).into_owned()
    }

    /// The security category ([`WifiSecurity::from_access_point`]).
    pub fn security(&self) -> WifiSecurity {
        WifiSecurity::from_access_point(self.flags, self.wpa_flags, self.rsn_flags)
    }

    /// `strength / 100` (Quickshell's `signalStrength`, 0 to 1).
    pub fn signal_strength(&self) -> f64 {
        f64::from(self.strength) / 100.0
    }
}

/// An active connection (`Connection.Active`, and `VPN.Connection` for
/// VPN plugin connections).
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveConnection {
    /// The object path.
    pub path: String,
    /// `Connection`: the saved profile.
    pub connection: String,
    /// `Id`.
    pub id: String,
    /// `Uuid`.
    pub uuid: String,
    /// `Type` (the profile's `connection.type`).
    pub connection_type: String,
    /// `State`.
    pub state: ActiveState,
    /// `StateFlags`.
    pub state_flags: u32,
    /// `Devices`.
    pub devices: Vec<String>,
    /// `SpecificObject` (an access point for Wi-Fi; `None` for `/`).
    pub specific_object: Option<String>,
    /// `Vpn`.
    pub vpn: bool,
    /// `VPN.Connection.VpnState` for VPN plugin connections.
    pub vpn_state: Option<VpnState>,
    /// `Default`: holds the IPv4 default route.
    pub default4: bool,
}

/// A saved connection profile (`Settings.Connection`).
#[derive(Clone, Debug, PartialEq)]
pub struct Connection {
    /// The object path.
    pub path: String,
    /// Its settings from `GetSettings` (no secrets).
    pub settings: ConnectionSettings,
    /// `Unsaved`.
    pub unsaved: bool,
    /// `Flags`.
    pub flags: u32,
    /// `Filename`.
    pub filename: String,
}

impl Connection {
    /// `connection.id`.
    pub fn id(&self) -> String {
        self.settings.id().unwrap_or_default()
    }

    /// `connection.uuid`.
    pub fn uuid(&self) -> String {
        self.settings.uuid().unwrap_or_default()
    }

    /// `connection.type`.
    pub fn connection_type(&self) -> String {
        self.settings.connection_type().unwrap_or_default()
    }
}

/// One row of nmcli's `connection show` with the fields the QML shell asks
/// for (`-f NAME,UUID,TYPE,ACTIVE,STATE,TIMESTAMP`), from the profiles and
/// the active connections: hyper-shell-logic's `nmcli_output` works on the
/// same fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionSummary {
    /// `connection.id` (`NAME`).
    pub name: String,
    /// `connection.uuid` (`UUID`).
    pub uuid: String,
    /// `connection.type` (`TYPE`).
    pub connection_type: String,
    /// An active connection has this profile (`ACTIVE` `yes`).
    pub active: bool,
    /// That active connection's state (`STATE`; `Unknown` when inactive).
    pub state: ActiveState,
    /// `connection.timestamp` (`TIMESTAMP`).
    pub timestamp: u64,
    /// The profile's path.
    pub path: String,
}

/// What changed; read the new values with the getters.
#[derive(Clone, Debug, PartialEq)]
pub enum NetworkChange {
    /// NetworkManager was loaded (true) or left the bus (false; every list
    /// is empty).
    Available(bool),
    /// A property of the manager ([`ManagerState`]).
    Manager,
    /// A device appeared (its path).
    DeviceAdded(String),
    /// A device vanished (its path).
    DeviceRemoved(String),
    /// A property of the device, of its `Device.Wireless`/`Device.Wired`
    /// part, or of its `Ip4Config` object changed.
    Device(String),
    /// An access point appeared in the device's `AccessPoints`.
    AccessPointAdded {
        /// The device's path.
        device: String,
        /// The access point's path.
        path: String,
    },
    /// An access point left the device's `AccessPoints`.
    AccessPointRemoved {
        /// The device's path.
        device: String,
        /// The access point's path.
        path: String,
    },
    /// A property of the access point (strength, ...).
    AccessPoint(String),
    /// An active connection appeared (its path).
    ActiveConnectionAdded(String),
    /// An active connection vanished (its path).
    ActiveConnectionRemoved(String),
    /// A property of the active connection (its state, ...).
    ActiveConnection(String),
    /// A saved profile appeared (its settings are read).
    ConnectionAdded(String),
    /// A saved profile was deleted (its path).
    ConnectionRemoved(String),
    /// A saved profile's settings changed (`Updated`, read again) or one of
    /// its properties.
    Connection(String),
    /// A device entered `Failed` (`Device.StateChanged` with new state 120;
    /// the reason is its third argument).
    DeviceFailed {
        /// The device's path.
        device: String,
        /// The device's state reason.
        reason: DeviceStateReason,
    },
}

/// Scanning on a Wi-Fi device while the handle lives: `RequestScan({})` at
/// once and every [`SCAN_INTERVAL`]; a refused scan (NetworkManager
/// rate-limits them) is logged at debug level and not retried before the
/// next interval. Quickshell's `WifiDevice.scannerEnabled`. `!Send`.
#[must_use = "scanning stops when the handle is dropped"]
pub struct ScanHandle {
    device: String,
    inner: Weak<Inner>,
}

impl ScanHandle {
    /// The device scanned.
    pub fn device(&self) -> &str {
        &self.device
    }
}

impl Drop for ScanHandle {
    fn drop(&mut self) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let entry = {
            let mut scans = inner.scans.borrow_mut();
            let Some(entry) = scans.get_mut(&self.device) else {
                return;
            };
            entry.handles -= 1;
            if entry.handles == 0 {
                scans.remove(&self.device)
            } else {
                None
            }
        };
        // The timer stops when the entry is dropped, outside the borrow.
        drop(entry);
    }
}

/// NetworkManager. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct NetworkManager {
    inner: Rc<Inner>,
}

impl NetworkManager {
    /// Starts loading from `system` (NetworkManager on the system bus; tests
    /// pass a private bus). Fails only when the bus refuses the match rules.
    pub fn new(system: &Bus) -> Result<NetworkManager, Error> {
        Ok(NetworkManager {
            inner: Inner::start(system)?,
        })
    }

    /// Whether NetworkManager is on the bus and loaded.
    pub fn is_available(&self) -> bool {
        self.inner.is_available()
    }

    /// The manager's properties (defaults while unavailable).
    pub fn manager(&self) -> ManagerState {
        self.inner.manager_state()
    }

    /// Every device in `Devices` order (realized devices; `AllDevices` is
    /// not used).
    pub fn devices(&self) -> Vec<Device> {
        self.inner.devices()
    }

    /// One device.
    pub fn device(&self, path: &str) -> Option<Device> {
        self.inner.device(path)
    }

    /// The device of an interface name.
    pub fn device_by_interface(&self, interface: &str) -> Option<Device> {
        self.inner
            .devices()
            .into_iter()
            .find(|device| device.interface == interface)
    }

    /// The first Wi-Fi device (`Devices` order): the one the QML shell's
    /// tiles and panel use (`devices.find(d => d.type === Wifi)`).
    pub fn wifi_device(&self) -> Option<Device> {
        self.inner
            .devices()
            .into_iter()
            .find(|device| device.device_type == DeviceType::Wifi)
    }

    /// The first Ethernet device that is connected (the panel's and the
    /// Internet tile's `wired`).
    pub fn connected_wired_device(&self) -> Option<Device> {
        self.inner
            .devices()
            .into_iter()
            .find(|device| device.device_type == DeviceType::Ethernet && device.is_connected())
    }

    /// The access points of a Wi-Fi device (its `AccessPoints` order).
    pub fn access_points(&self, device: &str) -> Vec<AccessPoint> {
        self.inner.access_points(device)
    }

    /// One access point.
    pub fn access_point(&self, path: &str) -> Option<AccessPoint> {
        self.inner.access_point(path)
    }

    /// Every active connection (`ActiveConnections` order).
    pub fn active_connections(&self) -> Vec<ActiveConnection> {
        self.inner.active_connections()
    }

    /// One active connection.
    pub fn active_connection(&self, path: &str) -> Option<ActiveConnection> {
        self.inner.active_connection(path)
    }

    /// Every saved profile (`Settings.Connections` order).
    pub fn connections(&self) -> Vec<Connection> {
        self.inner.connections()
    }

    /// The saved profile with this uuid.
    pub fn connection_by_uuid(&self, uuid: &str) -> Option<Connection> {
        self.inner
            .connections()
            .into_iter()
            .find(|connection| connection.uuid() == uuid)
    }

    /// The saved profile at this path.
    pub fn connection(&self, path: &str) -> Option<Connection> {
        self.inner.connection(path)
    }

    /// The profiles as nmcli lists them (`nmcli -t -f
    /// NAME,UUID,TYPE,ACTIVE,STATE,TIMESTAMP connection show`, the QML
    /// shell's `Core/NmConnections.qml`): one row per saved profile, sorted
    /// as nmcli's default `--order active:name:path` (nmcli(1)): active
    /// profiles first, then by name (bytewise), then by path (the numbers
    /// after the last `/`, numerically). The system's nmcli, tried against a
    /// fake NetworkManager, ranks the `active` key in three levels: profiles
    /// whose active connection holds a default route (`Default` or
    /// `Default6`) first, other active profiles next, inactive ones last;
    /// this follows it.
    pub fn connection_summaries(&self) -> Vec<ConnectionSummary> {
        let actives = self.inner.active_connections();
        let mut rows: Vec<(u8, ConnectionSummary)> = self
            .inner
            .connections()
            .into_iter()
            .map(|connection| {
                let active = actives
                    .iter()
                    .find(|active| active.connection == connection.path);
                let rank = match active {
                    Some(active) if self.inner.holds_default_route(&active.path) => 2,
                    Some(_) => 1,
                    None => 0,
                };
                (
                    rank,
                    ConnectionSummary {
                        name: connection.id(),
                        uuid: connection.uuid(),
                        connection_type: connection.connection_type(),
                        active: active.is_some(),
                        state: active.map(|active| active.state).unwrap_or_default(),
                        timestamp: connection.settings.timestamp(),
                        path: connection.path,
                    },
                )
            })
            .collect();
        rows.sort_by(|(rank_a, a), (rank_b, b)| {
            rank_b
                .cmp(rank_a)
                .then_with(|| a.name.as_bytes().cmp(b.name.as_bytes()))
                .then_with(|| path_number(&a.path).cmp(&path_number(&b.path)))
                .then_with(|| a.path.cmp(&b.path))
        });
        rows.into_iter().map(|(_, row)| row).collect()
    }

    /// Sets `WirelessEnabled` (the Wi-Fi tile's switch).
    pub async fn set_wireless_enabled(&self, enabled: bool) -> Result<(), Error> {
        self.set_property(
            NM_PATH,
            IFACE_MANAGER,
            "WirelessEnabled",
            Value::from(enabled),
        )
        .await
    }

    /// `Enable(enabled)`: networking as a whole.
    pub async fn set_networking_enabled(&self, enabled: bool) -> Result<(), Error> {
        self.call(NM_PATH, IFACE_MANAGER, "Enable", &enabled)
            .await?;
        Ok(())
    }

    /// `CheckConnectivity()`: runs a check now and returns its result.
    pub async fn check_connectivity(&self) -> Result<Connectivity, Error> {
        let reply = self
            .call(NM_PATH, IFACE_MANAGER, "CheckConnectivity", &())
            .await?;
        let value: u32 = reply.body().deserialize()?;
        Ok(Connectivity::from_u32(value))
    }

    /// Scans on a Wi-Fi device while the handle lives (see [`ScanHandle`]).
    /// Errors: `NotFound` for an unknown device, `Unsupported` for a device
    /// that is not Wi-Fi.
    pub fn start_scanning(&self, device: &str) -> Result<ScanHandle, Error> {
        let known = self
            .inner
            .device(device)
            .ok_or_else(|| Error::NotFound(format!("device {device}")))?;
        if known.device_type != DeviceType::Wifi {
            return Err(Error::Unsupported(format!(
                "{} is not a Wi-Fi device",
                known.interface
            )));
        }
        {
            let mut scans = self.inner.scans.borrow_mut();
            match scans.get_mut(device) {
                Some(entry) => entry.handles += 1,
                None => {
                    let event_loop = EventLoop::current().ok_or(Error::Unavailable)?;
                    let weak = Rc::downgrade(&self.inner);
                    let path = device.to_owned();
                    let timer = Timer::new(&event_loop, move || {
                        if let Some(inner) = weak.upgrade() {
                            scan_in_background(NetworkManager { inner }, path.clone());
                        }
                    })
                    .map_err(|error| {
                        log::warn!("a scan timer could not be created: {error}");
                        Error::Unavailable
                    })?;
                    timer.start_repeating(SCAN_INTERVAL);
                    scans.insert(
                        device.to_owned(),
                        ScanEntry {
                            handles: 1,
                            _timer: timer,
                        },
                    );
                }
            }
        }
        scan_in_background(self.clone(), device.to_owned());
        Ok(ScanHandle {
            device: device.to_owned(),
            inner: Rc::downgrade(&self.inner),
        })
    }

    /// One `RequestScan({})` on a Wi-Fi device.
    pub async fn request_scan(&self, device: &str) -> Result<(), Error> {
        let known = self
            .inner
            .device(device)
            .ok_or_else(|| Error::NotFound(format!("device {device}")))?;
        if known.device_type != DeviceType::Wifi {
            return Err(Error::Unsupported(format!(
                "{} is not a Wi-Fi device",
                known.interface
            )));
        }
        let options: HashMap<&str, Value<'_>> = HashMap::new();
        self.call(device, IFACE_WIRELESS, "RequestScan", &options)
            .await?;
        Ok(())
    }

    /// `ActivateConnection(connection, device, specific_object)`; `device`
    /// and `specific_object` `None` send `/` (NetworkManager picks). Returns
    /// the active connection's path.
    pub async fn activate_connection(
        &self,
        connection: &str,
        device: Option<&str>,
        specific_object: Option<&str>,
    ) -> Result<String, Error> {
        let connection = object_path(connection)?;
        let device = optional_path(device)?;
        let specific_object = optional_path(specific_object)?;
        let reply = self
            .call(
                NM_PATH,
                IFACE_MANAGER,
                "ActivateConnection",
                &(&connection, &device, &specific_object),
            )
            .await?;
        let active: OwnedObjectPath = reply.body().deserialize()?;
        Ok(active.as_str().to_owned())
    }

    /// Activates the profile with this uuid (`nmcli connection up uuid
    /// <uuid>`: no device given). Errors: `NotFound`.
    pub async fn activate_by_uuid(&self, uuid: &str) -> Result<String, Error> {
        let profile = self.profile_by_uuid(uuid)?;
        self.activate_connection(&profile.path, None, None).await
    }

    /// `DeactivateConnection(active)`.
    pub async fn deactivate_connection(&self, active: &str) -> Result<(), Error> {
        let active = object_path(active)?;
        self.call(NM_PATH, IFACE_MANAGER, "DeactivateConnection", &active)
            .await?;
        Ok(())
    }

    /// Deactivates every active connection of the profile with this uuid
    /// (`nmcli connection down uuid <uuid>`). Errors: `NotFound` when no
    /// active connection has that uuid (nmcli fails the same way).
    pub async fn deactivate_by_uuid(&self, uuid: &str) -> Result<(), Error> {
        self.require_available()?;
        let active: Vec<String> = self
            .inner
            .active_connections()
            .into_iter()
            .filter(|active| active.uuid == uuid)
            .map(|active| active.path)
            .collect();
        if active.is_empty() {
            return Err(Error::NotFound(format!("no active connection of {uuid}")));
        }
        for path in active {
            self.deactivate_connection(&path).await?;
        }
        Ok(())
    }

    /// `Device.Disconnect()` (Quickshell's `NetworkDevice.disconnect`).
    pub async fn disconnect_device(&self, device: &str) -> Result<(), Error> {
        if self.inner.device(device).is_none() {
            return Err(Error::NotFound(format!("device {device}")));
        }
        self.call(device, IFACE_DEVICE, "Disconnect", &()).await?;
        Ok(())
    }

    /// `Settings.AddConnection(settings)`: a new saved profile; returns its
    /// path.
    pub async fn add_connection(&self, settings: &ConnectionSettings) -> Result<String, Error> {
        let reply = self
            .call(
                NM_SETTINGS_PATH,
                IFACE_SETTINGS,
                "AddConnection",
                &settings.map,
            )
            .await?;
        let path: OwnedObjectPath = reply.body().deserialize()?;
        Ok(path.as_str().to_owned())
    }

    /// `Settings.Connection.Update(settings)`: replaces the profile's
    /// settings (secrets included in `settings` are saved; secrets left out
    /// stay as they were, as NetworkManager documents for `Update`).
    pub async fn update_connection(
        &self,
        connection: &str,
        settings: &ConnectionSettings,
    ) -> Result<(), Error> {
        object_path(connection)?;
        self.call(connection, IFACE_PROFILE, "Update", &settings.map)
            .await?;
        Ok(())
    }

    /// `Settings.Connection.Delete()` (Quickshell's `forget`).
    pub async fn delete_connection(&self, connection: &str) -> Result<(), Error> {
        object_path(connection)?;
        self.call(connection, IFACE_PROFILE, "Delete", &()).await?;
        Ok(())
    }

    /// `Settings.Connection.GetSettings()` read again now (the cache is
    /// updated too).
    pub async fn connection_settings(&self, connection: &str) -> Result<ConnectionSettings, Error> {
        object_path(connection)?;
        let settings = read_settings(&self.inner.bus, connection).await?;
        self.inner.store_profile(connection, settings.clone(), true);
        Ok(settings)
    }

    /// `Settings.Connection.GetSecrets(setting)`: the profile's stored
    /// secrets of one setting (e.g. `802-11-wireless-security`).
    /// NetworkManager may ask for authorization through polkit. The result
    /// holds secrets: do not log it; drop it when done.
    pub async fn connection_secrets(
        &self,
        connection: &str,
        setting: &str,
    ) -> Result<ConnectionSettings, Error> {
        object_path(connection)?;
        let reply = self
            .call(connection, IFACE_PROFILE, "GetSecrets", &setting)
            .await?;
        let map: SettingsMap = reply.body().deserialize()?;
        Ok(ConnectionSettings::from_map(map))
    }

    /// Calls `callback` for every change, in order. The callback may call
    /// back into the service.
    pub fn subscribe(&self, callback: impl FnMut(&NetworkChange) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }
}

// ---- private helpers ----------------------------------------------------

impl NetworkManager {
    /// A method call on NetworkManager (`NetworkManager`'s own name).
    pub(crate) async fn call<B: Serialize + DynamicType>(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        body: &B,
    ) -> Result<zbus::Message, Error> {
        self.inner
            .bus
            .call(NM_BUS_NAME, path, interface, method, body)
            .await
            .map_err(map_error)
    }

    /// `org.freedesktop.DBus.Properties.Set`.
    async fn set_property(
        &self,
        path: &str,
        interface: &str,
        name: &str,
        value: Value<'_>,
    ) -> Result<(), Error> {
        self.inner
            .bus
            .call(
                NM_BUS_NAME,
                path,
                "org.freedesktop.DBus.Properties",
                "Set",
                &(interface, name, value),
            )
            .await
            .map_err(map_error)?;
        Ok(())
    }

    pub(crate) fn require_available(&self) -> Result<(), Error> {
        if self.inner.is_available() {
            Ok(())
        } else {
            Err(Error::Unavailable)
        }
    }

    /// The saved profile with this uuid, or `Unavailable`/`NotFound`.
    pub(crate) fn profile_by_uuid(&self, uuid: &str) -> Result<Connection, Error> {
        self.require_available()?;
        self.connection_by_uuid(uuid)
            .ok_or_else(|| Error::NotFound(format!("no profile with uuid {uuid}")))
    }
}

/// Requests one scan without waiting for it (errors are logged).
fn scan_in_background(manager: NetworkManager, device: String) {
    spawn_local(async move {
        if let Err(error) = manager.request_scan(&device).await {
            log::debug!("a Wi-Fi scan was not started: {error}");
        }
    })
    .detach();
}

/// NetworkManager is not on the bus: `Unavailable`; others as they are.
pub(crate) fn map_error(error: hypertk_dbus::Error) -> Error {
    if error.is_no_owner() {
        Error::Unavailable
    } else {
        Error::Dbus(error)
    }
}

/// A valid object path from text (`InvalidArgument` otherwise).
pub(crate) fn object_path(path: &str) -> Result<OwnedObjectPath, Error> {
    ObjectPath::try_from(path)
        .map(OwnedObjectPath::from)
        .map_err(|_| Error::InvalidArgument(format!("{path:?} is not an object path")))
}

/// `/` for `None`: NetworkManager's "pick one".
pub(crate) fn optional_path(path: Option<&str>) -> Result<OwnedObjectPath, Error> {
    object_path(path.unwrap_or("/"))
}

/// The number after the last `/` of a path (nmcli's path order), 0 when
/// there is none.
fn path_number(path: &str) -> u64 {
    path.rsplit('/')
        .next()
        .and_then(|tail| tail.parse().ok())
        .unwrap_or(0)
}
