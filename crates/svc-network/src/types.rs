//! HyperTK, no upstream counterpart: NetworkManager's enums and flags.
//!
//! The installed interface XMLs name these types (`NMState`,
//! `NMConnectivityState`, `NMDeviceType`, `NMDeviceState`,
//! `NMDeviceStateReason`, `NMActiveConnectionState`,
//! `NMVpnConnectionState`, `NM80211Mode`, `NM80211ApFlags`,
//! `NM80211ApSecurityFlags`, `NMDeviceWifiCapabilities`); their values are
//! those of NetworkManager's D-Bus API reference ("Types"), restated here as
//! interface facts. Unknown numbers map to the `Unknown` variants (enums) or
//! stay in the raw bits (flags).
//!
//! [`WifiSecurity`] and [`ConnectionFailure`] are not NetworkManager types:
//! they are the categories the QML shell reads from Quickshell's
//! `WifiSecurityType` and `ConnectionFailReason`, derived as their docs say.

/// `NMState`: the manager's overall state (`State`, `StateChanged`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum NmState {
    /// 0
    #[default]
    Unknown,
    /// 10
    Asleep,
    /// 20
    Disconnected,
    /// 30
    Disconnecting,
    /// 40
    Connecting,
    /// 50: only local IPv4 and/or IPv6 connectivity.
    ConnectedLocal,
    /// 60: site-wide connectivity.
    ConnectedSite,
    /// 70: global connectivity.
    ConnectedGlobal,
}

impl NmState {
    /// From the D-Bus value (unknown values: `Unknown`).
    pub fn from_u32(value: u32) -> NmState {
        match value {
            10 => NmState::Asleep,
            20 => NmState::Disconnected,
            30 => NmState::Disconnecting,
            40 => NmState::Connecting,
            50 => NmState::ConnectedLocal,
            60 => NmState::ConnectedSite,
            70 => NmState::ConnectedGlobal,
            _ => NmState::Unknown,
        }
    }
}

/// `NMConnectivityState` (`Connectivity`; also Quickshell's
/// `NetworkConnectivity`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Connectivity {
    /// 0: checks disabled or not run yet.
    #[default]
    Unknown,
    /// 1: no network.
    None,
    /// 2: a captive portal.
    Portal,
    /// 3: a network, but not the full internet.
    Limited,
    /// 4: the full internet.
    Full,
}

impl Connectivity {
    /// From the D-Bus value.
    pub fn from_u32(value: u32) -> Connectivity {
        match value {
            1 => Connectivity::None,
            2 => Connectivity::Portal,
            3 => Connectivity::Limited,
            4 => Connectivity::Full,
            _ => Connectivity::Unknown,
        }
    }
}

/// `NMDeviceType` (`Device.DeviceType`). The raw value is kept for the
/// types without a variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeviceType {
    /// 1
    Ethernet,
    /// 2
    Wifi,
    /// 5
    Bluetooth,
    /// 8
    Modem,
    /// 10
    Bond,
    /// 11
    Vlan,
    /// 13
    Bridge,
    /// 14
    Generic,
    /// 16
    Tun,
    /// 20
    Veth,
    /// 29
    WireGuard,
    /// 30
    WifiP2p,
    /// 32
    Loopback,
    /// Any other value (0 is `NM_DEVICE_TYPE_UNKNOWN`).
    Other(u32),
}

impl DeviceType {
    /// From the D-Bus value.
    pub fn from_u32(value: u32) -> DeviceType {
        match value {
            1 => DeviceType::Ethernet,
            2 => DeviceType::Wifi,
            5 => DeviceType::Bluetooth,
            8 => DeviceType::Modem,
            10 => DeviceType::Bond,
            11 => DeviceType::Vlan,
            13 => DeviceType::Bridge,
            14 => DeviceType::Generic,
            16 => DeviceType::Tun,
            20 => DeviceType::Veth,
            29 => DeviceType::WireGuard,
            30 => DeviceType::WifiP2p,
            32 => DeviceType::Loopback,
            other => DeviceType::Other(other),
        }
    }

    /// The D-Bus value.
    pub fn to_u32(self) -> u32 {
        match self {
            DeviceType::Ethernet => 1,
            DeviceType::Wifi => 2,
            DeviceType::Bluetooth => 5,
            DeviceType::Modem => 8,
            DeviceType::Bond => 10,
            DeviceType::Vlan => 11,
            DeviceType::Bridge => 13,
            DeviceType::Generic => 14,
            DeviceType::Tun => 16,
            DeviceType::Veth => 20,
            DeviceType::WireGuard => 29,
            DeviceType::WifiP2p => 30,
            DeviceType::Loopback => 32,
            DeviceType::Other(value) => value,
        }
    }
}

/// `NMDeviceState` (`Device.State`, `Device.StateChanged`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub enum DeviceState {
    /// 0
    #[default]
    Unknown,
    /// 10
    Unmanaged,
    /// 20
    Unavailable,
    /// 30
    Disconnected,
    /// 40
    Prepare,
    /// 50
    Config,
    /// 60: secrets are needed.
    NeedAuth,
    /// 70
    IpConfig,
    /// 80
    IpCheck,
    /// 90
    Secondaries,
    /// 100
    Activated,
    /// 110
    Deactivating,
    /// 120
    Failed,
}

impl DeviceState {
    /// From the D-Bus value.
    pub fn from_u32(value: u32) -> DeviceState {
        match value {
            10 => DeviceState::Unmanaged,
            20 => DeviceState::Unavailable,
            30 => DeviceState::Disconnected,
            40 => DeviceState::Prepare,
            50 => DeviceState::Config,
            60 => DeviceState::NeedAuth,
            70 => DeviceState::IpConfig,
            80 => DeviceState::IpCheck,
            90 => DeviceState::Secondaries,
            100 => DeviceState::Activated,
            110 => DeviceState::Deactivating,
            120 => DeviceState::Failed,
            _ => DeviceState::Unknown,
        }
    }

    /// Between `Prepare` and `Secondaries` (Quickshell's `Connecting`).
    pub fn is_connecting(self) -> bool {
        self >= DeviceState::Prepare && self <= DeviceState::Secondaries
    }
}

/// `NMDeviceStateReason` (the third argument of `Device.StateChanged`, the
/// second member of `StateReason`), raw; the constants name the values the
/// shell distinguishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct DeviceStateReason(pub u32);

impl DeviceStateReason {
    /// 0
    pub const NONE: DeviceStateReason = DeviceStateReason(0);
    /// 7: secrets were required but not provided.
    pub const NO_SECRETS: DeviceStateReason = DeviceStateReason(7);
    /// 8: the 802.1X supplicant disconnected.
    pub const SUPPLICANT_DISCONNECT: DeviceStateReason = DeviceStateReason(8);
    /// 9: the supplicant's configuration failed.
    pub const SUPPLICANT_CONFIG_FAILED: DeviceStateReason = DeviceStateReason(9);
    /// 10: the supplicant failed.
    pub const SUPPLICANT_FAILED: DeviceStateReason = DeviceStateReason(10);
    /// 11: the supplicant took too long to authenticate.
    pub const SUPPLICANT_TIMEOUT: DeviceStateReason = DeviceStateReason(11);
    /// 39: the user or a client requested the disconnection.
    pub const USER_REQUESTED: DeviceStateReason = DeviceStateReason(39);
    /// 53: the Wi-Fi network could not be found.
    pub const SSID_NOT_FOUND: DeviceStateReason = DeviceStateReason(53);
}

/// Why a connection failed, as Quickshell's `ConnectionFailReason` sorts
/// the device reasons (the categories the QML shell knows): 7 →
/// `NoSecrets`, 8 → `WifiClientDisconnected`, 9 and 10 →
/// `WifiClientFailed`, 11 → `WifiAuthTimeout`, 53 → `WifiNetworkLost`,
/// anything else `Unknown`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConnectionFailure {
    /// The reason is none of the categories below.
    Unknown,
    /// Secrets were required but not provided (reason 7).
    NoSecrets,
    /// The Wi-Fi supplicant disconnected (reason 8).
    WifiClientDisconnected,
    /// The supplicant's configuration or the supplicant itself failed (reasons 9 and 10).
    WifiClientFailed,
    /// The supplicant took too long to authenticate (reason 11).
    WifiAuthTimeout,
    /// The Wi-Fi network could not be found any more (reason 53).
    WifiNetworkLost,
}

impl ConnectionFailure {
    /// The category of a device state reason (the table above).
    pub fn from_reason(reason: DeviceStateReason) -> ConnectionFailure {
        match reason {
            DeviceStateReason::NO_SECRETS => ConnectionFailure::NoSecrets,
            DeviceStateReason::SUPPLICANT_DISCONNECT => ConnectionFailure::WifiClientDisconnected,
            DeviceStateReason::SUPPLICANT_CONFIG_FAILED | DeviceStateReason::SUPPLICANT_FAILED => {
                ConnectionFailure::WifiClientFailed
            }
            DeviceStateReason::SUPPLICANT_TIMEOUT => ConnectionFailure::WifiAuthTimeout,
            DeviceStateReason::SSID_NOT_FOUND => ConnectionFailure::WifiNetworkLost,
            _ => ConnectionFailure::Unknown,
        }
    }
}

/// `NMActiveConnectionState` (`Connection.Active.State`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum ActiveState {
    /// 0
    #[default]
    Unknown,
    /// 1
    Activating,
    /// 2
    Activated,
    /// 3
    Deactivating,
    /// 4
    Deactivated,
}

impl ActiveState {
    /// From the D-Bus value.
    pub fn from_u32(value: u32) -> ActiveState {
        match value {
            1 => ActiveState::Activating,
            2 => ActiveState::Activated,
            3 => ActiveState::Deactivating,
            4 => ActiveState::Deactivated,
            _ => ActiveState::Unknown,
        }
    }

    /// nmcli's word for the state in `connection show`'s `STATE` column
    /// (`activating`, `activated`, `deactivating`, `deactivated`; `""` for
    /// `Unknown`), which hyper-shell-logic's nmcli parser reads.
    pub fn nmcli_text(self) -> &'static str {
        match self {
            ActiveState::Unknown => "",
            ActiveState::Activating => "activating",
            ActiveState::Activated => "activated",
            ActiveState::Deactivating => "deactivating",
            ActiveState::Deactivated => "deactivated",
        }
    }
}

/// `NMVpnConnectionState` (`VPN.Connection.VpnState`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum VpnState {
    /// 0
    #[default]
    Unknown,
    /// 1
    Prepare,
    /// 2
    NeedAuth,
    /// 3
    Connect,
    /// 4
    IpConfigGet,
    /// 5
    Activated,
    /// 6
    Failed,
    /// 7
    Disconnected,
}

impl VpnState {
    /// From the D-Bus value.
    pub fn from_u32(value: u32) -> VpnState {
        match value {
            1 => VpnState::Prepare,
            2 => VpnState::NeedAuth,
            3 => VpnState::Connect,
            4 => VpnState::IpConfigGet,
            5 => VpnState::Activated,
            6 => VpnState::Failed,
            7 => VpnState::Disconnected,
            _ => VpnState::Unknown,
        }
    }
}

/// `NM80211Mode` (`Device.Wireless.Mode`, `AccessPoint.Mode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum WifiMode {
    /// 0
    #[default]
    Unknown,
    /// 1
    Adhoc,
    /// 2: a station connecting to access points.
    Infrastructure,
    /// 3: an access point (the hotspot).
    AccessPoint,
    /// 4
    Mesh,
}

impl WifiMode {
    /// From the D-Bus value.
    pub fn from_u32(value: u32) -> WifiMode {
        match value {
            1 => WifiMode::Adhoc,
            2 => WifiMode::Infrastructure,
            3 => WifiMode::AccessPoint,
            4 => WifiMode::Mesh,
            _ => WifiMode::Unknown,
        }
    }
}

/// `NM80211ApFlags` (`AccessPoint.Flags`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct ApFlags(pub u32);

impl ApFlags {
    /// 0: no flags.
    pub const NONE: ApFlags = ApFlags(0);
    /// 0x1: the access point requires privacy (WEP, or WPA/RSN with flags).
    pub const PRIVACY: ApFlags = ApFlags(0x1);
    /// 0x2
    pub const WPS: ApFlags = ApFlags(0x2);
    /// 0x4
    pub const WPS_PBC: ApFlags = ApFlags(0x4);
    /// 0x8
    pub const WPS_PIN: ApFlags = ApFlags(0x8);

    /// Whether every bit of `other` is set.
    pub const fn contains(self, other: ApFlags) -> bool {
        self.0 & other.0 == other.0
    }
}

/// `NM80211ApSecurityFlags` (`AccessPoint.WpaFlags`, `RsnFlags`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct ApSecurityFlags(pub u32);

impl ApSecurityFlags {
    /// 0: no security flags.
    pub const NONE: ApSecurityFlags = ApSecurityFlags(0);
    /// 0x1: pairwise WEP, 40 bit.
    pub const PAIR_WEP40: ApSecurityFlags = ApSecurityFlags(0x1);
    /// 0x2: pairwise WEP, 104 bit.
    pub const PAIR_WEP104: ApSecurityFlags = ApSecurityFlags(0x2);
    /// 0x4: pairwise TKIP.
    pub const PAIR_TKIP: ApSecurityFlags = ApSecurityFlags(0x4);
    /// 0x8: pairwise CCMP.
    pub const PAIR_CCMP: ApSecurityFlags = ApSecurityFlags(0x8);
    /// 0x10: group WEP, 40 bit.
    pub const GROUP_WEP40: ApSecurityFlags = ApSecurityFlags(0x10);
    /// 0x20: group WEP, 104 bit.
    pub const GROUP_WEP104: ApSecurityFlags = ApSecurityFlags(0x20);
    /// 0x40: group TKIP.
    pub const GROUP_TKIP: ApSecurityFlags = ApSecurityFlags(0x40);
    /// 0x80: group CCMP.
    pub const GROUP_CCMP: ApSecurityFlags = ApSecurityFlags(0x80);
    /// 0x100: WPA-PSK key management.
    pub const KEY_MGMT_PSK: ApSecurityFlags = ApSecurityFlags(0x100);
    /// 0x200: 802.1X (EAP) key management.
    pub const KEY_MGMT_802_1X: ApSecurityFlags = ApSecurityFlags(0x200);
    /// 0x400: SAE (WPA3 personal) key management.
    pub const KEY_MGMT_SAE: ApSecurityFlags = ApSecurityFlags(0x400);
    /// 0x800: OWE (opportunistic wireless encryption) key management.
    pub const KEY_MGMT_OWE: ApSecurityFlags = ApSecurityFlags(0x800);
    /// 0x1000: OWE transition mode.
    pub const KEY_MGMT_OWE_TM: ApSecurityFlags = ApSecurityFlags(0x1000);
    /// 0x2000: WPA3 enterprise, Suite-B 192 bit, key management.
    pub const KEY_MGMT_EAP_SUITE_B_192: ApSecurityFlags = ApSecurityFlags(0x2000);

    /// Whether every bit of `other` is set.
    pub const fn contains(self, other: ApSecurityFlags) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether any bit of `other` is set.
    pub const fn intersects(self, other: ApSecurityFlags) -> bool {
        self.0 & other.0 != 0
    }
}

/// `NMDeviceWifiCapabilities` (`Device.Wireless.WirelessCapabilities`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct WifiCapabilities(pub u32);

impl WifiCapabilities {
    /// 0: no capabilities.
    pub const NONE: WifiCapabilities = WifiCapabilities(0);
    /// 0x1: the device supports WEP, 40 bit.
    pub const CIPHER_WEP40: WifiCapabilities = WifiCapabilities(0x1);
    /// 0x2: the device supports WEP, 104 bit.
    pub const CIPHER_WEP104: WifiCapabilities = WifiCapabilities(0x2);
    /// 0x4: the device supports TKIP.
    pub const CIPHER_TKIP: WifiCapabilities = WifiCapabilities(0x4);
    /// 0x8: the device supports CCMP.
    pub const CIPHER_CCMP: WifiCapabilities = WifiCapabilities(0x8);
    /// 0x10: the device supports WPA.
    pub const WPA: WifiCapabilities = WifiCapabilities(0x10);
    /// 0x20: the device supports RSN (WPA2 and later).
    pub const RSN: WifiCapabilities = WifiCapabilities(0x20);
    /// 0x40: the device can be an access point (nmcli's
    /// `WIFI-PROPERTIES.AP`, which the QML shell's hotspot reads).
    pub const AP: WifiCapabilities = WifiCapabilities(0x40);
    /// 0x80: the device supports ad-hoc mode.
    pub const ADHOC: WifiCapabilities = WifiCapabilities(0x80);
    /// 0x100: the device reports its frequency bands (the `FREQ_*` bits are valid).
    pub const FREQ_VALID: WifiCapabilities = WifiCapabilities(0x100);
    /// 0x200: the device supports the 2.4 GHz band.
    pub const FREQ_2GHZ: WifiCapabilities = WifiCapabilities(0x200);
    /// 0x400: the device supports the 5 GHz band.
    pub const FREQ_5GHZ: WifiCapabilities = WifiCapabilities(0x400);
    /// 0x800: the device supports the 6 GHz band.
    pub const FREQ_6GHZ: WifiCapabilities = WifiCapabilities(0x800);
    /// 0x1000: the device supports mesh mode.
    pub const MESH: WifiCapabilities = WifiCapabilities(0x1000);
    /// 0x2000: the device supports RSN in ad-hoc (IBSS) mode.
    pub const IBSS_RSN: WifiCapabilities = WifiCapabilities(0x2000);

    /// Whether every bit of `other` is set.
    pub const fn contains(self, other: WifiCapabilities) -> bool {
        self.0 & other.0 == other.0
    }
}

/// `OWE` and its transition mode: both are an opportunistic encryption
/// without a key.
const OWE_FLAGS: ApSecurityFlags =
    ApSecurityFlags(ApSecurityFlags::KEY_MGMT_OWE.0 | ApSecurityFlags::KEY_MGMT_OWE_TM.0);

/// The security of a Wi-Fi network, in the categories of Quickshell's
/// `WifiSecurityType` (which the QML shell compares with `Open` and `Owe`).
///
/// [`WifiSecurity::from_access_point`] derives it from an access point's
/// flags with this rule (HyperTK's, from the meaning of the flags; first
/// match wins): RSN `KEY_MGMT_EAP_SUITE_B_192` → `Wpa3SuiteB192`; RSN
/// `KEY_MGMT_802_1X` → `Wpa2Eap`; WPA `KEY_MGMT_802_1X` → `WpaEap`; RSN
/// `KEY_MGMT_PSK` → `Wpa2Psk` (also for WPA2/WPA3 transition networks,
/// which accept `wpa-psk`); RSN `KEY_MGMT_SAE` → `Sae`; WPA `KEY_MGMT_PSK`
/// → `WpaPsk`; RSN or WPA `KEY_MGMT_OWE` or `KEY_MGMT_OWE_TM` → `Owe`;
/// `PRIVACY` with neither WPA nor RSN flags → `StaticWep`; else `Open`.
/// `DynamicWep` and `Leap` cannot be told from beacons: they come only from
/// a saved profile's settings ([`WifiSecurity::from_settings`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WifiSecurity {
    /// WPA3 enterprise, Suite-B 192 bit.
    Wpa3SuiteB192,
    /// WPA3 personal (SAE).
    Sae,
    /// WPA2 enterprise (802.1X).
    Wpa2Eap,
    /// WPA2 personal (pre-shared key).
    Wpa2Psk,
    /// WPA enterprise (802.1X).
    WpaEap,
    /// WPA personal (pre-shared key).
    WpaPsk,
    /// WEP with a static key.
    StaticWep,
    /// WEP with dynamic keys (802.1X); only from a saved profile.
    DynamicWep,
    /// LEAP; only from a saved profile.
    Leap,
    /// Opportunistic wireless encryption: encrypted without a key.
    Owe,
    /// No encryption.
    Open,
    /// The security could not be told.
    Unknown,
}

impl WifiSecurity {
    /// The rule above.
    pub fn from_access_point(
        flags: ApFlags,
        wpa: ApSecurityFlags,
        rsn: ApSecurityFlags,
    ) -> WifiSecurity {
        if rsn.contains(ApSecurityFlags::KEY_MGMT_EAP_SUITE_B_192) {
            WifiSecurity::Wpa3SuiteB192
        } else if rsn.contains(ApSecurityFlags::KEY_MGMT_802_1X) {
            WifiSecurity::Wpa2Eap
        } else if wpa.contains(ApSecurityFlags::KEY_MGMT_802_1X) {
            WifiSecurity::WpaEap
        } else if rsn.contains(ApSecurityFlags::KEY_MGMT_PSK) {
            WifiSecurity::Wpa2Psk
        } else if rsn.contains(ApSecurityFlags::KEY_MGMT_SAE) {
            WifiSecurity::Sae
        } else if wpa.contains(ApSecurityFlags::KEY_MGMT_PSK) {
            WifiSecurity::WpaPsk
        } else if rsn.intersects(OWE_FLAGS) || wpa.intersects(OWE_FLAGS) {
            WifiSecurity::Owe
        } else if flags.contains(ApFlags::PRIVACY)
            && wpa == ApSecurityFlags::NONE
            && rsn == ApSecurityFlags::NONE
        {
            WifiSecurity::StaticWep
        } else {
            WifiSecurity::Open
        }
    }

    /// From a profile's `802-11-wireless-security` and `802-1x` settings
    /// (`nm-settings-dbus(5)`): no security setting → `Open`; `key-mgmt`
    /// `none` → `StaticWep`; `ieee8021x` → `DynamicWep`, or `Leap` with
    /// `auth-alg` `leap`; `wpa-psk` → `Wpa2Psk`, or `WpaPsk` when `proto`
    /// is exactly `["wpa"]`; `wpa-eap` → `Wpa2Eap`, or `WpaEap` when
    /// `proto` is exactly `["wpa"]`; `sae` → `Sae`; `owe` → `Owe`;
    /// `wpa-eap-suite-b-192` → `Wpa3SuiteB192`; anything else `Unknown`.
    pub fn from_settings(settings: &crate::settings::ConnectionSettings) -> WifiSecurity {
        const SECURITY: &str = "802-11-wireless-security";
        if !settings.map.contains_key(SECURITY) {
            return WifiSecurity::Open;
        }
        // `proto` exactly `["wpa"]` selects the old WPA1 protocol.
        let wpa_only = settings
            .get_strings(SECURITY, "proto")
            .is_some_and(|proto| proto.len() == 1 && proto[0] == "wpa");
        match settings.get_str(SECURITY, "key-mgmt").as_deref() {
            Some("none") => WifiSecurity::StaticWep,
            Some("ieee8021x") => {
                if settings.get_str(SECURITY, "auth-alg").as_deref() == Some("leap") {
                    WifiSecurity::Leap
                } else {
                    WifiSecurity::DynamicWep
                }
            }
            Some("wpa-psk") if wpa_only => WifiSecurity::WpaPsk,
            Some("wpa-psk") => WifiSecurity::Wpa2Psk,
            Some("wpa-eap") if wpa_only => WifiSecurity::WpaEap,
            Some("wpa-eap") => WifiSecurity::Wpa2Eap,
            Some("sae") => WifiSecurity::Sae,
            Some("owe") => WifiSecurity::Owe,
            Some("wpa-eap-suite-b-192") => WifiSecurity::Wpa3SuiteB192,
            _ => WifiSecurity::Unknown,
        }
    }

    /// Whether connecting needs a secret the user types (a PSK, SAE
    /// password or WEP key): `Sae`, `Wpa2Psk`, `WpaPsk`, `StaticWep`.
    pub fn needs_password(self) -> bool {
        matches!(
            self,
            WifiSecurity::Sae
                | WifiSecurity::Wpa2Psk
                | WifiSecurity::WpaPsk
                | WifiSecurity::StaticWep
        )
    }

    /// Whether this is an enterprise (802.1X) network: `Wpa3SuiteB192`,
    /// `Wpa2Eap`, `WpaEap`, `DynamicWep`, `Leap`.
    pub fn is_enterprise(self) -> bool {
        matches!(
            self,
            WifiSecurity::Wpa3SuiteB192
                | WifiSecurity::Wpa2Eap
                | WifiSecurity::WpaEap
                | WifiSecurity::DynamicWep
                | WifiSecurity::Leap
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{ConnectionSettings, owned, owned_str};

    const PSK: ApSecurityFlags = ApSecurityFlags::KEY_MGMT_PSK;
    const EAP: ApSecurityFlags = ApSecurityFlags::KEY_MGMT_802_1X;
    const SAE: ApSecurityFlags = ApSecurityFlags::KEY_MGMT_SAE;
    const NONE: ApSecurityFlags = ApSecurityFlags::NONE;

    fn security(flags: ApFlags, wpa: ApSecurityFlags, rsn: ApSecurityFlags) -> WifiSecurity {
        WifiSecurity::from_access_point(flags, wpa, rsn)
    }

    /// The precedence of the rule in [`WifiSecurity`]'s documentation.
    #[test]
    fn access_point_security_follows_the_precedence_table() {
        use WifiSecurity::*;
        let privacy = ApFlags::PRIVACY;
        let suite_b = ApSecurityFlags::KEY_MGMT_EAP_SUITE_B_192;
        assert_eq!(security(privacy, NONE, suite_b), Wpa3SuiteB192);
        // SUITE_B_192 wins over 802.1X in the same field.
        assert_eq!(
            security(privacy, NONE, ApSecurityFlags(suite_b.0 | EAP.0)),
            Wpa3SuiteB192
        );
        assert_eq!(security(privacy, NONE, EAP), Wpa2Eap);
        assert_eq!(security(privacy, EAP, NONE), WpaEap);
        // RSN 802.1X wins over WPA 802.1X.
        assert_eq!(security(privacy, EAP, EAP), Wpa2Eap);
        assert_eq!(security(privacy, NONE, PSK), Wpa2Psk);
        // PSK and SAE together (a WPA2/WPA3 transition network): `wpa-psk`.
        assert_eq!(
            security(privacy, NONE, ApSecurityFlags(PSK.0 | SAE.0)),
            Wpa2Psk
        );
        assert_eq!(security(privacy, NONE, SAE), Sae);
        assert_eq!(security(privacy, PSK, NONE), WpaPsk);
        // WPA-only 802.1X, not PSK.
        assert_eq!(
            security(privacy, ApSecurityFlags(EAP.0 | PSK.0), NONE),
            WpaEap
        );
        assert_eq!(
            security(ApFlags::NONE, NONE, ApSecurityFlags::KEY_MGMT_OWE),
            Owe
        );
        assert_eq!(
            security(ApFlags::NONE, NONE, ApSecurityFlags::KEY_MGMT_OWE_TM),
            Owe
        );
        assert_eq!(
            security(ApFlags::NONE, ApSecurityFlags::KEY_MGMT_OWE, NONE),
            Owe
        );
        // Privacy without any WPA or RSN flags: WEP.
        assert_eq!(security(privacy, NONE, NONE), StaticWep);
        // Privacy with flags that name nothing known is not WEP.
        assert_eq!(security(privacy, ApSecurityFlags::PAIR_CCMP, NONE), Open);
        assert_eq!(security(ApFlags::NONE, NONE, NONE), Open);
        assert_eq!(security(ApFlags::WPS, NONE, NONE), Open);
    }

    fn profile(
        key_mgmt: Option<&str>,
        extra: Vec<(&str, hypertk_dbus::zvariant::OwnedValue)>,
    ) -> ConnectionSettings {
        let mut settings = ConnectionSettings::default();
        settings.set("connection", "type", owned_str("802-11-wireless"));
        if let Some(key_mgmt) = key_mgmt {
            settings.set("802-11-wireless-security", "key-mgmt", owned_str(key_mgmt));
        }
        for (key, value) in extra {
            settings.set("802-11-wireless-security", key, value);
        }
        settings
    }

    /// `key-mgmt` values of `nm-settings-dbus(5)`.
    #[test]
    fn profile_security_follows_key_mgmt() {
        use WifiSecurity::*;
        let wpa_only = || {
            owned(hypertk_dbus::zvariant::Array::from(vec![String::from(
                "wpa",
            )]))
        };
        let rsn_only = || {
            owned(hypertk_dbus::zvariant::Array::from(vec![String::from(
                "rsn",
            )]))
        };
        // A security setting without `key-mgmt` names nothing known.
        assert_eq!(
            WifiSecurity::from_settings(&profile(None, vec![("proto", rsn_only())])),
            Unknown
        );
        // No security setting at all: an open network.
        let mut open = ConnectionSettings::default();
        open.set("connection", "type", owned_str("802-11-wireless"));
        assert_eq!(WifiSecurity::from_settings(&open), Open);
        assert_eq!(
            WifiSecurity::from_settings(&profile(Some("none"), vec![])),
            StaticWep
        );
        assert_eq!(
            WifiSecurity::from_settings(&profile(Some("ieee8021x"), vec![])),
            DynamicWep
        );
        assert_eq!(
            WifiSecurity::from_settings(&profile(
                Some("ieee8021x"),
                vec![("auth-alg", owned_str("leap"))]
            )),
            Leap
        );
        assert_eq!(
            WifiSecurity::from_settings(&profile(Some("wpa-psk"), vec![])),
            Wpa2Psk
        );
        assert_eq!(
            WifiSecurity::from_settings(&profile(Some("wpa-psk"), vec![("proto", wpa_only())])),
            WpaPsk
        );
        assert_eq!(
            WifiSecurity::from_settings(&profile(Some("wpa-psk"), vec![("proto", rsn_only())])),
            Wpa2Psk
        );
        assert_eq!(
            WifiSecurity::from_settings(&profile(Some("wpa-eap"), vec![])),
            Wpa2Eap
        );
        assert_eq!(
            WifiSecurity::from_settings(&profile(Some("wpa-eap"), vec![("proto", wpa_only())])),
            WpaEap
        );
        assert_eq!(
            WifiSecurity::from_settings(&profile(Some("sae"), vec![])),
            Sae
        );
        assert_eq!(
            WifiSecurity::from_settings(&profile(Some("owe"), vec![])),
            Owe
        );
        assert_eq!(
            WifiSecurity::from_settings(&profile(Some("wpa-eap-suite-b-192"), vec![])),
            Wpa3SuiteB192
        );
        assert_eq!(
            WifiSecurity::from_settings(&profile(Some("future"), vec![])),
            Unknown
        );
    }

    #[test]
    fn categories_of_a_security() {
        use WifiSecurity::*;
        for security in [Sae, Wpa2Psk, WpaPsk, StaticWep] {
            assert!(security.needs_password(), "{security:?}");
            assert!(!security.is_enterprise());
        }
        for security in [Wpa3SuiteB192, Wpa2Eap, WpaEap, DynamicWep, Leap] {
            assert!(security.is_enterprise(), "{security:?}");
            assert!(!security.needs_password());
        }
        for security in [Owe, Open, Unknown] {
            assert!(!security.needs_password() && !security.is_enterprise());
        }
    }

    /// The reasons of Quickshell's `ConnectionFailReason` table.
    #[test]
    fn failure_categories() {
        let table = [
            (7, ConnectionFailure::NoSecrets),
            (8, ConnectionFailure::WifiClientDisconnected),
            (9, ConnectionFailure::WifiClientFailed),
            (10, ConnectionFailure::WifiClientFailed),
            (11, ConnectionFailure::WifiAuthTimeout),
            (53, ConnectionFailure::WifiNetworkLost),
            (0, ConnectionFailure::Unknown),
            (39, ConnectionFailure::Unknown),
            (1234, ConnectionFailure::Unknown),
        ];
        for (reason, expected) in table {
            assert_eq!(
                ConnectionFailure::from_reason(DeviceStateReason(reason)),
                expected
            );
        }
    }

    #[test]
    fn enums_follow_the_dbus_values() {
        assert_eq!(NmState::from_u32(70), NmState::ConnectedGlobal);
        assert_eq!(NmState::from_u32(10), NmState::Asleep);
        assert_eq!(NmState::from_u32(5), NmState::Unknown);
        assert_eq!(Connectivity::from_u32(4), Connectivity::Full);
        assert_eq!(Connectivity::from_u32(2), Connectivity::Portal);
        for (value, expected) in [
            (1, DeviceType::Ethernet),
            (2, DeviceType::Wifi),
            (5, DeviceType::Bluetooth),
            (13, DeviceType::Bridge),
            (29, DeviceType::WireGuard),
            (32, DeviceType::Loopback),
            (99, DeviceType::Other(99)),
        ] {
            assert_eq!(DeviceType::from_u32(value), expected);
            assert_eq!(expected.to_u32(), value);
        }
        assert_eq!(DeviceState::from_u32(100), DeviceState::Activated);
        assert_eq!(DeviceState::from_u32(120), DeviceState::Failed);
        assert!(DeviceState::from_u32(40).is_connecting());
        assert!(DeviceState::from_u32(90).is_connecting());
        assert!(!DeviceState::from_u32(100).is_connecting());
        assert!(!DeviceState::from_u32(30).is_connecting());
        assert_eq!(ActiveState::from_u32(3), ActiveState::Deactivating);
        assert_eq!(ActiveState::Activated.nmcli_text(), "activated");
        assert_eq!(ActiveState::Deactivated.nmcli_text(), "deactivated");
        assert_eq!(VpnState::from_u32(5), VpnState::Activated);
        assert_eq!(WifiMode::from_u32(3), WifiMode::AccessPoint);
        assert!(WifiCapabilities(0x7ff).contains(WifiCapabilities::AP));
        assert!(!WifiCapabilities(0x3f).contains(WifiCapabilities::AP));
        assert!(ApFlags(0x3).contains(ApFlags::PRIVACY));
        assert!(ApSecurityFlags(0x188).intersects(PSK));
    }
}
