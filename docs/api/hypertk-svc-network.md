# `hypertk-svc-network`: the binding contract (batch 4)

Version 0.0.1. Binding as `docs/API.md` section 2 says: implement exactly
the public items of `crates/svc-network/src` (listed in section 4); their
doc comments, each module's documentation included, are part of this
contract. Where something cannot work as written, implement the closest
working form, keep every dependant compiling (hyper-shell-rust too), and
report it under `contract_issues`.

## 1. What it is

NetworkManager over D-Bus for the shell: the manager's state and switches,
devices with their IPv4 addresses, Wi-Fi access points grouped into
networks, scans, saved connection profiles, active connections, connecting
to new and known Wi-Fi networks, the hotspot, VPN profiles, and a secret
agent that asks the user for Wi-Fi keys, the 802.1X password and VPN
secrets. It replaces every `nmcli` command line of the QML shell
(`Core/NmConnections.qml`, `Core/Hotspot.qml`, `Core/VpnConnections.qml`)
and what the QML reads from Quickshell's `Networking` (`Panel.qml`,
`LockStatusBar.qml`, `QuickSettingsModel.qml`, `TileDetails.qml`,
`WifiTile.qml`, `InternetTile.qml`, `HotspotTile.qml`/`HotspotDetails.qml`,
`VpnTile.qml`/`VpnDetails.qml`). The shell keeps `nmcli` only as the
fallback that PORT-MAP section 3 describes (no NetworkManager on the bus).

What the QML needs, and where it is here:

| QML | here |
|---|---|
| `Networking.wifiEnabled` (read, write) | `ManagerState::wireless_enabled`, `set_wireless_enabled` |
| `Networking.devices`, `device.type`, `.name`, `.connected` | `devices()`, `Device::{device_type, interface, is_connected}`, `wifi_device()`, `connected_wired_device()` |
| `wifiDevice.networks` (`name`, `signalStrength`, `security`, `known`, `connected`, `stateChanging`) | `wifi_networks(device)`, `WifiNetwork` |
| `network.connect()`, `connectWithPsk(psk)`, `disconnect()` | `connect_wifi(device, ssid, None / Some(psk))`, `disconnect_wifi` |
| `wifiDevice.scannerEnabled = true/false` | `start_scanning(device)` → `ScanHandle` (dropped = off) |
| `nmcli -t -f NAME,UUID,TYPE,ACTIVE,STATE,TIMESTAMP connection show` | `connection_summaries()` |
| `nmcli connection up/down uuid <uuid>` | `activate_by_uuid`, `deactivate_by_uuid`, `connect_vpn`, `disconnect_vpn` |
| `nmcli -t -f GENERAL.DEVICE,GENERAL.TYPE,WIFI-PROPERTIES.AP device show` | `HotspotState::{supported, device}` (`WirelessCapabilities & AP`) |
| `nmcli ... 802-11-wireless.mode ... connection show <uuids>` | `HotspotState::{profile, ssid}` |
| `nmcli connection add type wifi ... mode ap ipv4.method shared` + editor script | `configure_hotspot(ssid, password)` |
| `nmcli -s ... 802-11-wireless-security.psk connection show uuid <uuid>` | `hotspot_secrets()` |
| "Secrets a profile asks for come from a secret agent (the shell has none)" | `SecretAgent` |

Dependencies (as built): `hypertk-core`, `hypertk-dbus`, `zbus`, `serde`
(the `Serialize` bound of the method-call helper), `log`; dev: `hypertk-dbus`
(feature `testing`), `futures-lite`. The contract phase also listed `rustix`
and `async-io`, and `futures-lite` as a normal dependency; the library needs
none of them. `#![deny(unsafe_code)]`. No dependency on the `hypertk` crate.

**Threading and pattern** (batch 3's, `docs/api/hypertk-svc-system.md`
section 1): every object is `!Send`, constructed with a `&Bus` (the shell
passes `Bus::system().await?`, tests a private bus), loads on the loop's
local executor, keeps plain getters current, and reports through
`subscribe(callback) -> Subscription`. Use `hypertk-dbus` for everything it
offers: `ObjectManager` (NetworkManager exports every object under
`/org/freedesktop`), `NameWatch`, `SignalWatch`, `Served` and `Forwarder`
for the agent, `SenderGate` for its sender check, `Secret` for secrets.
Async methods return `crate::Error`. Callbacks follow `docs/API.md`
section 2 (clone callbacks out before calling; a callback may call back
into the service or drop it).

## 2. Ownership for the build phase

One agent, slug `svc-network`, owns every file of the crate except
`lib.rs` (final, written here), the manifest included. Private submodules go
into a module's own directory (`src/manager/cache.rs`, ...), declared from
that module's file. Stubs start with `#![allow(unused_variables,
dead_code)]`; the owner removes it.

| files | contents |
|---|---|
| `src/error.rs` | `Error` (final; `Display`, `From` impls done) |
| `src/types.rs` | NetworkManager's enums and flags, `WifiSecurity`, `ConnectionFailure` |
| `src/settings.rs` | `ConnectionSettings` (`a{sa{sv}}`), the profile builders, validators |
| `src/manager.rs` | `NetworkManager`: loading, snapshots, changes, the general methods, `ScanHandle` |
| `src/wifi.rs` | `WifiNetwork`, grouping, `connect_wifi`/`disconnect_wifi`/`forget_wifi` |
| `src/hotspot.rs` | `HotspotState`, `configure_hotspot`, `set_hotspot_enabled`, `hotspot_secrets` |
| `src/vpn.rs` | `VpnProfile`, `vpn_profiles`, `connect_vpn`, `disconnect_vpn` |
| `src/agent.rs` | `SecretAgent`, `SecretRequest` and their types |
| `tests/*.rs`, `tests/support/` | the tests of section 6 and the fake NetworkManager |

## 3. Interfaces and their sources

| what | bus, name, path | written from |
|---|---|---|
| manager | system, `org.freedesktop.NetworkManager`, `/org/freedesktop/NetworkManager`, interface `org.freedesktop.NetworkManager` | `/usr/share/dbus-1/interfaces/org.freedesktop.NetworkManager.xml` |
| object list | `org.freedesktop.DBus.ObjectManager` at `/org/freedesktop` | D-Bus Specification; NetworkManager exports its objects there |
| devices | `/org/freedesktop/NetworkManager/Devices/N`: `.Device`, `.Device.Wireless`, `.Device.Wired` | `org.freedesktop.NetworkManager.Device.xml`, `.Device.Wireless.xml`, `.Device.Wired.xml` |
| access points | `/org/freedesktop/NetworkManager/AccessPoint/N`: `.AccessPoint` | `org.freedesktop.NetworkManager.AccessPoint.xml` |
| active connections | `/org/freedesktop/NetworkManager/ActiveConnection/N`: `.Connection.Active`, `.VPN.Connection` | `org.freedesktop.NetworkManager.Connection.Active.xml`, `.VPN.Connection.xml` |
| IPv4 | `/org/freedesktop/NetworkManager/IP4Config/N`: `.IP4Config` (`AddressData`, `Gateway`) | `org.freedesktop.NetworkManager.IP4Config.xml` |
| profiles | `/org/freedesktop/NetworkManager/Settings` (`.Settings`), `/Settings/N` (`.Settings.Connection`) | `org.freedesktop.NetworkManager.Settings.xml`, `.Settings.Connection.xml` |
| setting keys and types | | `nm-settings-dbus(5)` (installed man page) |
| enum and flag values | | NetworkManager's D-Bus API reference ("Types"), named by the XMLs (`NMState`, `NMDeviceState`, `NM80211ApSecurityFlags`, ...); restated in `types.rs` as interface facts |
| secret agent | serves `org.freedesktop.NetworkManager.SecretAgent` at `/org/freedesktop/NetworkManager/SecretAgent`; calls `org.freedesktop.NetworkManager.AgentManager` at `/org/freedesktop/NetworkManager/AgentManager` | `org.freedesktop.NetworkManager.SecretAgent.xml`, `.AgentManager.xml`; flag values `NMSecretAgentGetSecretsFlags`, `NMSecretAgentCapabilities` and error names `NMSecretAgentError` of the API reference |
| behaviour the shell keeps | | the QML shell's `Core/NmConnections.qml`, `Core/Hotspot.qml`, `Core/VpnConnections.qml`, `Core/js/nmcliOutput.js` (P0's `hyper-shell-logic/src/core/nmcli_output.rs`), `Modules/Shade/TileDetails.qml`, `shadeLayout.js` (`sortNetworks`); `nmcli(1)` for the columns and the default order |
| Quickshell's `Networking` | | Quickshell 0.3.2's documentation and observed behaviour (LGPL: never translated): `WifiSecurityType`, `ConnectionFailReason`, network grouping by SSID |

No code of NetworkManager, libnm, nmcli or Quickshell is read.

## 4. Public items

The listing is generated from the stubs (bodies and private fields
removed); the stubs and their doc comments are authoritative.

```rust
// crates/svc-network/src/lib.rs
pub mod agent;
pub mod error;
pub mod hotspot;
pub mod manager;
pub mod settings;
pub mod types;
pub mod vpn;
pub mod wifi;
pub use hypertk_core::Subscription;
pub use hypertk_dbus::{Bus, Secret};
pub use agent::{ AgentCapabilities, AgentEvent, GetSecretsFlags, SecretAgent, SecretAgentOptions, SecretField, SecretKind, SecretRequest, };
pub use error::Error;
pub use hotspot::{HOTSPOT_CONNECTION_NAME, HotspotState};
pub use manager::{ AccessPoint, ActiveConnection, Connection, ConnectionSummary, Device, Ip4Address, ManagerState, NetworkChange, NetworkManager, ScanHandle, WifiDetails, };
pub use settings::{ConnectionSettings, SettingsMap};
pub use types::{ ActiveState, ApFlags, ApSecurityFlags, ConnectionFailure, Connectivity, DeviceState, DeviceStateReason, DeviceType, NmState, VpnState, WifiCapabilities, WifiMode, WifiSecurity, };
pub use vpn::{VPN_CONNECTION_TYPES, VpnProfile};
pub use wifi::WifiNetwork;

// crates/svc-network/src/error.rs
#[derive(Clone, Debug)]
pub enum Error {
    Dbus(hypertk_dbus::Error),
    Unavailable,
    InvalidArgument(String),
    NotFound(String),
    Unsupported(String),
    ActivationFailed(DeviceStateReason),
}

// crates/svc-network/src/types.rs
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum NmState {
    Unknown,
    Asleep,
    Disconnected,
    Disconnecting,
    Connecting,
    ConnectedLocal,
    ConnectedSite,
    ConnectedGlobal,
}
impl NmState {
    pub fn from_u32(value: u32) -> NmState;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Connectivity {
    Unknown,
    None,
    Portal,
    Limited,
    Full,
}
impl Connectivity {
    pub fn from_u32(value: u32) -> Connectivity;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeviceType {
    Ethernet,
    Wifi,
    Bluetooth,
    Modem,
    Bond,
    Vlan,
    Bridge,
    Generic,
    Tun,
    Veth,
    WireGuard,
    WifiP2p,
    Loopback,
    Other(u32),
}
impl DeviceType {
    pub fn from_u32(value: u32) -> DeviceType;
    pub fn to_u32(self) -> u32;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub enum DeviceState {
    Unknown,
    Unmanaged,
    Unavailable,
    Disconnected,
    Prepare,
    Config,
    NeedAuth,
    IpConfig,
    IpCheck,
    Secondaries,
    Activated,
    Deactivating,
    Failed,
}
impl DeviceState {
    pub fn from_u32(value: u32) -> DeviceState;
    pub fn is_connecting(self) -> bool;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct DeviceStateReason(pub u32);
impl DeviceStateReason {
    pub const NONE: DeviceStateReason = DeviceStateReason(0);
    pub const NO_SECRETS: DeviceStateReason = DeviceStateReason(7);
    pub const SUPPLICANT_DISCONNECT: DeviceStateReason = DeviceStateReason(8);
    pub const SUPPLICANT_CONFIG_FAILED: DeviceStateReason = DeviceStateReason(9);
    pub const SUPPLICANT_FAILED: DeviceStateReason = DeviceStateReason(10);
    pub const SUPPLICANT_TIMEOUT: DeviceStateReason = DeviceStateReason(11);
    pub const USER_REQUESTED: DeviceStateReason = DeviceStateReason(39);
    pub const SSID_NOT_FOUND: DeviceStateReason = DeviceStateReason(53);
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConnectionFailure {
    Unknown,
    NoSecrets,
    WifiClientDisconnected,
    WifiClientFailed,
    WifiAuthTimeout,
    WifiNetworkLost,
}
impl ConnectionFailure {
    pub fn from_reason(reason: DeviceStateReason) -> ConnectionFailure;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum ActiveState {
    Unknown,
    Activating,
    Activated,
    Deactivating,
    Deactivated,
}
impl ActiveState {
    pub fn from_u32(value: u32) -> ActiveState;
    pub fn nmcli_text(self) -> &'static str;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum VpnState {
    Unknown,
    Prepare,
    NeedAuth,
    Connect,
    IpConfigGet,
    Activated,
    Failed,
    Disconnected,
}
impl VpnState {
    pub fn from_u32(value: u32) -> VpnState;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum WifiMode {
    Unknown,
    Adhoc,
    Infrastructure,
    AccessPoint,
    Mesh,
}
impl WifiMode {
    pub fn from_u32(value: u32) -> WifiMode;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct ApFlags(pub u32);
impl ApFlags {
    pub const NONE: ApFlags = ApFlags(0);
    pub const PRIVACY: ApFlags = ApFlags(0x1);
    pub const WPS: ApFlags = ApFlags(0x2);
    pub const WPS_PBC: ApFlags = ApFlags(0x4);
    pub const WPS_PIN: ApFlags = ApFlags(0x8);
    pub const fn contains(self, other: ApFlags) -> bool;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct ApSecurityFlags(pub u32);
impl ApSecurityFlags {
    pub const NONE: ApSecurityFlags = ApSecurityFlags(0);
    pub const PAIR_WEP40: ApSecurityFlags = ApSecurityFlags(0x1);
    pub const PAIR_WEP104: ApSecurityFlags = ApSecurityFlags(0x2);
    pub const PAIR_TKIP: ApSecurityFlags = ApSecurityFlags(0x4);
    pub const PAIR_CCMP: ApSecurityFlags = ApSecurityFlags(0x8);
    pub const GROUP_WEP40: ApSecurityFlags = ApSecurityFlags(0x10);
    pub const GROUP_WEP104: ApSecurityFlags = ApSecurityFlags(0x20);
    pub const GROUP_TKIP: ApSecurityFlags = ApSecurityFlags(0x40);
    pub const GROUP_CCMP: ApSecurityFlags = ApSecurityFlags(0x80);
    pub const KEY_MGMT_PSK: ApSecurityFlags = ApSecurityFlags(0x100);
    pub const KEY_MGMT_802_1X: ApSecurityFlags = ApSecurityFlags(0x200);
    pub const KEY_MGMT_SAE: ApSecurityFlags = ApSecurityFlags(0x400);
    pub const KEY_MGMT_OWE: ApSecurityFlags = ApSecurityFlags(0x800);
    pub const KEY_MGMT_OWE_TM: ApSecurityFlags = ApSecurityFlags(0x1000);
    pub const KEY_MGMT_EAP_SUITE_B_192: ApSecurityFlags = ApSecurityFlags(0x2000);
    pub const fn contains(self, other: ApSecurityFlags) -> bool;
    pub const fn intersects(self, other: ApSecurityFlags) -> bool;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct WifiCapabilities(pub u32);
impl WifiCapabilities {
    pub const NONE: WifiCapabilities = WifiCapabilities(0);
    pub const CIPHER_WEP40: WifiCapabilities = WifiCapabilities(0x1);
    pub const CIPHER_WEP104: WifiCapabilities = WifiCapabilities(0x2);
    pub const CIPHER_TKIP: WifiCapabilities = WifiCapabilities(0x4);
    pub const CIPHER_CCMP: WifiCapabilities = WifiCapabilities(0x8);
    pub const WPA: WifiCapabilities = WifiCapabilities(0x10);
    pub const RSN: WifiCapabilities = WifiCapabilities(0x20);
    pub const AP: WifiCapabilities = WifiCapabilities(0x40);
    pub const ADHOC: WifiCapabilities = WifiCapabilities(0x80);
    pub const FREQ_VALID: WifiCapabilities = WifiCapabilities(0x100);
    pub const FREQ_2GHZ: WifiCapabilities = WifiCapabilities(0x200);
    pub const FREQ_5GHZ: WifiCapabilities = WifiCapabilities(0x400);
    pub const FREQ_6GHZ: WifiCapabilities = WifiCapabilities(0x800);
    pub const MESH: WifiCapabilities = WifiCapabilities(0x1000);
    pub const IBSS_RSN: WifiCapabilities = WifiCapabilities(0x2000);
    pub const fn contains(self, other: WifiCapabilities) -> bool;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WifiSecurity {
    Wpa3SuiteB192,
    Sae,
    Wpa2Eap,
    Wpa2Psk,
    WpaEap,
    WpaPsk,
    StaticWep,
    DynamicWep,
    Leap,
    Owe,
    Open,
    Unknown,
}
impl WifiSecurity {
    pub fn from_access_point(flags: ApFlags, wpa: ApSecurityFlags, rsn: ApSecurityFlags) -> WifiSecurity;
    pub fn from_settings(settings: &crate::settings::ConnectionSettings) -> WifiSecurity;
    pub fn needs_password(self) -> bool;
    pub fn is_enterprise(self) -> bool;
}

// crates/svc-network/src/settings.rs
pub type SettingsMap = BTreeMap<String, BTreeMap<String, OwnedValue>>;
#[derive(Clone, Default)]          // PartialEq compares `map` only (see "Secrets in memory")
pub struct ConnectionSettings {
    pub map: SettingsMap,
    /* private: the buffers of the secrets set with `set_secret` */
}
impl ConnectionSettings {
    pub fn from_map(map: SettingsMap) -> ConnectionSettings;
    pub fn get(&self, setting: &str, key: &str) -> Option<&OwnedValue>;
    pub fn get_str(&self, setting: &str, key: &str) -> Option<String>;
    pub fn get_secret(&self, setting: &str, key: &str) -> Option<Secret>;
    pub fn get_bool(&self, setting: &str, key: &str) -> Option<bool>;
    pub fn get_u64(&self, setting: &str, key: &str) -> Option<u64>;
    pub fn get_bytes(&self, setting: &str, key: &str) -> Option<Vec<u8>>;
    pub fn get_strings(&self, setting: &str, key: &str) -> Option<Vec<String>>;
    pub fn set(&mut self, setting: &str, key: &str, value: OwnedValue);
    pub fn set_secret(&mut self, setting: &str, key: &str, secret: &Secret);
    pub fn clear_secrets(&mut self);
    pub fn remove(&mut self, setting: &str, key: &str);
    pub fn id(&self) -> Option<String>;
    pub fn uuid(&self) -> Option<String>;
    pub fn connection_type(&self) -> Option<String>;
    pub fn interface_name(&self) -> Option<String>;
    pub fn autoconnect(&self) -> bool;
    pub fn timestamp(&self) -> u64;
    pub fn ssid(&self) -> Option<Vec<u8>>;
    pub fn wifi_mode(&self) -> Option<String>;
    pub fn key_mgmt(&self) -> Option<String>;
    pub fn vpn_service_type(&self) -> Option<String>;
    pub fn wifi_station(ssid: &[u8], security: crate::types::WifiSecurity, secret: Option<&Secret>) -> Result<ConnectionSettings, Error>;
    pub fn hotspot(interface: &str, ssid: &str, password: &Secret) -> Result<ConnectionSettings, Error>;
}
pub fn validate_ssid(ssid: &[u8]) -> Result<(), Error>;
pub fn validate_wpa_passphrase(passphrase: &str) -> Result<(), Error>;
pub fn validate_hotspot_password(password: &str) -> Result<(), Error>;
pub const SECRET_KEYS: &[&str] = &[ "psk", "wep-key0", "wep-key1", "wep-key2", "wep-key3", "leap-password", "password", "private-key-password", "phase2-private-key-password", "pin", "private-key", "preshared-key", "secrets", ];

// crates/svc-network/src/manager.rs
pub const NM_BUS_NAME: &str = "org.freedesktop.NetworkManager";
pub const NM_PATH: &str = "/org/freedesktop/NetworkManager";
pub const NM_OBJECT_MANAGER_PATH: &str = "/org/freedesktop";
pub const NM_SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
pub const SCAN_INTERVAL: Duration = Duration::from_secs(10);
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ManagerState {
    pub state: NmState,
    pub connectivity: Connectivity,
    pub networking_enabled: bool,
    pub wireless_enabled: bool,
    pub wireless_hardware_enabled: bool,
    pub primary_connection: Option<String>,
    pub primary_connection_type: String,
    pub activating_connection: Option<String>,
    pub version: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Ip4Address {
    pub address: Ipv4Addr,
    pub prefix: u32,
}
#[derive(Clone, Debug, PartialEq, Default)]
pub struct WifiDetails {
    pub mode: WifiMode,
    pub capabilities: WifiCapabilities,
    pub access_points: Vec<String>,
    pub active_access_point: Option<String>,
    pub bitrate: u32,
    pub last_scan: Option<i64>,
    pub permanent_hw_address: String,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub path: String,
    pub interface: String,
    pub ip_interface: String,
    pub device_type: DeviceType,
    pub state: DeviceState,
    pub state_reason: DeviceStateReason,
    pub active_connection: Option<String>,
    pub ip4_addresses: Vec<Ip4Address>,
    pub ip4_gateway: String,
    pub hw_address: String,
    pub driver: String,
    pub managed: bool,
    pub autoconnect: bool,
    pub real: bool,
    pub available_connections: Vec<String>,
    pub wifi: Option<WifiDetails>,
    pub wired_speed: Option<u32>,
}
impl Device {
    pub fn is_connected(&self) -> bool;
    pub fn can_be_access_point(&self) -> bool;
}
#[derive(Clone, Debug, PartialEq)]
pub struct AccessPoint {
    pub path: String,
    pub device: String,
    pub ssid: Vec<u8>,
    pub strength: u8,
    pub frequency: u32,
    pub bssid: String,
    pub flags: ApFlags,
    pub wpa_flags: ApSecurityFlags,
    pub rsn_flags: ApSecurityFlags,
    pub mode: WifiMode,
    pub max_bitrate: u32,
    pub last_seen: i32,
}
impl AccessPoint {
    pub fn ssid_text(&self) -> String;
    pub fn security(&self) -> WifiSecurity;
    pub fn signal_strength(&self) -> f64;
}
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveConnection {
    pub path: String,
    pub connection: String,
    pub id: String,
    pub uuid: String,
    pub connection_type: String,
    pub state: ActiveState,
    pub state_flags: u32,
    pub devices: Vec<String>,
    pub specific_object: Option<String>,
    pub vpn: bool,
    pub vpn_state: Option<VpnState>,
    pub default4: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Connection {
    pub path: String,
    pub settings: ConnectionSettings,
    pub unsaved: bool,
    pub flags: u32,
    pub filename: String,
}
impl Connection {
    pub fn id(&self) -> String;
    pub fn uuid(&self) -> String;
    pub fn connection_type(&self) -> String;
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionSummary {
    pub name: String,
    pub uuid: String,
    pub connection_type: String,
    pub active: bool,
    pub state: ActiveState,
    pub timestamp: u64,
    pub path: String,
}
#[derive(Clone, Debug, PartialEq)]
pub enum NetworkChange {
    Available(bool),
    Manager,
    DeviceAdded(String),
    DeviceRemoved(String),
    Device(String),
    AccessPointAdded {
        device: String,
        path: String,
        },
    AccessPointRemoved {
        device: String,
        path: String,
        },
    AccessPoint(String),
    ActiveConnectionAdded(String),
    ActiveConnectionRemoved(String),
    ActiveConnection(String),
    ConnectionAdded(String),
    ConnectionRemoved(String),
    Connection(String),
    DeviceFailed {
        device: String,
        reason: DeviceStateReason,
        },
}
pub struct ScanHandle { /* private */ }
impl ScanHandle {
    pub fn device(&self) -> &str;
}
#[derive(Clone)]
pub struct NetworkManager { /* private */ }
impl NetworkManager {
    pub fn new(system: &Bus) -> Result<NetworkManager, Error>;
    pub fn is_available(&self) -> bool;
    pub fn manager(&self) -> ManagerState;
    pub fn devices(&self) -> Vec<Device>;
    pub fn device(&self, path: &str) -> Option<Device>;
    pub fn device_by_interface(&self, interface: &str) -> Option<Device>;
    pub fn wifi_device(&self) -> Option<Device>;
    pub fn connected_wired_device(&self) -> Option<Device>;
    pub fn access_points(&self, device: &str) -> Vec<AccessPoint>;
    pub fn access_point(&self, path: &str) -> Option<AccessPoint>;
    pub fn active_connections(&self) -> Vec<ActiveConnection>;
    pub fn active_connection(&self, path: &str) -> Option<ActiveConnection>;
    pub fn connections(&self) -> Vec<Connection>;
    pub fn connection_by_uuid(&self, uuid: &str) -> Option<Connection>;
    pub fn connection(&self, path: &str) -> Option<Connection>;
    pub fn connection_summaries(&self) -> Vec<ConnectionSummary>;
    pub async fn set_wireless_enabled(&self, enabled: bool) -> Result<(), Error>;
    pub async fn set_networking_enabled(&self, enabled: bool) -> Result<(), Error>;
    pub async fn check_connectivity(&self) -> Result<Connectivity, Error>;
    pub fn start_scanning(&self, device: &str) -> Result<ScanHandle, Error>;
    pub async fn request_scan(&self, device: &str) -> Result<(), Error>;
    pub async fn activate_connection(&self, connection: &str, device: Option<&str>, specific_object: Option<&str>) -> Result<String, Error>;
    pub async fn activate_by_uuid(&self, uuid: &str) -> Result<String, Error>;
    pub async fn deactivate_connection(&self, active: &str) -> Result<(), Error>;
    pub async fn deactivate_by_uuid(&self, uuid: &str) -> Result<(), Error>;
    pub async fn disconnect_device(&self, device: &str) -> Result<(), Error>;
    pub async fn add_connection(&self, settings: &ConnectionSettings) -> Result<String, Error>;
    pub async fn update_connection(&self, connection: &str, settings: &ConnectionSettings) -> Result<(), Error>;
    pub async fn delete_connection(&self, connection: &str) -> Result<(), Error>;
    pub async fn connection_settings(&self, connection: &str) -> Result<ConnectionSettings, Error>;
    pub async fn connection_secrets(&self, connection: &str, setting: &str) -> Result<ConnectionSettings, Error>;
    pub fn subscribe(&self, callback: impl FnMut(&NetworkChange) + 'static) -> Subscription;
}

// crates/svc-network/src/wifi.rs
#[derive(Clone, Debug, PartialEq)]
pub struct WifiNetwork {
    pub device: String,
    pub ssid: Vec<u8>,
    pub name: String,
    pub access_points: Vec<String>,
    pub strength: f64,
    pub security: WifiSecurity,
    pub known: bool,
    pub profiles: Vec<String>,
    pub connected: bool,
    pub state_changing: bool,
}
impl NetworkManager {
    pub fn wifi_networks(&self, device: &str) -> Vec<WifiNetwork>;
    pub fn connected_wifi_network(&self, device: &str) -> Option<WifiNetwork>;
    pub async fn connect_wifi(&self, device: &str, ssid: &[u8], secret: Option<&Secret>) -> Result<String, Error>;
    pub async fn disconnect_wifi(&self, device: &str, ssid: &[u8]) -> Result<(), Error>;
    pub async fn forget_wifi(&self, device: &str, ssid: &[u8]) -> Result<(), Error>;
}

// crates/svc-network/src/hotspot.rs
pub const HOTSPOT_CONNECTION_NAME: &str = "Hotspot";
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct HotspotState {
    pub supported: bool,
    pub device: String,
    pub profile: Option<String>,
    pub ssid: String,
    pub enabled: bool,
    pub activating: bool,
}
impl NetworkManager {
    pub fn hotspot(&self) -> HotspotState;
    pub async fn configure_hotspot(&self, ssid: &str, password: &Secret) -> Result<String, Error>;
    pub async fn set_hotspot_enabled(&self, enabled: bool) -> Result<(), Error>;
    pub async fn hotspot_secrets(&self) -> Result<Option<(String, Secret)>, Error>;
}

// crates/svc-network/src/vpn.rs
pub const VPN_CONNECTION_TYPES: &[&str] = &["vpn", "wireguard"];
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VpnProfile {
    pub name: String,
    pub uuid: String,
    pub connection_type: String,
    pub service_type: String,
    pub active_connection: Option<String>,
    pub state: ActiveState,
    pub vpn_state: Option<VpnState>,
    pub timestamp: u64,
}
impl VpnProfile {
    pub fn is_active(&self) -> bool;
    pub fn is_activating(&self) -> bool;
}
impl NetworkManager {
    pub fn vpn_profiles(&self) -> Vec<VpnProfile>;
    pub async fn connect_vpn(&self, uuid: &str) -> Result<String, Error>;
    pub async fn disconnect_vpn(&self, uuid: &str) -> Result<(), Error>;
}

// crates/svc-network/src/agent.rs
pub const SECRET_AGENT_PATH: &str = "/org/freedesktop/NetworkManager/SecretAgent";
pub const AGENT_MANAGER_PATH: &str = "/org/freedesktop/NetworkManager/AgentManager";
pub const ERROR_USER_CANCELED: &str = "org.freedesktop.NetworkManager.SecretAgent.UserCanceled";
pub const ERROR_AGENT_CANCELED: &str = "org.freedesktop.NetworkManager.SecretAgent.AgentCanceled";
pub const ERROR_NO_SECRETS: &str = "org.freedesktop.NetworkManager.SecretAgent.NoSecrets";
pub const ERROR_INVALID_CONNECTION: &str = "org.freedesktop.NetworkManager.SecretAgent.InvalidConnection";
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct GetSecretsFlags(pub u32);
impl GetSecretsFlags {
    pub const NONE: GetSecretsFlags = GetSecretsFlags(0);
    pub const ALLOW_INTERACTION: GetSecretsFlags = GetSecretsFlags(0x1);
    pub const REQUEST_NEW: GetSecretsFlags = GetSecretsFlags(0x2);
    pub const USER_REQUESTED: GetSecretsFlags = GetSecretsFlags(0x4);
    pub const WPS_PBC_ACTIVE: GetSecretsFlags = GetSecretsFlags(0x8);
    pub const NO_ERRORS: GetSecretsFlags = GetSecretsFlags(0x4000_0000);
    pub const ONLY_SYSTEM: GetSecretsFlags = GetSecretsFlags(0x8000_0000);
    pub const fn contains(self, other: GetSecretsFlags) -> bool;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct AgentCapabilities(pub u32);
impl AgentCapabilities {
    pub const NONE: AgentCapabilities = AgentCapabilities(0);
    pub const VPN_HINTS: AgentCapabilities = AgentCapabilities(0x1);
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretAgentOptions {
    pub identifier: String,
    pub capabilities: AgentCapabilities,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretKind {
    WifiPsk { ssid: String },
    WifiWep { ssid: String, index: u32 },
    WifiLeap { ssid: String },
    Enterprise { ssid: Option<String> },
    Vpn {
        service_type: String,
        messages: Vec<String>,
        },
    WireGuard,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretField {
    pub key: String,
    pub is_secret: bool,
    pub value: Option<String>,
}
pub struct SecretRequest { /* private */ }
impl SecretRequest {
    pub fn connection_path(&self) -> &str;
    pub fn connection(&self) -> &ConnectionSettings;
    pub fn connection_id(&self) -> String;
    pub fn setting_name(&self) -> &str;
    pub fn hints(&self) -> &[String];
    pub fn flags(&self) -> GetSecretsFlags;
    pub fn is_retry(&self) -> bool;
    pub fn kind(&self) -> &SecretKind;
    pub fn fields(&self) -> &[SecretField];
    pub fn respond(self, values: Vec<(String, Secret)>);
    pub fn cancel(self);
    pub fn is_canceled(&self) -> bool;
    pub fn on_cancel(&self, callback: impl FnOnce() + 'static);
}
#[derive(Clone, Debug, PartialEq)]
pub enum AgentEvent {
    Registered(String),
    Unregistered,
    RegistrationFailed(String),
}
pub struct SecretAgent { /* private */ }
impl SecretAgent {
    pub async fn register(system: &Bus, options: SecretAgentOptions, prompt: impl FnMut(SecretRequest) + 'static) -> Result<SecretAgent, Error>;
    pub fn is_registered(&self) -> bool;
    pub fn subscribe(&self, callback: impl FnMut(&AgentEvent) + 'static) -> Subscription;
}
```

From `hypertk-dbus` (added in batch 4, implemented and tested in the
contract phase, re-exported by this crate where used):

```rust
// crates/dbus/src/secret.rs
pub struct Secret;                                       // Send + Sync, not Clone; zeroed on drop
impl Secret {
    pub fn new(text: String) -> Secret;                  // takes the String's buffer
    pub fn copy_from(text: &str) -> Secret;
    pub fn empty() -> Secret;
    pub fn expose(&self) -> &str;
    pub fn len(&self) -> usize;
    pub fn is_empty(&self) -> bool;
    pub fn clear(&mut self);
}
// Debug and Display print "Secret(..)"; From<String>; Default.

// crates/dbus/src/sender.rs
pub const ACCESS_DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";
#[derive(Clone, Debug, Default)] pub struct SenderGate; // Send + Sync
impl SenderGate {
    pub fn follow(watch: &NameWatch) -> (SenderGate, Subscription);
    pub fn fixed(owner: Option<String>) -> SenderGate;
    pub fn set_owner(&self, owner: Option<String>);
    pub fn owner(&self) -> Option<String>;
    pub fn allows(&self, sender: Option<&str>) -> bool;
    pub fn check(&self, header: &zbus::message::Header<'_>) -> Result<(), zbus::fdo::Error>;
}
```

## 5. Semantics beyond the doc comments

- **One cache, one source of truth.** Everything comes from one
  `hypertk_dbus::ObjectManager` on `org.freedesktop.NetworkManager` at
  `/org/freedesktop` plus `GetSettings` per profile. Snapshots are built
  from the cache when a getter is called (or cached and invalidated on
  change: the builder's choice). A `NetworkChange` is emitted after the
  cache holds the new value. Lists keep the order of the properties that
  list them (`Devices`, `AccessPoints`, `ActiveConnections`,
  `Settings.Connections`); objects the manager knows before the listing
  property names them are not shown.
- **Paths `/`.** Object path properties that are `/` mean "none" and map
  to `None`.
- **Access point ownership.** An access point belongs to the device whose
  `Device.Wireless.AccessPoints` lists it; an access point listed by no
  device is not shown.
- **Activation results.** Methods return when NetworkManager answered.
  Failures after that come as `NetworkChange::DeviceFailed` (from
  `Device.StateChanged` with new state 120) and through the active
  connection's state; `ConnectionFailure::from_reason` gives the shell's
  categories. `DeviceFailed` is emitted when the `StateChanged` signal is
  read, which can be before the `State` property change reaches the cache
  (the reason is in the event). There is no automatic deletion of a new
  profile whose first activation failed.
- **`connect_wifi` decisions** (`wifi.rs` docs): known network → the
  profile with the latest `connection.timestamp` (ties: the first in
  `Settings.Connections` order); with a secret, `Update` first (the full
  settings from `GetSettings` with the key added: `psk` for WPA/SAE,
  `wep-key0` and `wep-key-type` for WEP, after
  `ConnectionSettings::wifi_station`'s rules and checks), then
  `ActivateConnection(profile, device, best access point)`. New network →
  `AddAndActivateConnection(wifi_station(...), device, best access point)`.
  Enterprise networks are connected only through a known profile.
- **Hotspot restarts** (`hotspot.rs` docs): `configure_hotspot` activates
  the profile again when `enabled` or `activating` was true before the
  update, on the access point device (`ActivateConnection(profile,
  device, "/")`).
- **Scan handles.** `RequestScan({})` at once; then every
  `SCAN_INTERVAL` (a `hypertk_core::Timer`) while the handle lives. Errors
  are logged at debug level. Several handles for one device share one
  timer (a scan per interval, not per handle).
- **Secret agent** (`agent.rs` docs): the interface object is `Send +
  Sync` (zbus), keeps a `SenderGate` copy and a `Forwarder`; requests are
  handled on the main thread in arrival order; one pending request per
  (connection path, setting name): a second `GetSecrets` for the same pair
  cancels the first one's prompt (`on_cancel`, reply `AgentCanceled`). The
  prompt callback is called from the forwarder's handler, never while a
  borrow of the agent's state is held. Secrets go from the `Secret`s into
  the reply's `zvariant` values and nowhere else; nothing secret is
  logged, and `SecretRequest`'s `Debug` shows no values.
- **Secrets in memory.** `Secret` is zeroed on drop; a D-Bus string
  variant (`OwnedValue`) is not: `zvariant` keeps its text in an `Arc<str>`
  it never lets anyone overwrite, and `zbus` copies every message into its
  own buffers. What the crate can wipe it wipes, and the rest is named:
  - *Wiped.* A secret put into settings with `set_secret`, or by the
    builders (`wifi_station`, `hotspot`, `configure_hotspot`,
    `connect_wifi`'s update of a known profile), is a variant whose buffer
    the settings share with a private guard (`zvariant` takes an `Arc<str>`
    without copying it). The last copy of the settings (clones share the
    buffer) overwrites it when it is dropped, or at once, as far as nothing
    shares it, with `clear_secrets`, which also removes the values of every
    secret key. The agent's reply is built the same way (`respond`: one
    buffer per answered field, also for the `a{ss}` of `vpn`); the agent
    keeps the guards and sweeps them (up to 40 times, 25 ms apart) until
    zbus has encoded and sent the reply, then overwrites the buffers; what
    is still shared after that is overwritten by the next answer's sweep
    or when the agent is dropped.
  - *Read.* Secrets are read with `get_secret` (a `Secret`), never with
    `get_str` (a plain `String` that nothing clears; its documentation says
    so). `hotspot_secrets` reads the passphrase that way.
  - *Not reachable.* The strings `zbus` decodes from a reply (the settings
    `connection_secrets` returns, the `GetSecrets` arguments the agent
    receives), the message buffers of `zbus` and the bus daemon, and a
    value put in with `set`. `connection_secrets`' result is to be kept
    only as long as needed; `clear_secrets` removes its secret values.
  - `ConnectionSettings` therefore has one private field next to `map`
    (the guards) and implements `PartialEq` by hand (`map` only); `map`
    stays public and mutable, and a map moved out of the settings loses
    the wipe.
- **First registration event.** When NetworkManager is on the bus,
  `SecretAgent::register` has registered when it returns (`is_registered`);
  that first `AgentEvent::Registered` is emitted on the loop's next turn, so
  a subscriber added right after the call receives it. `register` waits (at
  most 5 s) for the bus's first answer about the owner of NetworkManager's
  name, so that "is NetworkManager there" is known when it returns. When
  NetworkManager leaves the bus, pending requests are cancelled
  (`AgentCanceled`, their `on_cancel` callbacks run).
- **`connect_wifi` without a secret** for a secured, unknown network adds the
  profile with `key-mgmt` only (the `connect_wifi` docs: NetworkManager asks
  the agent); `ConnectionSettings::wifi_station` itself stays strict, as its
  docs say.
- **Errors.** NetworkManager's error replies stay `Error::Dbus` with their
  D-Bus names (`org.freedesktop.NetworkManager.UnknownConnection`, ...);
  `Error::NotFound` only for objects the service does not know itself.

## 6. Tests and where their expectations come from

All D-Bus tests run against **a fake NetworkManager** on a private bus
standing in for the system bus (`hypertk_dbus::testing::PrivateBus`; no
test touches the real system bus, NetworkManager or the machine's
network). The fake (`tests/support/fake_nm.rs`) is a zbus blocking
connection that owns `org.freedesktop.NetworkManager` and serves, written
from the interface XMLs (names, signatures, property types) and
`nm-settings-dbus(5)`: `zbus::fdo::ObjectManager` at `/org/freedesktop`
(so `InterfacesAdded`/`Removed` come from zbus), the manager, two devices,
access points, IPv4 configs, the settings object and profiles, active
connections and the AgentManager, recording every call it gets (arguments
included) for the tests to compare. The code under test runs on an
`EventLoop` in the test thread; every wait is bounded (20 s).

Fixture (the fake's initial state):

| object | values |
|---|---|
| manager | `State` 70, `Connectivity` 4, `NetworkingEnabled` true, `WirelessEnabled` true, `WirelessHardwareEnabled` true, `Devices` [D1, D2], `ActiveConnections` [A1, A2], `PrimaryConnection` A2, `PrimaryConnectionType` `802-3-ethernet`, `Version` `1.54.0` |
| D1 `/Devices/1` | `eth0`, `DeviceType` 1, `State` 100, `Device.Wired.Speed` 1000, `ActiveConnection` A2 |
| D2 `/Devices/2` | `wlan0`, `DeviceType` 2, `State` 100, `Ip4Config` I1, `ActiveConnection` A1, `Device.Wireless`: `WirelessCapabilities` 0x7ff (includes `AP` 0x40), `Mode` 2, `AccessPoints` [P1..P8], `ActiveAccessPoint` P1 |
| I1 | `AddressData` [{`address` "192.168.1.23", `prefix` 24}], `Gateway` "192.168.1.1" |
| P1 | `Ssid` "Home", `Strength` 80, `Flags` 1, `RsnFlags` 0x188 (PAIR_CCMP, GROUP_CCMP, KEY_MGMT_PSK), BSSID `00:11:22:33:44:01` |
| P2 | `Ssid` "Home", `Strength` 40, same flags, BSSID `...:02` |
| P3 | `Ssid` "Café ☕" (UTF-8 bytes), `Strength` 60, no flags |
| P4 | `Ssid` empty (hidden), `Strength` 90 |
| P5 | `Ssid` "Old", `Flags` 1, no WPA/RSN flags |
| P6 | `Ssid` "Corp", `Flags` 1, `RsnFlags` 0x288 (KEY_MGMT_802_1X) |
| P7 | `Ssid` "New3", `Flags` 1, `RsnFlags` 0x488 (KEY_MGMT_SAE) |
| P8 | `Ssid` "Free", `RsnFlags` 0x888 (KEY_MGMT_OWE) |
| S1 `/Settings/1` | `connection`: id "Home", uuid `…-0001`, type `802-11-wireless`, timestamp 1700000000; `802-11-wireless.ssid` "Home"; `802-11-wireless-security.key-mgmt` `wpa-psk` |
| S2 | "Wired connection 1", type `802-3-ethernet`, timestamp 1700000050 |
| S3 | "Work VPN", type `vpn`, `vpn.service-type` `org.freedesktop.NetworkManager.openvpn`, timestamp 1700000100 |
| S4 | "wg0", type `wireguard`, timestamp 1700000200 |
| S5 | "Hotspot", type `802-11-wireless`, `802-11-wireless.mode` `ap`, ssid "Hotspot_1234", key-mgmt `wpa-psk`; `GetSecrets("802-11-wireless-security")` → `psk` "secretpass" |
| A1 | `Connection` S1, `Uuid` of S1, `Type` `802-11-wireless`, `State` 2, `Devices` [D2], `SpecificObject` P1 |
| A2 | `Connection` S2, `State` 2, `Devices` [D1], `Default` true |

Expectations (sources in brackets):

- **Loading** [XMLs, enum values of the API reference]: `manager()` →
  `ConnectedGlobal`, `Full`, the booleans, `primary_connection` A2;
  `devices()` [D1, D2]; `wifi_device()` D2; `connected_wired_device()` D1
  (`is_connected` = state 100); D2's `ip4_addresses` [192.168.1.23/24],
  `ip4_gateway` "192.168.1.1"; D1's `wired_speed` 1000; `is_available`
  true and `Available(true)` once.
- **Security** [the `WifiSecurity` rule; the flag values]: P1/P2
  `Wpa2Psk`, P3 `Open`, P5 `StaticWep`, P6 `Wpa2Eap`, P7 `Sae`, P8 `Owe`;
  unit tests cover the rule's whole precedence table (WPA-only PSK →
  `WpaPsk`, WPA-only 802.1X → `WpaEap`, SUITE_B_192 first, PSK+SAE →
  `Wpa2Psk`, OWE_TM → `Owe`) and `from_settings` for each `key-mgmt` of
  `nm-settings-dbus(5)`.
- **Networks** [the `wifi.rs` grouping; TileDetails/QML semantics]:
  `wifi_networks(D2)`: "Home" (access points [P1, P2], strength 0.8,
  `known` true with profiles [S1's uuid], `connected` true), "Café ☕"
  (open, strength 0.6, not known), "Old", "Corp", "New3", "Free"; P4 (empty
  SSID) left out; in the order of the best access point's position in
  `AccessPoints` (the `wifi.rs` docs).
- **Summaries** [nmcli(1): columns `NAME,UUID,TYPE,ACTIVE,STATE,TIMESTAMP`,
  `--order active:name:path`; and the system's own nmcli, tried against the
  fake]: the default order is the default `--order active:name:path`, and
  the system's nmcli ranks the `active` key in three levels (found by
  running it against the fake with `Default`/`Default6` set and cleared):
  profiles whose active connection holds a default route (`Default` or
  `Default6`) first, other active profiles next, inactive ones last; inside
  a level by name (bytewise), then by path (numeric tail). The fixture's A2
  holds the default route, so the rows come as "Wired connection 1", "Home",
  then "Hotspot", "Work VPN", "wg0" (bytewise: `H` < `W` < `w`). (The
  contract phase wrote "Home" first: that does not match nmcli.) Home: type
  `802-11-wireless`, active, state `Activated` (`nmcli_text` "activated"),
  timestamp 1700000000; inactive rows state `Unknown` (`""`). Cross-check
  with the system's own tool: when `nmcli` is installed, the test runs `nmcli
  -t -f NAME,UUID,TYPE,ACTIVE,STATE,TIMESTAMP connection show` with
  `env_clear` and `DBUS_SYSTEM_BUS_ADDRESS` of the fake's bus; if it exits 0
  its parsed rows (terse format, `\:` and `\\` escapes) equal the summaries
  in order (it does here); if it cannot use the fake the test prints
  "skipped".
- **Changes**: `PropertiesChanged` of P2's `Strength` → `AccessPoint(P2)`
  and the new value; `Device.StateChanged(120, 50, 7)` on D2 →
  `DeviceFailed { reason: 7 }` and `ConnectionFailure::NoSecrets`; a new
  profile (`NewConnection` + object added) → `GetSettings` read, then
  `ConnectionAdded`; `Updated` on S1 → `GetSettings` again, then
  `Connection(S1)`; the fake releasing its name → `Available(false)` and
  empty lists; taking it again → reload, `Available(true)`.
- **Methods** [XML signatures; nmcli(1) for `up`/`down`]:
  `set_wireless_enabled(false)` → the fake's `WirelessEnabled` set through
  `org.freedesktop.DBus.Properties.Set`; `set_networking_enabled(false)` →
  `Enable(false)`; `activate_by_uuid(S3)` → `ActivateConnection(S3, "/",
  "/")`; `deactivate_by_uuid(S1)` → `DeactivateConnection(A1)`, for S4
  (inactive) → `NotFound`; `disconnect_device(D2)` → `Disconnect`;
  `add_connection`, `update_connection`, `delete_connection`,
  `connection_secrets` reach `AddConnection`, `Update`, `Delete`,
  `GetSecrets` with the given values; `start_scanning(D2)` → one
  `RequestScan({})` at once and none after the handle is dropped (checked
  over 300 ms); `start_scanning(D1)` → `Unsupported`.
- **Connecting** [`nm-settings-dbus(5)` keys and types; the builders'
  docs]: `connect_wifi(D2, "Café ☕", None)` →
  `AddAndActivateConnection({connection: {type: "802-11-wireless", id:
  "Café ☕"}, 802-11-wireless: {ssid: <bytes>, mode: "infrastructure"}},
  D2, P3)`; `("New3", Some("correct horse"))` → plus
  `802-11-wireless-security: {key-mgmt: "sae", psk: "correct horse"}`;
  `("Old", Some("abcde"))` → `key-mgmt "none", wep-key0 "abcde",
  wep-key-type 1u`; `("Old", Some("my long passphrase"))` → `wep-key-type 2u`;
  `("Home", None)` → `ActivateConnection(S1, D2, P1)`; `("Home",
  Some("newpassword"))` → `Update(S1, settings with psk "newpassword")`
  then `ActivateConnection(S1, D2, P1)`; `("Corp", Some(...))`,
  `("New3", Some("short"))`, `("Café ☕", Some("x"))` → `InvalidArgument`
  and no call; `disconnect_wifi(D2, "Home")` → `Disconnect` on D2;
  `forget_wifi(D2, "Home")` → `Delete` on S1.
- **Validators** (unit) [IEEE 802.11 / 802.11i limits as the QML's
  `validSsid`/`validPassword` state them]: SSID of 32 bytes ok, 33
  (`"ż"` counts 2) rejected, empty rejected; WPA passphrase 8 and 63
  printable characters ok, 7 and 64 printable rejected, 64 hex digits ok,
  a control character rejected; hotspot password: 64 hex rejected.
- **Hotspot** [`Hotspot.qml`, `nmcliOutput.js`]: `hotspot()` →
  `supported`, device "wlan0", profile S5's uuid, ssid "Hotspot_1234",
  not enabled; with A3 (S5, state 2) added → `enabled`; with state 1 →
  `activating`. `configure_hotspot("MyHotspot", "password123")` →
  `Update(S5)` whose settings have ssid "MyHotspot", key-mgmt `wpa-psk`,
  psk "password123"; while enabled also `ActivateConnection(S5, D2, "/")`
  after the update; a fake without S5 → `AddConnection` with exactly
  `ConnectionSettings::hotspot("wlan0", "MyHotspot", ...)` (`connection`:
  id "Hotspot", type, autoconnect false, interface-name "wlan0";
  `802-11-wireless`: ssid, mode "ap"; security key-mgmt and psk;
  `ipv4.method` "shared") and the new uuid returned; a 33-byte SSID or
  "short" → `InvalidArgument`, no call. `set_hotspot_enabled(true)` →
  `ActivateConnection(S5, D2, "/")`; `(false)` with A3 → `DeactivateConnection(A3)`.
  `hotspot_secrets()` → ("Hotspot_1234", "secretpass").
- **VPN** [`VpnConnections.qml`, `nmcliOutput.js`'s `VPN_TYPES`]:
  `vpn_profiles()` → "Work VPN" (`service_type` openvpn) and "wg0", in
  summary order; with A4 (S4, state 1) → wg0 `is_activating`, not
  `is_active`; `connect_vpn(S3)` → `ActivateConnection(S3, "/", "/")`;
  `connect_vpn(S1)` → `InvalidArgument`; `disconnect_vpn(S3)` while
  inactive → `NotFound`.
- **Secret agent** [SecretAgent.xml, AgentManager.xml; flag values and
  error names of the API reference]: `register` → the fake records
  `RegisterWithCapabilities("org.hypertk.test", 1)` from the agent's
  unique name and the agent reports `Registered`. The fake, from the
  connection that owns the name, calls `GetSecrets(S1's settings, S1,
  "802-11-wireless-security", [], 0x1)` → the prompt gets a request with
  `kind` `WifiPsk { ssid: "Home" }`, `fields` [`psk`]; `respond([("psk",
  "hunter22")])` → the reply `{"802-11-wireless-security": {"psk":
  <"hunter22">}}`. Flags 0 → `...SecretAgent.NoSecrets`, prompt not called.
  `cancel()` and a dropped request → `...UserCanceled`. `CancelGetSecrets(S1,
  "802-11-wireless-security")` while pending → `on_cancel` runs, reply
  `...AgentCanceled`. Flags 0x3 → `is_retry`. `802-1x` with `identity`
  "alice" → fields [`identity` (not secret, value "alice"), `password`],
  the reply carries both. `vpn` with hints [`password`,
  `x-vpn-message:Enter your OTP`] → fields [`password`], messages ["Enter
  your OTP"], reply `{"vpn": {"secrets": {"password": "…"}}}` (`a{ss}`).
  WEP profile with `wep-tx-keyidx` 2 → field `wep-key2`. A call from a
  second, unrelated connection → `org.freedesktop.DBus.Error.AccessDenied`
  and no prompt. The fake releasing the name and a new fake connection
  taking it → the new one records a registration, `Registered` again.
  Dropping the agent → `Unregister` recorded. `SaveSecrets` and
  `DeleteSecrets` → empty replies.
- **Secrets wiped** (unit): the guard of a secret overwrites the buffer it
  shares with its variants only when it is the last owner (an in-flight
  variant keeps it intact); `hotspot` and `wifi_station` (WEP) profiles
  hand back zeroed buffers of the secret's length from `clear_secrets`'
  internals, the last clone does the wiping; and an answered `GetSecrets`
  (the test plays NetworkManager on a private bus) gets its reply with the
  secret and then has its buffer overwritten by the agent's sweep.
- **`VpnProfile::is_active`** (unit): `active` is true with an active
  connection in every state but `Activating` and `Deactivating`
  (`Deactivated` counts, as in `nmcliOutput.js`'s `vpnProfiles`).
- **No secrets in output** (unit): `format!("{:?}")` of
  `ConnectionSettings` with `psk`, of `SecretRequest`, of `Secret` contains
  none of the secret values.

**Done** (the `svc-network` agent): the crate builds, its tests pass,
clippy `-D warnings` and the glibc check pass, and `cargo check --offline
--workspace --all-targets` passes in HyperTK and in hyper-shell-rust.
