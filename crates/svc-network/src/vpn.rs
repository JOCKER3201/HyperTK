//! HyperTK, no upstream counterpart: VPN profiles (NetworkManager's VPN
//! plugins and WireGuard), as the QML shell's `Core/VpnConnections.qml`
//! reads them from nmcli (DankMaterialShell's VPN widget): the profiles
//! with their state, brought up and down by uuid. The tile's toggle rules
//! (the profile used last, a pending connect cancelled by a tap) stay in
//! the shell; the service gives the facts they need.
//!
//! Secrets a VPN profile asks for come from the [`SecretAgent`](crate::SecretAgent)
//! (setting `vpn`, the hints NetworkManager sends with the agent's
//! `VPN_HINTS` capability).

use crate::error::Error;
use crate::manager::{Connection, NetworkManager};
use crate::types::{ActiveState, VpnState};

/// The connection types that are VPN profiles (the QML shell's
/// `VPN_TYPES`).
pub const VPN_CONNECTION_TYPES: &[&str] = &["vpn", "wireguard"];

/// A VPN profile with its state (a snapshot; the QML shell's
/// `vpnProfiles` entries).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VpnProfile {
    /// `connection.id`.
    pub name: String,
    /// `connection.uuid`.
    pub uuid: String,
    /// `connection.type`: `vpn` or `wireguard`.
    pub connection_type: String,
    /// `vpn.service-type` for VPN plugin profiles (empty for WireGuard).
    pub service_type: String,
    /// The profile's active connection, if any.
    pub active_connection: Option<String>,
    /// Its state (`Unknown` when inactive).
    pub state: ActiveState,
    /// Its `VpnState` (plugin VPNs only).
    pub vpn_state: Option<VpnState>,
    /// `connection.timestamp`.
    pub timestamp: u64,
}

impl VpnProfile {
    /// Up: an active connection that is neither `Activating` nor
    /// `Deactivating` (the QML's `active`: `ACTIVE` yes and a `STATE` other
    /// than `activating` and `deactivating`, so `Deactivated`, the moment
    /// before the active connection object goes, still counts).
    pub fn is_active(&self) -> bool {
        self.active_connection.is_some()
            && !matches!(
                self.state,
                ActiveState::Activating | ActiveState::Deactivating
            )
    }

    /// Coming up (the QML's `activating`).
    pub fn is_activating(&self) -> bool {
        self.state == ActiveState::Activating
    }
}

impl NetworkManager {
    /// The VPN profiles in the order of [`NetworkManager::connection_summaries`]
    /// (nmcli's order, which the QML shell keeps).
    pub fn vpn_profiles(&self) -> Vec<VpnProfile> {
        let actives = self.active_connections();
        self.connection_summaries()
            .into_iter()
            .filter(|row| VPN_CONNECTION_TYPES.contains(&row.connection_type.as_str()))
            .map(|row| {
                let active = actives.iter().find(|active| active.connection == row.path);
                VpnProfile {
                    service_type: self
                        .connection(&row.path)
                        .and_then(|profile| profile.settings.vpn_service_type())
                        .unwrap_or_default(),
                    active_connection: active.map(|active| active.path.clone()),
                    state: row.state,
                    vpn_state: active.and_then(|active| active.vpn_state),
                    name: row.name,
                    uuid: row.uuid,
                    connection_type: row.connection_type,
                    timestamp: row.timestamp,
                }
            })
            .collect()
    }

    /// Brings a VPN profile up (`nmcli connection up uuid <uuid>`). Errors:
    /// `NotFound`, `InvalidArgument` for a profile that is not a VPN.
    pub async fn connect_vpn(&self, uuid: &str) -> Result<String, Error> {
        let profile = self.vpn_profile(uuid)?;
        self.activate_connection(&profile.path, None, None).await
    }

    /// Takes a VPN profile down (`nmcli connection down uuid <uuid>`),
    /// cancelling an activation in progress. Errors as `connect_vpn`, and
    /// `NotFound` when it is not active.
    pub async fn disconnect_vpn(&self, uuid: &str) -> Result<(), Error> {
        let profile = self.vpn_profile(uuid)?;
        let active: Vec<String> = self
            .active_connections()
            .into_iter()
            .filter(|active| active.connection == profile.path)
            .map(|active| active.path)
            .collect();
        if active.is_empty() {
            return Err(Error::NotFound(format!("{uuid} is not active")));
        }
        for path in active {
            self.deactivate_connection(&path).await?;
        }
        Ok(())
    }
}

impl NetworkManager {
    /// The saved profile with this uuid if it is a VPN profile.
    fn vpn_profile(&self, uuid: &str) -> Result<Connection, Error> {
        let profile = self.profile_by_uuid(uuid)?;
        if VPN_CONNECTION_TYPES.contains(&profile.connection_type().as_str()) {
            Ok(profile)
        } else {
            Err(Error::InvalidArgument(format!(
                "{uuid} is not a VPN profile"
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(active: Option<&str>, state: ActiveState) -> VpnProfile {
        VpnProfile {
            name: String::from("Work"),
            uuid: String::from("u"),
            connection_type: String::from("vpn"),
            service_type: String::new(),
            active_connection: active.map(str::to_owned),
            state,
            vpn_state: None,
            timestamp: 0,
        }
    }

    /// `Core/js/nmcliOutput.js` `vpnProfiles`: `active` is `ACTIVE` yes and
    /// the state neither `activating` nor `deactivating`.
    #[test]
    fn active_follows_the_qml_shells_rule() {
        let active = Some("/a/1");
        for (state, is_active, is_activating) in [
            (ActiveState::Unknown, true, false),
            (ActiveState::Activating, false, true),
            (ActiveState::Activated, true, false),
            (ActiveState::Deactivating, false, false),
            // nmcli prints "deactivated" for it and the QML counts the
            // profile as active.
            (ActiveState::Deactivated, true, false),
        ] {
            let vpn = profile(active, state);
            assert_eq!(vpn.is_active(), is_active, "{state:?}");
            assert_eq!(vpn.is_activating(), is_activating, "{state:?}");
        }
        // Without an active connection no state makes it active.
        assert!(!profile(None, ActiveState::Activated).is_active());
    }
}
