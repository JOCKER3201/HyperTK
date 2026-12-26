//! HyperTK, no upstream counterpart: the Wi-Fi hotspot, as the QML shell's
//! `Core/Hotspot.qml` drives it through nmcli (SystemUI's HotspotTile and
//! its details): the first Wi-Fi device that can be an access point, the
//! first profile in access point mode (`802-11-wireless.mode` `ap`, as
//! `nmcli device wifi hotspot` makes it), started and stopped by activating
//! and deactivating that profile; a new name or passphrase saved while it
//! runs restarts it (NetworkManager applies a changed profile only on the
//! next activation, as AOSP restarts the soft AP).
//!
//! The default name and passphrase of a new hotspot (`Hotspot_` and four
//! digits, twelve letters and digits) stay in the shell
//! (hyper-shell-logic's `default_hotspot`): the service takes what it is
//! given.

use hypertk_dbus::Secret;

use crate::error::Error;
use crate::manager::{Connection, Device, NetworkManager};
use crate::settings::{
    ConnectionSettings, owned_bytes, owned_str, validate_hotspot_password, validate_ssid,
};
use crate::types::{ActiveState, DeviceType};

const WIRELESS_SECURITY: &str = "802-11-wireless-security";

/// The name (`connection.id`) of a hotspot profile made here, as nmcli
/// names its own (the QML shell's `HOTSPOT_CONNECTION`).
pub const HOTSPOT_CONNECTION_NAME: &str = "Hotspot";

/// What the hotspot tile shows (a snapshot; the QML shell's `Hotspot`
/// singleton's properties).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct HotspotState {
    /// A Wi-Fi device can be an access point (`supported`: the first Wi-Fi
    /// device in `Devices` order with `WirelessCapabilities & AP`).
    pub supported: bool,
    /// That device's interface name (`device`; empty when unsupported).
    pub device: String,
    /// The first saved profile (in `Settings.Connections` order) with
    /// `connection.type` `802-11-wireless` and `802-11-wireless.mode` `ap`
    /// (`configured`): its uuid.
    pub profile: Option<String>,
    /// That profile's SSID as text (`ssid`).
    pub ssid: String,
    /// An active connection of the profile is `Activated` (`enabled`).
    pub enabled: bool,
    /// An active connection of the profile is `Activating` (`activating`).
    pub activating: bool,
}

impl NetworkManager {
    /// The hotspot's state.
    pub fn hotspot(&self) -> HotspotState {
        let mut state = HotspotState::default();
        let Some(device) = self.access_point_device() else {
            return state;
        };
        state.supported = true;
        state.device = device.interface;
        let Some(profile) = self.hotspot_profile() else {
            return state;
        };
        state.profile = Some(profile.uuid());
        state.ssid = profile
            .settings
            .ssid()
            .map(|ssid| String::from_utf8_lossy(&ssid).into_owned())
            .unwrap_or_default();
        for active in self.active_connections() {
            if active.connection != profile.path {
                continue;
            }
            match active.state {
                ActiveState::Activated => state.enabled = true,
                ActiveState::Activating => state.activating = true,
                _ => {}
            }
        }
        state
    }

    /// Sets the hotspot's name and passphrase (the QML shell's
    /// `configure`): validated first ([`validate_ssid`](crate::settings::validate_ssid),
    /// [`validate_hotspot_password`](crate::settings::validate_hotspot_password)),
    /// then, with a profile: `GetSettings`, `802-11-wireless.ssid`,
    /// `802-11-wireless-security.key-mgmt` `wpa-psk` and `psk` set, `Update`;
    /// without one: `AddConnection(ConnectionSettings::hotspot(device,
    /// ssid, password))`. When the hotspot was enabled or activating, the
    /// profile is activated again on the access point device. Returns the
    /// profile's uuid (of a new profile: read back with `GetSettings`).
    /// Errors: `InvalidArgument`, `Unsupported` (no device can be an access
    /// point).
    pub async fn configure_hotspot(&self, ssid: &str, password: &Secret) -> Result<String, Error> {
        validate_ssid(ssid.as_bytes())?;
        validate_hotspot_password(password.expose())?;
        self.require_available()?;
        let device = self.access_point_device().ok_or_else(|| {
            Error::Unsupported(String::from("no Wi-Fi device can be an access point"))
        })?;
        let Some(profile) = self.hotspot_profile() else {
            let settings = ConnectionSettings::hotspot(&device.interface, ssid, password)?;
            let path = self.add_connection(&settings).await?;
            let stored = self.connection_settings(&path).await?;
            return Ok(stored.uuid().unwrap_or_default());
        };
        let before = self.hotspot();
        let mut settings = self.connection_settings(&profile.path).await?;
        settings.set("802-11-wireless", "ssid", owned_bytes(ssid.as_bytes()));
        settings.set(WIRELESS_SECURITY, "key-mgmt", owned_str("wpa-psk"));
        settings.set_secret(WIRELESS_SECURITY, "psk", password);
        self.update_connection(&profile.path, &settings).await?;
        if before.enabled || before.activating {
            // NetworkManager applies a changed profile on the next
            // activation: start it again.
            self.activate_connection(&profile.path, Some(&device.path), None)
                .await?;
        }
        Ok(profile.uuid())
    }

    /// Starts (activates the profile on the access point device) or stops
    /// (deactivates its active connections) the hotspot (the QML shell's
    /// `setEnabled`). Starting without a profile is `InvalidArgument`: the
    /// shell configures one first with its default name and passphrase.
    pub async fn set_hotspot_enabled(&self, enabled: bool) -> Result<(), Error> {
        self.require_available()?;
        let profile = self.hotspot_profile();
        if enabled {
            let profile = profile.ok_or_else(|| {
                Error::InvalidArgument(String::from("the hotspot has no profile yet"))
            })?;
            let device = self.access_point_device().ok_or_else(|| {
                Error::Unsupported(String::from("no Wi-Fi device can be an access point"))
            })?;
            self.activate_connection(&profile.path, Some(&device.path), None)
                .await?;
            return Ok(());
        }
        let Some(profile) = profile else {
            return Ok(());
        };
        let active: Vec<String> = self
            .active_connections()
            .into_iter()
            .filter(|active| active.connection == profile.path)
            .map(|active| active.path)
            .collect();
        for path in active {
            self.deactivate_connection(&path).await?;
        }
        Ok(())
    }

    /// The SSID and passphrase of the hotspot profile for its details (the
    /// QML shell's `loadSecrets`: `nmcli -s ... 802-11-wireless-security.psk`):
    /// `GetSecrets("802-11-wireless-security")`. `None` without a profile;
    /// an empty passphrase when NetworkManager has none stored.
    pub async fn hotspot_secrets(&self) -> Result<Option<(String, Secret)>, Error> {
        self.require_available()?;
        let Some(profile) = self.hotspot_profile() else {
            return Ok(None);
        };
        let ssid = profile
            .settings
            .ssid()
            .map(|ssid| String::from_utf8_lossy(&ssid).into_owned())
            .unwrap_or_default();
        let mut secrets = self
            .connection_secrets(&profile.path, WIRELESS_SECURITY)
            .await?;
        let password = secrets
            .get_secret(WIRELESS_SECURITY, "psk")
            .unwrap_or_default();
        // The strings zbus decoded cannot be overwritten; they go now, not
        // when the caller is done with the profile.
        secrets.clear_secrets();
        Ok(Some((ssid, password)))
    }
}

impl NetworkManager {
    /// The first Wi-Fi device (`Devices` order) that can be an access point.
    fn access_point_device(&self) -> Option<Device> {
        self.devices()
            .into_iter()
            .find(|device| device.device_type == DeviceType::Wifi && device.can_be_access_point())
    }

    /// The first saved Wi-Fi profile in access point mode.
    fn hotspot_profile(&self) -> Option<Connection> {
        self.connections().into_iter().find(|profile| {
            profile.settings.connection_type().as_deref() == Some("802-11-wireless")
                && profile
                    .settings
                    .get_str("802-11-wireless", "mode")
                    .as_deref()
                    == Some("ap")
        })
    }
}
