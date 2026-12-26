//! HyperTK, no upstream counterpart: connection settings (`a{sa{sv}}`),
//! written from `nm-settings-dbus(5)` (setting names, keys, D-Bus types)
//! and the QML shell's `Core/js/nmcliOutput.js` (which profiles the shell
//! makes, which values it checks).
//!
//! A profile's settings are a map from setting names (`connection`,
//! `802-11-wireless`, `802-11-wireless-security`, `802-1x`, `ipv4`,
//! `ipv6`, `vpn`, `wireguard`, ...) to maps of keys and variants. Secrets
//! are not part of `GetSettings`' answer; they come from `GetSecrets` (or a
//! secret agent) and go out in `Update`, `AddConnection` and
//! `AddAndActivateConnection`.
//!
//! The builders below make exactly the maps the service sends; the tests'
//! fake NetworkManager compares them key by key (types from
//! `nm-settings-dbus(5)`: `ssid` is `ay`, `autoconnect` `b`, `timestamp`
//! `t`, `mode`, `key-mgmt`, `psk`, `method`, `id`, `uuid`, `type`,
//! `interface-name` are `s`, `wep-key-type` is `u`).

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use hypertk_dbus::Secret;
use hypertk_dbus::zvariant::{Array, OwnedValue, Str, Value};

use crate::error::Error;
use crate::hotspot::HOTSPOT_CONNECTION_NAME;
use crate::types::WifiSecurity;

/// The D-Bus form: setting name → key → value.
pub type SettingsMap = BTreeMap<String, BTreeMap<String, OwnedValue>>;

/// The settings of one connection profile (without secrets unless they were
/// added on purpose). `Clone`; `Debug` hides the values of secret keys
/// (`psk`, `wep-key0` to `wep-key3`, `password`, `private-key`,
/// `preshared-key`, the `secrets` of `vpn`).
///
/// **Secrets in the map.** A D-Bus string variant keeps its text in a
/// shared buffer that `zvariant` offers no way to overwrite, so the values
/// of secret keys in `map` are not zeroed when the map is dropped, unlike a
/// [`Secret`]. What this crate can wipe, it does: a secret put in with
/// [`set_secret`](ConnectionSettings::set_secret), or by the builders
/// ([`wifi_station`](ConnectionSettings::wifi_station),
/// [`hotspot`](ConnectionSettings::hotspot)), is a variant whose buffer the
/// settings share with a guard, and the last copy of the settings (clones
/// share it) overwrites the buffer when it is dropped, or at once with
/// [`clear_secrets`](ConnectionSettings::clear_secrets). Read secrets out
/// with [`get_secret`](ConnectionSettings::get_secret) (a [`Secret`]), not
/// with `get_str` (a plain `String`). What stays out of reach: the buffers
/// `zbus` fills when it decodes a reply (the settings that
/// [`connection_secrets`](crate::NetworkManager::connection_secrets)
/// returns) and when it encodes a message, and a value put in with
/// [`set`](ConnectionSettings::set). Keep such settings only as long as
/// needed.
#[derive(Clone, Default)]
pub struct ConnectionSettings {
    /// The raw map.
    pub map: SettingsMap,
    /// The buffers of the secrets set with `set_secret`. Declared after
    /// `map`: the values are dropped first, so a guard that is the last
    /// owner of its buffer finds it unshared.
    wipe: Vec<SecretText>,
}

impl PartialEq for ConnectionSettings {
    fn eq(&self, other: &ConnectionSettings) -> bool {
        self.map == other.map
    }
}

impl std::fmt::Debug for ConnectionSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut settings = f.debug_map();
        for (setting, keys) in &self.map {
            settings.entry(&setting, &HiddenKeys(keys));
        }
        settings.finish()
    }
}

/// Keys whose values are secrets although [`SECRET_KEYS`] does not name them
/// (the raw 802.1X password, WireGuard's peers, which carry preshared keys,
/// and the other keys `nm-settings-dbus(5)` gives a `<key>-flags` secret
/// flag: the 802.1X certificate passwords, the GSM initial EPS bearer
/// password and the MACsec CAK).
const MORE_HIDDEN_KEYS: &[&str] = &[
    "password-raw",
    "peers",
    "ca-cert-password",
    "client-cert-password",
    "phase2-ca-cert-password",
    "phase2-client-cert-password",
    "initial-eps-bearer-password",
    "mka-cak",
];

/// One setting's keys for `Debug`: the values of secret keys are not shown.
struct HiddenKeys<'a>(&'a BTreeMap<String, OwnedValue>);

impl fmt::Debug for HiddenKeys<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut keys = f.debug_map();
        for (key, value) in self.0 {
            if is_secret_key(key) {
                keys.entry(key, &format_args!("<hidden>"));
            } else {
                keys.entry(key, &**value);
            }
        }
        keys.finish()
    }
}

/// An owned variant from anything that converts to a value (infallible
/// for the types used here: no file descriptors).
pub(crate) fn owned<'a>(value: impl Into<Value<'a>>) -> OwnedValue {
    value
        .into()
        .try_into_owned()
        .unwrap_or_else(|_| OwnedValue::from(false))
}

/// An `s` value.
pub(crate) fn owned_str(text: &str) -> OwnedValue {
    OwnedValue::from(Str::from(text.to_owned()))
}

/// An `ay` value.
pub(crate) fn owned_bytes(bytes: &[u8]) -> OwnedValue {
    owned(Array::from(bytes.to_vec()))
}

/// The text of a secret as the buffer of a D-Bus string variant that this
/// crate can overwrite: `zvariant` holds a string variant's text in an
/// `Arc<str>` and takes one without copying it, so the guard and the
/// variants made by [`value`](SecretText::value) share one buffer. When the
/// guard is the last owner (the variants are dropped, `zbus` has finished
/// encoding them), [`wipe`](SecretText::wipe) overwrites the buffer, and so
/// does dropping the guard. While the buffer is shared the guard cannot
/// touch it and the text stays as it is until the last owner lets go.
#[derive(Clone)]
pub(crate) struct SecretText {
    text: Arc<str>,
}

impl SecretText {
    /// Copies `text` into a new buffer.
    pub(crate) fn new(text: &str) -> SecretText {
        SecretText {
            text: Arc::from(text),
        }
    }

    /// A string that shares the buffer.
    pub(crate) fn shared_str(&self) -> Str<'static> {
        Str::from(Arc::clone(&self.text))
    }

    /// A string variant that shares the buffer.
    pub(crate) fn value(&self) -> OwnedValue {
        OwnedValue::from(self.shared_str())
    }

    /// Whether nothing else shares the buffer.
    pub(crate) fn is_unshared(&mut self) -> bool {
        Arc::get_mut(&mut self.text).is_some()
    }

    /// Overwrites the buffer with zeros when nothing else shares it and
    /// returns the zeroed bytes (callers drop them; tests look at them);
    /// `None` when the buffer is still shared or was wiped before.
    pub(crate) fn wipe(&mut self) -> Option<Arc<[u8]>> {
        // `get_mut` is the standard library's uniqueness check (no other
        // `Arc` and no `Weak`), and nothing can clone `self.text` while
        // `self` is borrowed mutably.
        if !self.is_unshared() || self.text.is_empty() {
            return None;
        }
        let text = std::mem::replace(&mut self.text, Arc::from(""));
        // The same allocation seen as bytes: a safe way to write to it.
        let mut bytes: Arc<[u8]> = Arc::from(text);
        let slice = Arc::get_mut(&mut bytes)?;
        slice.fill(0);
        std::hint::black_box(&*slice);
        Some(bytes)
    }
}

impl Drop for SecretText {
    fn drop(&mut self) {
        drop(self.wipe());
    }
}

/// Guards of secrets that were handed to `zbus` and are wiped when `zbus`
/// has let go of them ([`sweep`](WipeQueue::sweep) tries again).
#[derive(Default)]
pub(crate) struct WipeQueue {
    guards: RefCell<Vec<SecretText>>,
    /// How many buffers [`sweep`](WipeQueue::sweep) has overwritten.
    wiped: Cell<usize>,
}

impl WipeQueue {
    /// Takes over `guards`.
    pub(crate) fn push(&self, guards: Vec<SecretText>) {
        self.guards.borrow_mut().extend(guards);
    }

    /// Wipes the guards whose buffers are unshared now and returns how many
    /// are left.
    pub(crate) fn sweep(&self) -> usize {
        let mut guards = self.guards.borrow_mut();
        guards.retain_mut(|guard| {
            if guard.is_unshared() {
                if guard.wipe().is_some() {
                    self.wiped.set(self.wiped.get() + 1);
                }
                false
            } else {
                true
            }
        });
        guards.len()
    }

    /// How many buffers the sweeps have overwritten so far.
    #[cfg(test)]
    pub(crate) fn wiped(&self) -> usize {
        self.wiped.get()
    }
}

impl ConnectionSettings {
    /// Wraps a map from `GetSettings`.
    pub fn from_map(map: SettingsMap) -> ConnectionSettings {
        ConnectionSettings {
            map,
            wipe: Vec::new(),
        }
    }

    /// A value.
    pub fn get(&self, setting: &str, key: &str) -> Option<&OwnedValue> {
        self.map.get(setting)?.get(key)
    }

    /// A string value (`s`), as a plain `String` that is not cleared when
    /// it is dropped: read a secret with
    /// [`get_secret`](ConnectionSettings::get_secret) instead.
    pub fn get_str(&self, setting: &str, key: &str) -> Option<String> {
        self.get(setting, key)?
            .downcast_ref::<&str>()
            .ok()
            .map(str::to_owned)
    }

    /// A secret string value (`s`: `psk`, `wep-key0`, `password`, ...) as a
    /// [`Secret`], which is zeroed when it is dropped.
    pub fn get_secret(&self, setting: &str, key: &str) -> Option<Secret> {
        self.get(setting, key)?
            .downcast_ref::<&str>()
            .ok()
            .map(Secret::copy_from)
    }

    /// A boolean value (`b`).
    pub fn get_bool(&self, setting: &str, key: &str) -> Option<bool> {
        self.get(setting, key)?.downcast_ref::<bool>().ok()
    }

    /// An unsigned 64-bit value (`t`).
    pub fn get_u64(&self, setting: &str, key: &str) -> Option<u64> {
        let value = self.get(setting, key)?;
        value
            .downcast_ref::<u64>()
            .ok()
            .or_else(|| value.downcast_ref::<u32>().ok().map(u64::from))
    }

    /// A byte array (`ay`).
    pub fn get_bytes(&self, setting: &str, key: &str) -> Option<Vec<u8>> {
        let value = self.get(setting, key)?.try_clone().ok()?;
        Vec::<u8>::try_from(value).ok()
    }

    /// A string array (`as`).
    pub fn get_strings(&self, setting: &str, key: &str) -> Option<Vec<String>> {
        let value = self.get(setting, key)?.try_clone().ok()?;
        Vec::<String>::try_from(value).ok()
    }

    /// Sets a value (creating the setting).
    pub fn set(&mut self, setting: &str, key: &str, value: OwnedValue) {
        self.map
            .entry(setting.to_owned())
            .or_default()
            .insert(key.to_owned(), value);
    }

    /// Sets a secret string value (`psk`, `wep-key0`, `password`, ...): a
    /// variant whose buffer these settings overwrite when the last copy of
    /// them is dropped (see the type's documentation).
    pub fn set_secret(&mut self, setting: &str, key: &str, secret: &Secret) {
        let text = SecretText::new(secret.expose());
        self.set(setting, key, text.value());
        self.wipe.push(text);
    }

    /// Removes the values of every secret key ([`SECRET_KEYS`] and the
    /// other keys `Debug` hides) and overwrites the buffers of the secrets
    /// set with [`set_secret`](ConnectionSettings::set_secret) as far as
    /// nothing else shares them (a clone of these settings keeps its copy
    /// until it is dropped).
    pub fn clear_secrets(&mut self) {
        drop(self.wipe_secrets());
    }

    /// [`clear_secrets`](ConnectionSettings::clear_secrets), returning the
    /// buffers that were overwritten (for the tests).
    pub(crate) fn wipe_secrets(&mut self) -> Vec<Arc<[u8]>> {
        for keys in self.map.values_mut() {
            keys.retain(|key, _| !is_secret_key(key));
        }
        self.wipe.iter_mut().filter_map(SecretText::wipe).collect()
    }

    /// Removes a value.
    pub fn remove(&mut self, setting: &str, key: &str) {
        if let Some(keys) = self.map.get_mut(setting) {
            keys.remove(key);
        }
    }

    /// `connection.id`.
    pub fn id(&self) -> Option<String> {
        self.get_str("connection", "id")
    }

    /// `connection.uuid`.
    pub fn uuid(&self) -> Option<String> {
        self.get_str("connection", "uuid")
    }

    /// `connection.type` (`802-11-wireless`, `802-3-ethernet`, `vpn`,
    /// `wireguard`, ...: what nmcli prints in `TYPE`).
    pub fn connection_type(&self) -> Option<String> {
        self.get_str("connection", "type")
    }

    /// `connection.interface-name`.
    pub fn interface_name(&self) -> Option<String> {
        self.get_str("connection", "interface-name")
    }

    /// `connection.autoconnect` (default true when absent).
    pub fn autoconnect(&self) -> bool {
        self.get_bool("connection", "autoconnect").unwrap_or(true)
    }

    /// `connection.timestamp`: seconds of the last activation (0 when
    /// absent; nmcli's `TIMESTAMP`).
    pub fn timestamp(&self) -> u64 {
        self.get_u64("connection", "timestamp").unwrap_or(0)
    }

    /// `802-11-wireless.ssid`.
    pub fn ssid(&self) -> Option<Vec<u8>> {
        self.get_bytes("802-11-wireless", "ssid")
    }

    /// `802-11-wireless.mode` (`infrastructure` when absent and the profile
    /// is a Wi-Fi profile; `ap` for a hotspot).
    pub fn wifi_mode(&self) -> Option<String> {
        if let Some(mode) = self.get_str("802-11-wireless", "mode") {
            return Some(mode);
        }
        let is_wifi = self.connection_type().as_deref() == Some("802-11-wireless")
            || self.map.contains_key("802-11-wireless");
        is_wifi.then(|| String::from("infrastructure"))
    }

    /// `802-11-wireless-security.key-mgmt`.
    pub fn key_mgmt(&self) -> Option<String> {
        self.get_str("802-11-wireless-security", "key-mgmt")
    }

    /// `vpn.service-type` (e.g. `org.freedesktop.NetworkManager.openvpn`).
    pub fn vpn_service_type(&self) -> Option<String> {
        self.get_str("vpn", "service-type")
    }

    /// The settings of a Wi-Fi station profile for a new network, as
    /// [`NetworkManager::connect_wifi`](crate::NetworkManager::connect_wifi)
    /// sends them to `AddAndActivateConnection`:
    ///
    /// - `connection`: `type` `802-11-wireless`, `id` the SSID as text
    ///   (lossy UTF-8, as nmcli names the profile).
    /// - `802-11-wireless`: `ssid` (`ay`), `mode` `infrastructure`.
    /// - by `security`: `Open`: nothing more; `Owe`: `key-mgmt` `owe`;
    ///   `WpaPsk`/`Wpa2Psk`: `key-mgmt` `wpa-psk`, `psk`; `Sae`: `key-mgmt`
    ///   `sae`, `psk`; `StaticWep`: `key-mgmt` `none`, `wep-key0`,
    ///   `wep-key-type` 1 (a key: 5 or 13 ASCII characters, or 10 or 26 hex
    ///   digits) or 2 (a passphrase: anything else).
    ///
    /// Errors: `InvalidArgument` for an SSID of 0 or more than 32 bytes, a
    /// missing or invalid secret for a security that needs one
    /// ([`validate_wpa_passphrase`]: 8 to 63 printable ASCII characters or
    /// 64 hex digits for PSK and SAE; WEP: not empty), a secret given for
    /// `Open`/`Owe`, or an enterprise security (`is_enterprise`).
    pub fn wifi_station(
        ssid: &[u8],
        security: crate::types::WifiSecurity,
        secret: Option<&Secret>,
    ) -> Result<ConnectionSettings, Error> {
        station_settings(ssid, security, secret, false)
    }

    /// The settings of a new hotspot profile, as the QML shell's
    /// `hotspotAddCommand` and `hotspotSecretScript` make it (`nmcli
    /// connection add type wifi ifname <device> con-name Hotspot autoconnect
    /// no ssid <ssid> 802-11-wireless.mode ap ipv4.method shared`, then
    /// `802-11-wireless-security.key-mgmt wpa-psk` and `psk`), sent in one
    /// `AddConnection`:
    ///
    /// - `connection`: `id` [`HOTSPOT_CONNECTION_NAME`](crate::HOTSPOT_CONNECTION_NAME),
    ///   `type` `802-11-wireless`, `autoconnect` false, `interface-name`
    ///   `interface` (omitted when empty: any device, nmcli's `ifname *`).
    /// - `802-11-wireless`: `ssid`, `mode` `ap`.
    /// - `802-11-wireless-security`: `key-mgmt` `wpa-psk`, `psk`.
    /// - `ipv4`: `method` `shared`.
    ///
    /// Errors: `InvalidArgument` from [`validate_ssid`] and
    /// [`validate_hotspot_password`].
    pub fn hotspot(
        interface: &str,
        ssid: &str,
        password: &Secret,
    ) -> Result<ConnectionSettings, Error> {
        validate_ssid(ssid.as_bytes())?;
        validate_hotspot_password(password.expose())?;
        let mut settings = ConnectionSettings::default();
        settings.set("connection", "id", owned_str(HOTSPOT_CONNECTION_NAME));
        settings.set("connection", "type", owned_str("802-11-wireless"));
        settings.set("connection", "autoconnect", owned(false));
        if !interface.is_empty() {
            settings.set("connection", "interface-name", owned_str(interface));
        }
        settings.set("802-11-wireless", "ssid", owned_bytes(ssid.as_bytes()));
        settings.set("802-11-wireless", "mode", owned_str("ap"));
        settings.set(WIRELESS_SECURITY, "key-mgmt", owned_str("wpa-psk"));
        settings.set_secret(WIRELESS_SECURITY, "psk", password);
        settings.set("ipv4", "method", owned_str("shared"));
        Ok(settings)
    }
}

/// An SSID is 1 to 32 bytes (IEEE 802.11; the QML shell's `validSsid`
/// counts UTF-8 bytes).
pub fn validate_ssid(ssid: &[u8]) -> Result<(), Error> {
    if ssid.is_empty() || ssid.len() > 32 {
        return Err(Error::InvalidArgument(format!(
            "an SSID is 1 to 32 bytes, not {}",
            ssid.len()
        )));
    }
    Ok(())
}

/// A WPA passphrase: 8 to 63 printable ASCII characters (0x20 to 0x7e), or
/// 64 hex digits (a raw PSK) (IEEE 802.11i).
pub fn validate_wpa_passphrase(passphrase: &str) -> Result<(), Error> {
    if is_raw_psk(passphrase) || is_printable_passphrase(passphrase) {
        return Ok(());
    }
    Err(Error::InvalidArgument(String::from(
        "a WPA passphrase is 8 to 63 printable ASCII characters or 64 hex digits",
    )))
}

/// The hotspot's passphrase: 8 to 63 printable ASCII characters (the QML
/// shell's `validPassword`; no raw PSK).
pub fn validate_hotspot_password(password: &str) -> Result<(), Error> {
    if is_printable_passphrase(password) {
        return Ok(());
    }
    Err(Error::InvalidArgument(String::from(
        "a hotspot password is 8 to 63 printable ASCII characters",
    )))
}

/// 8 to 63 printable ASCII characters (0x20 to 0x7e).
fn is_printable_passphrase(text: &str) -> bool {
    (8..=63).contains(&text.len()) && text.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

/// 64 hex digits: a raw pre-shared key.
fn is_raw_psk(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

const WIRELESS_SECURITY: &str = "802-11-wireless-security";

/// The builder behind [`ConnectionSettings::wifi_station`]; with
/// `allow_missing_secret` a security that needs a secret may come without
/// one (the profile is then added without a key and NetworkManager asks the
/// secret agent when it activates it).
pub(crate) fn station_settings(
    ssid: &[u8],
    security: WifiSecurity,
    secret: Option<&Secret>,
    allow_missing_secret: bool,
) -> Result<ConnectionSettings, Error> {
    validate_ssid(ssid)?;
    if security.is_enterprise() {
        return Err(Error::InvalidArgument(String::from(
            "an enterprise network is connected only through a saved profile",
        )));
    }
    let mut settings = ConnectionSettings::default();
    settings.set("connection", "type", owned_str("802-11-wireless"));
    settings.set(
        "connection",
        "id",
        owned_str(&String::from_utf8_lossy(ssid)),
    );
    settings.set("802-11-wireless", "ssid", owned_bytes(ssid));
    settings.set("802-11-wireless", "mode", owned_str("infrastructure"));
    match security {
        WifiSecurity::Open | WifiSecurity::Owe => {
            if secret.is_some() {
                return Err(Error::InvalidArgument(String::from(
                    "this network takes no password",
                )));
            }
            if security == WifiSecurity::Owe {
                settings.set(WIRELESS_SECURITY, "key-mgmt", owned_str("owe"));
            }
        }
        WifiSecurity::WpaPsk | WifiSecurity::Wpa2Psk | WifiSecurity::Sae => {
            let key_mgmt = if security == WifiSecurity::Sae {
                "sae"
            } else {
                "wpa-psk"
            };
            settings.set(WIRELESS_SECURITY, "key-mgmt", owned_str(key_mgmt));
            match secret {
                Some(secret) => {
                    validate_wpa_passphrase(secret.expose())?;
                    settings.set_secret(WIRELESS_SECURITY, "psk", secret);
                }
                None if allow_missing_secret => {}
                None => {
                    return Err(Error::InvalidArgument(String::from(
                        "this network needs a password",
                    )));
                }
            }
        }
        WifiSecurity::StaticWep => {
            settings.set(WIRELESS_SECURITY, "key-mgmt", owned_str("none"));
            match secret {
                Some(secret) => {
                    let key = secret.expose();
                    if key.is_empty() {
                        return Err(Error::InvalidArgument(String::from(
                            "a WEP key is not empty",
                        )));
                    }
                    settings.set_secret(WIRELESS_SECURITY, "wep-key0", secret);
                    let key_type: u32 = if is_wep_key(key) { 1 } else { 2 };
                    settings.set(WIRELESS_SECURITY, "wep-key-type", owned(key_type));
                }
                None if allow_missing_secret => {}
                None => {
                    return Err(Error::InvalidArgument(String::from(
                        "this network needs a WEP key",
                    )));
                }
            }
        }
        _ => {
            return Err(Error::InvalidArgument(String::from(
                "the network's security is not known",
            )));
        }
    }
    Ok(settings)
}

/// A WEP key proper: 5 or 13 ASCII characters, or 10 or 26 hex digits (any
/// other text is a passphrase NetworkManager hashes into a key).
fn is_wep_key(text: &str) -> bool {
    matches!(text.len(), 5 | 13) && text.is_ascii()
        || matches!(text.len(), 10 | 26) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Whether the value of this key is a secret (the keys `Debug` hides).
fn is_secret_key(key: &str) -> bool {
    SECRET_KEYS.contains(&key) || MORE_HIDDEN_KEYS.contains(&key)
}

/// The keys whose values are secrets (`Debug` hides them; the agent sends
/// them only in a `GetSecrets` reply).
pub const SECRET_KEYS: &[&str] = &[
    "psk",
    "wep-key0",
    "wep-key1",
    "wep-key2",
    "wep-key3",
    "leap-password",
    "password",
    "private-key-password",
    "phase2-private-key-password",
    "pin",
    "private-key",
    "preshared-key",
    "secrets",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn secret(text: &str) -> Secret {
        Secret::copy_from(text)
    }

    /// IEEE 802.11: an SSID is 1 to 32 bytes; the QML's `validSsid` counts
    /// UTF-8 bytes.
    #[test]
    fn ssid_length_counts_bytes() {
        assert!(validate_ssid(&[b'a'; 32]).is_ok());
        assert!(validate_ssid(&[b'a'; 33]).is_err());
        assert!(validate_ssid(b"").is_err());
        // 16 two-byte characters fit, 17 do not.
        assert!(validate_ssid("ż".repeat(16).as_bytes()).is_ok());
        assert!(validate_ssid("ż".repeat(17).as_bytes()).is_err());
        assert!(validate_ssid("ż".repeat(16).as_bytes()).is_ok());
        assert!(validate_ssid(&[0xff; 32]).is_ok());
    }

    /// IEEE 802.11i: 8 to 63 printable ASCII characters or 64 hex digits.
    #[test]
    fn wpa_passphrase_limits() {
        assert!(validate_wpa_passphrase(&"a".repeat(8)).is_ok());
        assert!(validate_wpa_passphrase(&"a".repeat(63)).is_ok());
        assert!(validate_wpa_passphrase(&"a".repeat(7)).is_err());
        // 64 printable characters that are not all hex digits.
        assert!(validate_wpa_passphrase(&"g".repeat(64)).is_err());
        assert!(validate_wpa_passphrase(&"abcdef0123456789".repeat(4)).is_ok());
        assert!(validate_wpa_passphrase(&"ABCDEF0123456789".repeat(4)).is_ok());
        assert!(validate_wpa_passphrase("pass\tword1").is_err());
        assert!(validate_wpa_passphrase("pass\u{7f}word1").is_err());
        assert!(validate_wpa_passphrase("pässword12").is_err());
        assert!(validate_wpa_passphrase("with spaces ok").is_ok());
    }

    #[test]
    fn hotspot_password_limits() {
        assert!(validate_hotspot_password("password123").is_ok());
        assert!(validate_hotspot_password(&"a".repeat(63)).is_ok());
        assert!(validate_hotspot_password("short").is_err());
        // A raw PSK is not a hotspot password.
        assert!(validate_hotspot_password(&"abcdef0123456789".repeat(4)).is_err());
        assert!(validate_hotspot_password("tab\there!!").is_err());
    }

    #[test]
    fn errors_do_not_contain_the_secret() {
        for error in [
            validate_wpa_passphrase("p\tw").unwrap_err(),
            validate_hotspot_password("p\tw").unwrap_err(),
            ConnectionSettings::wifi_station(b"x", WifiSecurity::Open, Some(&secret("p\tw")))
                .unwrap_err(),
        ] {
            assert!(!error.to_string().contains("p\tw"), "{error}");
        }
    }

    #[test]
    fn station_profiles_follow_nm_settings_dbus() {
        let open = ConnectionSettings::wifi_station(b"Cafe", WifiSecurity::Open, None).unwrap();
        assert_eq!(open.connection_type().as_deref(), Some("802-11-wireless"));
        assert_eq!(open.id().as_deref(), Some("Cafe"));
        assert_eq!(open.ssid().as_deref(), Some(&b"Cafe"[..]));
        assert_eq!(open.wifi_mode().as_deref(), Some("infrastructure"));
        assert!(!open.map.contains_key("802-11-wireless-security"));

        let owe = ConnectionSettings::wifi_station(b"Free", WifiSecurity::Owe, None).unwrap();
        assert_eq!(owe.key_mgmt().as_deref(), Some("owe"));

        let psk = ConnectionSettings::wifi_station(
            b"Home",
            WifiSecurity::Wpa2Psk,
            Some(&secret("password1")),
        )
        .unwrap();
        assert_eq!(psk.key_mgmt().as_deref(), Some("wpa-psk"));
        assert_eq!(
            psk.get_str("802-11-wireless-security", "psk").as_deref(),
            Some("password1")
        );
        let sae = ConnectionSettings::wifi_station(
            b"New3",
            WifiSecurity::Sae,
            Some(&secret("password1")),
        )
        .unwrap();
        assert_eq!(sae.key_mgmt().as_deref(), Some("sae"));

        // WEP: a key of 5 or 13 characters or 10 or 26 hex digits is a key
        // (type 1), anything else a passphrase (type 2).
        for (text, key_type) in [
            ("abcde", 1u64),
            ("abcdefghijklm", 1),
            ("0123456789", 1),
            ("0123456789abcdef0123456789", 1),
            ("abcdef", 2),
            ("my long passphrase", 2),
            ("0123456789a", 2),
        ] {
            let wep = ConnectionSettings::wifi_station(
                b"Old",
                WifiSecurity::StaticWep,
                Some(&secret(text)),
            )
            .unwrap();
            assert_eq!(wep.key_mgmt().as_deref(), Some("none"));
            assert_eq!(
                wep.get_str("802-11-wireless-security", "wep-key0")
                    .as_deref(),
                Some(text)
            );
            assert_eq!(
                wep.get_u64("802-11-wireless-security", "wep-key-type"),
                Some(key_type),
                "{text}"
            );
        }
    }

    #[test]
    fn station_profiles_are_checked() {
        let bad = |ssid: &[u8], security, text: Option<&str>| {
            let text = text.map(Secret::copy_from);
            matches!(
                ConnectionSettings::wifi_station(ssid, security, text.as_ref()),
                Err(Error::InvalidArgument(_))
            )
        };
        assert!(bad(b"", WifiSecurity::Open, None));
        assert!(bad(&[b'a'; 33], WifiSecurity::Open, None));
        assert!(bad(b"x", WifiSecurity::Open, Some("password1")));
        assert!(bad(b"x", WifiSecurity::Owe, Some("password1")));
        assert!(bad(b"x", WifiSecurity::Wpa2Psk, None));
        assert!(bad(b"x", WifiSecurity::Wpa2Psk, Some("short")));
        assert!(bad(b"x", WifiSecurity::Sae, Some("short")));
        assert!(bad(b"x", WifiSecurity::StaticWep, Some("")));
        assert!(bad(b"x", WifiSecurity::Wpa2Eap, Some("password1")));
        assert!(bad(b"x", WifiSecurity::Wpa3SuiteB192, None));
        assert!(bad(b"x", WifiSecurity::DynamicWep, None));
        assert!(bad(b"x", WifiSecurity::Unknown, None));
        // The lenient form behind `connect_wifi` allows a missing secret.
        let lenient = station_settings(b"x", WifiSecurity::Wpa2Psk, None, true).unwrap();
        assert_eq!(lenient.key_mgmt().as_deref(), Some("wpa-psk"));
        assert!(lenient.get_str("802-11-wireless-security", "psk").is_none());
        assert!(
            station_settings(b"x", WifiSecurity::Wpa2Psk, Some(&secret("short")), true).is_err()
        );
    }

    #[test]
    fn hotspot_profiles_follow_the_qml_shells_nmcli_command() {
        let hotspot =
            ConnectionSettings::hotspot("wlan0", "MyHotspot", &secret("password123")).unwrap();
        assert_eq!(hotspot.id().as_deref(), Some("Hotspot"));
        assert_eq!(
            hotspot.connection_type().as_deref(),
            Some("802-11-wireless")
        );
        assert!(!hotspot.autoconnect());
        assert_eq!(hotspot.interface_name().as_deref(), Some("wlan0"));
        assert_eq!(hotspot.ssid().as_deref(), Some(&b"MyHotspot"[..]));
        assert_eq!(hotspot.wifi_mode().as_deref(), Some("ap"));
        assert_eq!(hotspot.key_mgmt().as_deref(), Some("wpa-psk"));
        assert_eq!(
            hotspot
                .get_str("802-11-wireless-security", "psk")
                .as_deref(),
            Some("password123")
        );
        assert_eq!(hotspot.get_str("ipv4", "method").as_deref(), Some("shared"));
        // `ifname *`: any device.
        let any = ConnectionSettings::hotspot("", "MyHotspot", &secret("password123")).unwrap();
        assert!(any.interface_name().is_none());
        assert!(
            ConnectionSettings::hotspot("wlan0", &"x".repeat(33), &secret("password123")).is_err()
        );
        assert!(ConnectionSettings::hotspot("wlan0", "x", &secret("short")).is_err());
    }

    #[test]
    fn getters_read_the_typed_values() {
        let mut settings = ConnectionSettings::default();
        assert!(settings.autoconnect());
        assert_eq!(settings.timestamp(), 0);
        settings.set("connection", "autoconnect", owned(false));
        settings.set("connection", "timestamp", owned(1_700_000_000u64));
        settings.set("connection", "id", owned_str("x"));
        settings.set("802-11-wireless", "ssid", owned_bytes(b"abc"));
        assert!(!settings.autoconnect());
        assert_eq!(settings.timestamp(), 1_700_000_000);
        assert_eq!(settings.id().as_deref(), Some("x"));
        assert_eq!(
            settings.get_bytes("802-11-wireless", "ssid"),
            Some(b"abc".to_vec())
        );
        // A wrong type reads as absent.
        assert_eq!(settings.get_str("connection", "timestamp"), None);
        assert_eq!(settings.get_bool("connection", "id"), None);
        assert_eq!(settings.get_u64("connection", "id"), None);
        // The Wi-Fi setting is there: a station unless it says `ap`.
        assert_eq!(settings.wifi_mode().as_deref(), Some("infrastructure"));
        settings.remove("connection", "id");
        assert_eq!(settings.id(), None);
        assert_eq!(ConnectionSettings::default().wifi_mode(), None);
        settings.set("802-11-wireless", "mode", owned_str("ap"));
        assert_eq!(settings.wifi_mode().as_deref(), Some("ap"));
    }

    #[test]
    fn debug_hides_secret_values() {
        let mut settings = ConnectionSettings::default();
        settings.set("802-11-wireless-security", "key-mgmt", owned_str("wpa-psk"));
        for key in SECRET_KEYS {
            settings.set("x", key, owned_str("topsecret"));
        }
        settings.set("802-1x", "password-raw", owned_str("topsecret"));
        settings.set("wireguard", "peers", owned_str("topsecret"));
        // Every other key with a secret flag in nm-settings-dbus(5).
        for key in [
            "ca-cert-password",
            "client-cert-password",
            "phase2-ca-cert-password",
            "phase2-client-cert-password",
        ] {
            settings.set("802-1x", key, owned_str("topsecret"));
        }
        settings.set("gsm", "initial-eps-bearer-password", owned_str("topsecret"));
        settings.set("macsec", "mka-cak", owned_str("topsecret"));
        settings.set("x", "visible", owned_str("shown"));
        let text = format!("{settings:?}");
        assert!(!text.contains("topsecret"), "{text}");
        assert!(text.contains("wpa-psk") && text.contains("shown"));
    }

    /// The guard overwrites the buffer it shares with its variants once it
    /// is the last owner, and not before.
    #[test]
    fn a_secret_text_is_overwritten_when_it_is_unshared() {
        let mut text = SecretText::new("hunter22");
        let value = text.value();
        assert_eq!(value.downcast_ref::<&str>().unwrap(), "hunter22");
        assert!(!text.is_unshared());
        assert!(text.wipe().is_none());
        // Still intact: the variant is in use.
        assert_eq!(value.downcast_ref::<&str>().unwrap(), "hunter22");
        drop(value);
        let wiped = text.wipe().expect("unshared");
        assert_eq!(&*wiped, [0u8; 8]);
        // Nothing left to wipe.
        assert!(text.wipe().is_none());
    }

    /// The builders put their secret in a buffer the settings can wipe, and
    /// `clear_secrets` removes the values and overwrites the buffer.
    #[test]
    fn built_profiles_wipe_their_secrets() {
        let mut hotspot =
            ConnectionSettings::hotspot("wlan0", "MyHotspot", &secret("pass1234")).unwrap();
        assert_eq!(
            hotspot
                .get_secret(WIRELESS_SECURITY, "psk")
                .unwrap()
                .expose(),
            "pass1234"
        );
        let wiped = hotspot.wipe_secrets();
        assert_eq!(wiped.len(), 1);
        assert_eq!(&*wiped[0], [0u8; 8]);
        assert!(hotspot.get(WIRELESS_SECURITY, "psk").is_none());
        // The rest of the profile stays.
        assert_eq!(hotspot.get_str("ipv4", "method").as_deref(), Some("shared"));

        let mut wep = ConnectionSettings::wifi_station(
            b"Cafe",
            WifiSecurity::StaticWep,
            Some(&secret("abcde")),
        )
        .unwrap();
        let wiped = wep.wipe_secrets();
        assert_eq!(wiped.len(), 1);
        assert_eq!(&*wiped[0], [0u8; 5]);
        assert!(wep.get_secret(WIRELESS_SECURITY, "wep-key0").is_none());

        let mut open = ConnectionSettings::wifi_station(b"Cafe", WifiSecurity::Open, None).unwrap();
        assert!(open.wipe_secrets().is_empty());
    }

    /// A clone shares the buffer: the last copy overwrites it.
    #[test]
    fn the_last_clone_wipes_the_shared_secret() {
        let mut first = ConnectionSettings::hotspot("", "MyHotspot", &secret("pass1234")).unwrap();
        let second = first.clone();
        assert_eq!(second, first);
        assert!(first.wipe_secrets().is_empty(), "the clone still uses it");
        drop(second);
        let wiped = first.wipe_secrets();
        assert_eq!(wiped.len(), 1);
        assert_eq!(&*wiped[0], [0u8; 8]);
    }

    /// `set_secret` and `get_secret` round-trip, and `clear_secrets` also
    /// drops values that came from outside (`set`, a decoded reply).
    #[test]
    fn secrets_are_read_and_cleared_through_their_own_methods() {
        let mut settings = ConnectionSettings::default();
        settings.set_secret("802-1x", "password", &secret("pw1"));
        settings.set("802-1x", "private-key-password", owned_str("pw2"));
        settings.set("802-1x", "identity", owned_str("anna"));
        assert_eq!(
            settings.get_secret("802-1x", "password").unwrap().expose(),
            "pw1"
        );
        assert_eq!(
            settings
                .get_secret("802-1x", "private-key-password")
                .unwrap()
                .expose(),
            "pw2"
        );
        assert!(settings.get_secret("802-1x", "missing").is_none());
        settings.clear_secrets();
        assert!(settings.get_secret("802-1x", "password").is_none());
        assert!(
            settings
                .get_secret("802-1x", "private-key-password")
                .is_none()
        );
        assert_eq!(
            settings.get_str("802-1x", "identity").as_deref(),
            Some("anna")
        );
    }

    /// The queue keeps a guard while zbus still holds the buffer and wipes
    /// it afterwards.
    #[test]
    fn the_wipe_queue_waits_for_the_last_user() {
        let queue = WipeQueue::default();
        let text = SecretText::new("hunter22");
        let in_flight = text.value();
        queue.push(vec![text]);
        assert_eq!(queue.sweep(), 1);
        assert_eq!(queue.wiped(), 0);
        drop(in_flight);
        assert_eq!(queue.sweep(), 0);
        assert_eq!(queue.wiped(), 1);
    }
}
