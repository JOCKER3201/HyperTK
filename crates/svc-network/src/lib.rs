//! HyperTK, no upstream counterpart: the NetworkManager client and secret
//! agent.
//!
//! The public interface is fixed in `docs/api/hypertk-svc-network.md`; the
//! doc comments of the stubs are part of that contract. Written from NetworkManager's D-Bus interface
//! descriptions (the installed `org.freedesktop.NetworkManager*.xml`), the
//! enum values of NetworkManager's D-Bus API reference (named by those
//! XMLs, restated in [`types`]) and `nm-settings-dbus(5)` (setting names,
//! keys and types); no code of NetworkManager, libnm or nmcli is read.
//!
//! - [`NetworkManager`]: the manager's state, connectivity,
//!   `NetworkingEnabled`, `WirelessEnabled`; devices with their IPv4
//!   addresses; Wi-Fi access points, networks grouped by SSID and scans;
//!   saved connection profiles (list, settings, add, update, delete);
//!   active connections; activating and deactivating; connecting to a new
//!   Wi-Fi network with or without a password ([`wifi`]); the hotspot
//!   ([`hotspot`]); VPN profiles ([`vpn`]).
//! - [`SecretAgent`] ([`agent`]): `org.freedesktop.NetworkManager.SecretAgent`
//!   registered with the AgentManager; Wi-Fi keys, the 802.1X password and
//!   VPN secrets through a prompt callback.
//!
//! Every object is a main-thread object (`!Send`) on a
//! [`Bus`](hypertk_dbus::Bus) of `hypertk-dbus` (the system bus in the
//! shell, a private bus in tests), with plain getters and `subscribe` (the
//! [`Subscription`] of `hypertk-core`); its D-Bus traffic runs on the loop's
//! local executor. Owner of every file but this one: the `svc-network` build agent.

#![deny(unsafe_code)]
#![warn(missing_docs)]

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

pub use agent::{
    AgentCapabilities, AgentEvent, GetSecretsFlags, SecretAgent, SecretAgentOptions, SecretField,
    SecretKind, SecretRequest,
};
pub use error::Error;
pub use hotspot::{HOTSPOT_CONNECTION_NAME, HotspotState};
pub use manager::{
    AccessPoint, ActiveConnection, Connection, ConnectionSummary, Device, Ip4Address, ManagerState,
    NetworkChange, NetworkManager, ScanHandle, WifiDetails,
};
pub use settings::{ConnectionSettings, SettingsMap};
pub use types::{
    ActiveState, ApFlags, ApSecurityFlags, ConnectionFailure, Connectivity, DeviceState,
    DeviceStateReason, DeviceType, NmState, VpnState, WifiCapabilities, WifiMode, WifiSecurity,
};
pub use vpn::{VPN_CONNECTION_TYPES, VpnProfile};
pub use wifi::WifiNetwork;
