//! HyperTK, no upstream counterpart: Wi-Fi networks grouped by SSID and
//! connecting to them, as the QML shell uses Quickshell's `WifiNetwork`
//! (`Modules/Shade/TileDetails.qml`: `name`, `signalStrength`, `security`,
//! `known`, `connected`, `stateChanging`, `connect()`, `connectWithPsk()`,
//! `disconnect()`; the panel's and tiles' connected network).
//!
//! **Grouping.** The access points of one Wi-Fi device with the same
//! non-empty SSID bytes form one [`WifiNetwork`]; access points with an
//! empty SSID (hidden networks) are left out. The best access point is the
//! strongest (ties: the active access point, then the first in
//! `AccessPoints` order); the network's strength and security are the best
//! one's. Networks come in the order of their best access point's first
//! appearance in `AccessPoints`; the shell sorts them itself
//! (hyper-shell-logic's `sort_networks`).
//!
//! **Known, connected.** A network is `known` when a saved profile has
//! `connection.type` `802-11-wireless`, the same `802-11-wireless.ssid`, a
//! mode other than `ap`, and no `interface-name` or the device's. It is
//! `connected` when the device is `Activated` and its active access point
//! belongs to the network; `state_changing` while the device's active
//! connection is `Activating` or `Deactivating` with its specific object
//! (or, when the specific object is `/`, its profile's SSID) in the network.

use hypertk_dbus::Secret;
use hypertk_dbus::zvariant::OwnedObjectPath;

use crate::error::Error;
use crate::manager::{
    AccessPoint, Connection, Device, NM_PATH, NetworkManager, object_path, optional_path,
};
use crate::settings::{SECRET_KEYS, station_settings};
use crate::types::{ActiveState, DeviceState, DeviceType, WifiSecurity};

/// The setting that holds a Wi-Fi profile's keys.
const WIRELESS_SECURITY: &str = "802-11-wireless-security";
/// The keys `connect_wifi` copies from a freshly built station profile into
/// a known one.
const STATION_KEYS: &[&str] = &["psk", "wep-key0", "wep-key-type"];

/// A Wi-Fi network as one device sees it (a snapshot).
#[derive(Clone, Debug, PartialEq)]
pub struct WifiNetwork {
    /// The device.
    pub device: String,
    /// The SSID bytes.
    pub ssid: Vec<u8>,
    /// The SSID as text (lossy UTF-8; Quickshell's `name`).
    pub name: String,
    /// The access points with this SSID, best first.
    pub access_points: Vec<String>,
    /// The best access point's strength / 100 (0 to 1; Quickshell's
    /// `signalStrength`).
    pub strength: f64,
    /// The best access point's security.
    pub security: WifiSecurity,
    /// A saved profile matches (see the module docs).
    pub known: bool,
    /// The matching profiles' uuids, latest `connection.timestamp` first.
    pub profiles: Vec<String>,
    /// The device is connected to it.
    pub connected: bool,
    /// The device is connecting to or disconnecting from it.
    pub state_changing: bool,
}

impl NetworkManager {
    /// The networks a Wi-Fi device sees (the module docs' grouping; empty
    /// for an unknown or non-Wi-Fi device).
    pub fn wifi_networks(&self, device: &str) -> Vec<WifiNetwork> {
        let Some(dev) = self.device(device) else {
            return Vec::new();
        };
        if dev.device_type != DeviceType::Wifi {
            return Vec::new();
        }
        let access_points = self.access_points(device);
        let active = dev
            .wifi
            .as_ref()
            .and_then(|wifi| wifi.active_access_point.clone());
        // Group by SSID; hidden networks (empty SSID) are left out.
        let mut groups: Vec<Group<'_>> = Vec::new();
        for (index, ap) in access_points.iter().enumerate() {
            if ap.ssid.is_empty() {
                continue;
            }
            match groups.iter_mut().find(|(ssid, _)| *ssid == ap.ssid) {
                Some((_, members)) => members.push((index, ap)),
                None => groups.push((ap.ssid.clone(), vec![(index, ap)])),
            }
        }
        let profiles = self.connections();
        let active_connection = dev
            .active_connection
            .as_deref()
            .and_then(|path| self.active_connection(path));
        let mut networks: Vec<(usize, WifiNetwork)> = groups
            .into_iter()
            .map(|(ssid, mut members)| {
                // Strongest first; ties: the active access point, then the
                // order of `AccessPoints`.
                members.sort_by(|(index_a, a), (index_b, b)| {
                    b.strength
                        .cmp(&a.strength)
                        .then_with(|| {
                            let a_active = active.as_deref() == Some(a.path.as_str());
                            let b_active = active.as_deref() == Some(b.path.as_str());
                            b_active.cmp(&a_active)
                        })
                        .then_with(|| index_a.cmp(index_b))
                });
                let (best_index, best) = members[0];
                let paths: Vec<String> = members.iter().map(|(_, ap)| ap.path.clone()).collect();
                let matching = matching_profiles(&profiles, &ssid, &dev);
                let connected = dev.state == DeviceState::Activated
                    && active.as_ref().is_some_and(|path| paths.contains(path));
                let state_changing = active_connection.as_ref().is_some_and(|connection| {
                    if !matches!(
                        connection.state,
                        ActiveState::Activating | ActiveState::Deactivating
                    ) {
                        return false;
                    }
                    match &connection.specific_object {
                        Some(object) => paths.contains(object),
                        None => self
                            .connection(&connection.connection)
                            .is_some_and(|profile| {
                                profile.settings.ssid().as_deref() == Some(&ssid[..])
                            }),
                    }
                });
                let network = WifiNetwork {
                    device: device.to_owned(),
                    name: String::from_utf8_lossy(&ssid).into_owned(),
                    ssid,
                    strength: best.signal_strength(),
                    security: best.security(),
                    known: !matching.is_empty(),
                    profiles: matching.iter().map(|profile| profile.uuid()).collect(),
                    access_points: paths,
                    connected,
                    state_changing,
                };
                (best_index, network)
            })
            .collect();
        networks.sort_by_key(|(index, _)| *index);
        networks.into_iter().map(|(_, network)| network).collect()
    }

    /// The network the device is connected to (`connected`), if any.
    pub fn connected_wifi_network(&self, device: &str) -> Option<WifiNetwork> {
        self.wifi_networks(device)
            .into_iter()
            .find(|network| network.connected)
    }

    /// Connects `device` to the network with this SSID (Quickshell's
    /// `connect()` and `connectWithPsk()`):
    ///
    /// - A known network without `secret`: `ActivateConnection(profile,
    ///   device, best access point)` with its first profile (latest
    ///   timestamp). Missing or wrong secrets are asked for by
    ///   NetworkManager through the registered secret agent; without one
    ///   the activation fails with `NoSecrets`.
    /// - A known network with `secret`: the first profile is updated with
    ///   the secret first (`GetSettings`, then `Update` with the key set as
    ///   [`ConnectionSettings::wifi_station`](crate::ConnectionSettings::wifi_station)
    ///   names it for the network's security), then activated as above.
    /// - A new network: `AddAndActivateConnection(settings, device, best
    ///   access point)` with
    ///   [`ConnectionSettings::wifi_station`](crate::ConnectionSettings::wifi_station)`(ssid,
    ///   security, secret)` (the profile is saved, as nmcli's `device wifi
    ///   connect` saves it). A secured network without `secret` is still
    ///   added: NetworkManager then asks the secret agent.
    ///
    /// Returns the active connection's path. Errors: `NotFound` (no such
    /// device or network), `InvalidArgument` (from `wifi_station`: an
    /// enterprise network that is not known, an invalid passphrase).
    pub async fn connect_wifi(
        &self,
        device: &str,
        ssid: &[u8],
        secret: Option<&Secret>,
    ) -> Result<String, Error> {
        let dev = self
            .device(device)
            .ok_or_else(|| Error::NotFound(format!("device {device}")))?;
        if dev.device_type != DeviceType::Wifi {
            return Err(Error::Unsupported(format!(
                "{} is not a Wi-Fi device",
                dev.interface
            )));
        }
        let network = self
            .wifi_networks(device)
            .into_iter()
            .find(|network| network.ssid == ssid)
            .ok_or_else(|| Error::NotFound(String::from("the network is not in range")))?;
        let best = network.access_points[0].clone();
        if let Some(uuid) = network.profiles.first() {
            let profile = self.profile_by_uuid(uuid)?;
            if let Some(secret) = secret {
                // The same checks and keys as a new profile gets.
                let station = station_settings(ssid, network.security, Some(secret), false)?;
                let mut settings = self.connection_settings(&profile.path).await?;
                for key in STATION_KEYS {
                    if SECRET_KEYS.contains(key) {
                        if let Some(secret) = station.get_secret(WIRELESS_SECURITY, key) {
                            settings.set_secret(WIRELESS_SECURITY, key, &secret);
                        }
                    } else if let Some(value) = station
                        .get(WIRELESS_SECURITY, key)
                        .and_then(|value| value.try_clone().ok())
                    {
                        settings.set(WIRELESS_SECURITY, key, value);
                    }
                }
                self.update_connection(&profile.path, &settings).await?;
            }
            return self
                .activate_connection(&profile.path, Some(device), Some(&best))
                .await;
        }
        let settings = station_settings(ssid, network.security, secret, true)?;
        let device_path = object_path(device)?;
        let specific = optional_path(Some(&best))?;
        let reply = self
            .call(
                NM_PATH,
                "org.freedesktop.NetworkManager",
                "AddAndActivateConnection",
                &(&settings.map, &device_path, &specific),
            )
            .await?;
        let (_profile, active): (OwnedObjectPath, OwnedObjectPath) = reply.body().deserialize()?;
        Ok(active.as_str().to_owned())
    }

    /// Disconnects the device when it is connected to this network
    /// (`Device.Disconnect`, as Quickshell's `WifiNetwork.disconnect`);
    /// nothing otherwise.
    pub async fn disconnect_wifi(&self, device: &str, ssid: &[u8]) -> Result<(), Error> {
        if self.device(device).is_none() {
            return Err(Error::NotFound(format!("device {device}")));
        }
        let connected = self
            .wifi_networks(device)
            .into_iter()
            .any(|network| network.connected && network.ssid == ssid);
        if connected {
            self.disconnect_device(device).await?;
        }
        Ok(())
    }

    /// Deletes every profile of this network (Quickshell's `forget()`).
    pub async fn forget_wifi(&self, device: &str, ssid: &[u8]) -> Result<(), Error> {
        let dev = self
            .device(device)
            .ok_or_else(|| Error::NotFound(format!("device {device}")))?;
        let doomed: Vec<String> = matching_profiles(&self.connections(), ssid, &dev)
            .into_iter()
            .map(|profile| profile.path.clone())
            .collect();
        for path in doomed {
            self.delete_connection(&path).await?;
        }
        Ok(())
    }
}

/// The access points of one SSID: (SSID, (index in `AccessPoints`, access
/// point) of each).
type Group<'a> = (Vec<u8>, Vec<(usize, &'a AccessPoint)>);

/// The saved profiles of a network on a device, latest `connection.timestamp`
/// first (ties: the order of `Settings.Connections`): Wi-Fi profiles with
/// this SSID, a mode other than `ap`, and no `interface-name` or the
/// device's.
fn matching_profiles<'a>(
    profiles: &'a [Connection],
    ssid: &[u8],
    device: &Device,
) -> Vec<&'a Connection> {
    let mut matching: Vec<&Connection> = profiles
        .iter()
        .filter(|profile| {
            let settings = &profile.settings;
            settings.connection_type().as_deref() == Some("802-11-wireless")
                && settings.ssid().as_deref() == Some(ssid)
                && settings.wifi_mode().as_deref() != Some("ap")
                && settings
                    .interface_name()
                    .is_none_or(|name| name.is_empty() || name == device.interface)
        })
        .collect();
    matching.sort_by_key(|profile| std::cmp::Reverse(profile.settings.timestamp()));
    matching
}
