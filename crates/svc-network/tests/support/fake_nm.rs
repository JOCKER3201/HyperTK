//! HyperTK, no upstream counterpart: a fake NetworkManager for the tests of
//! `hypertk-svc-network`, written from the installed interface descriptions
//! (`org.freedesktop.NetworkManager*.xml`: names, signatures, property
//! types) and `nm-settings-dbus(5)`.
//!
//! The fake owns `org.freedesktop.NetworkManager` on a private bus with a
//! blocking connection and answers every method call on a thread of its own:
//! `org.freedesktop.DBus.ObjectManager` at `/org/freedesktop`, the standard
//! `Properties` interface, `Peer`, and the NetworkManager methods the
//! service calls. Every call is recorded (the message included, so a test
//! can read the arguments with the types the XML gives them). The state is
//! a plain table of objects, interfaces and properties that a test changes
//! with [`FakeNm::set_property`], [`FakeNm::add_object`] and friends, which
//! also emit the signals NetworkManager emits.

#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use hypertk_dbus::testing::PrivateBus;
use hypertk_dbus::zvariant::{Array, ObjectPath, OwnedObjectPath, OwnedValue, Str, Value};
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type as MessageType;

pub const NM_NAME: &str = "org.freedesktop.NetworkManager";
pub const NM: &str = "/org/freedesktop/NetworkManager";
pub const MANAGER: &str = "org.freedesktop.NetworkManager";
pub const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
pub const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
pub const WIRED: &str = "org.freedesktop.NetworkManager.Device.Wired";
pub const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
pub const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
pub const VPN: &str = "org.freedesktop.NetworkManager.VPN.Connection";
pub const IP4: &str = "org.freedesktop.NetworkManager.IP4Config";
pub const SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
pub const PROFILE: &str = "org.freedesktop.NetworkManager.Settings.Connection";
pub const AGENT_MANAGER: &str = "org.freedesktop.NetworkManager.AgentManager";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";
const OBJECT_MANAGER_PATH: &str = "/org/freedesktop";

pub type Props = BTreeMap<String, OwnedValue>;
pub type Interfaces = BTreeMap<String, Props>;
/// An access point of the fixture: SSID, strength, flags, WPA flags, RSN
/// flags, BSSID.
type ApRow<'a> = (&'a [u8], u8, u32, u32, u32, &'a str);
pub type SettingsMap = BTreeMap<String, BTreeMap<String, OwnedValue>>;

// ---- paths of the fixture ---------------------------------------------------

pub fn device(n: u32) -> String {
    format!("{NM}/Devices/{n}")
}
pub fn ap(n: u32) -> String {
    format!("{NM}/AccessPoint/{n}")
}
pub fn active(n: u32) -> String {
    format!("{NM}/ActiveConnection/{n}")
}
pub fn profile(n: u32) -> String {
    format!("{NM}/Settings/{n}")
}
pub fn ip4(n: u32) -> String {
    format!("{NM}/IP4Config/{n}")
}
pub fn uuid(n: u32) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}
pub const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
pub const AGENT_MANAGER_PATH: &str = "/org/freedesktop/NetworkManager/AgentManager";

// ---- value helpers ----------------------------------------------------------

pub fn v<'a>(value: impl Into<Value<'a>>) -> OwnedValue {
    value.into().try_into_owned().unwrap()
}
pub fn s(text: &str) -> OwnedValue {
    OwnedValue::from(Str::from(text.to_owned()))
}
pub fn op(path: &str) -> OwnedValue {
    OwnedValue::from(ObjectPath::try_from(path.to_owned()).unwrap())
}
pub fn ao(paths: &[String]) -> OwnedValue {
    let paths: Vec<ObjectPath<'static>> = paths
        .iter()
        .map(|path| ObjectPath::try_from(path.clone()).unwrap())
        .collect();
    v(Array::from(paths))
}
pub fn ay(bytes: &[u8]) -> OwnedValue {
    v(Array::from(bytes.to_vec()))
}
pub fn props(list: Vec<(&str, OwnedValue)>) -> Props {
    list.into_iter()
        .map(|(k, val)| (k.to_owned(), val))
        .collect()
}
pub fn settings(list: Vec<(&str, Vec<(&str, OwnedValue)>)>) -> SettingsMap {
    list.into_iter()
        .map(|(name, keys)| (name.to_owned(), props(keys)))
        .collect()
}
pub fn strings(list: &[&str]) -> OwnedValue {
    v(Array::from(
        list.iter().map(|text| text.to_string()).collect::<Vec<_>>(),
    ))
}

// ---- the fake ---------------------------------------------------------------

/// One call the fake received.
#[derive(Clone)]
pub struct Recorded {
    pub path: String,
    pub interface: String,
    pub member: String,
    pub sender: String,
    pub message: zbus::Message,
}

impl Recorded {
    /// The call's arguments as `T`.
    pub fn args<T>(&self) -> T
    where
        T: serde::de::DeserializeOwned + hypertk_dbus::zvariant::Type,
    {
        self.message.body().deserialize::<T>().unwrap()
    }
}

#[derive(Default)]
struct State {
    objects: BTreeMap<String, Interfaces>,
    /// `GetSettings` of the profiles.
    profiles: BTreeMap<String, SettingsMap>,
    /// `GetSecrets` of the profiles: profile path, setting name → keys.
    secrets: BTreeMap<(String, String), SettingsMap>,
    calls: Vec<Recorded>,
    next_profile: u32,
    next_active: u32,
}

pub struct FakeNm {
    pub connection: Connection,
    state: Arc<Mutex<State>>,
    thread: Option<JoinHandle<()>>,
}

impl FakeNm {
    /// Starts the fake on `bus` with the contract's fixture.
    pub fn start(bus: &PrivateBus) -> FakeNm {
        let connection = bus.blocking_connection().unwrap();
        let state = Arc::new(Mutex::new(State::default()));
        let fake = FakeNm::with_connection(connection, state);
        fake.load_fixture();
        fake.take_name();
        fake
    }

    fn with_connection(connection: Connection, state: Arc<Mutex<State>>) -> FakeNm {
        // The message iterator is created before the name is requested, so
        // that no call is missed.
        let messages = MessageIterator::from(&connection);
        let worker = connection.clone();
        let shared = state.clone();
        let thread = std::thread::spawn(move || {
            for message in messages {
                let Ok(message) = message else { continue };
                if message.message_type() != MessageType::MethodCall {
                    continue;
                }
                handle(&worker, &shared, message);
            }
        });
        FakeNm {
            connection,
            state,
            thread: Some(thread),
        }
    }

    pub fn take_name(&self) {
        self.connection.request_name(NM_NAME).unwrap();
    }

    pub fn release_name(&self) {
        self.connection.release_name(NM_NAME).unwrap();
    }

    pub fn unique_name(&self) -> String {
        self.connection.unique_name().unwrap().to_string()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    // ---- recorded calls ---------------------------------------------------

    pub fn calls(&self) -> Vec<Recorded> {
        self.lock().calls.clone()
    }

    /// The calls of one member (any path), in order.
    pub fn calls_of(&self, member: &str) -> Vec<Recorded> {
        self.calls()
            .into_iter()
            .filter(|call| call.member == member)
            .collect()
    }

    pub fn count(&self, member: &str) -> usize {
        self.calls_of(member).len()
    }

    pub fn clear_calls(&self) {
        self.lock().calls.clear();
    }

    // ---- state ------------------------------------------------------------

    pub fn property(&self, path: &str, interface: &str, name: &str) -> Option<OwnedValue> {
        self.lock()
            .objects
            .get(path)?
            .get(interface)?
            .get(name)?
            .try_clone()
            .ok()
    }

    pub fn set_profile_settings(&self, path: &str, settings: SettingsMap) {
        self.lock().profiles.insert(path.to_owned(), settings);
    }

    pub fn profile_settings(&self, path: &str) -> Option<SettingsMap> {
        self.lock().profiles.get(path).cloned()
    }

    pub fn set_secrets(&self, path: &str, setting: &str, secrets: SettingsMap) {
        self.lock()
            .secrets
            .insert((path.to_owned(), setting.to_owned()), secrets);
    }

    /// Changes a property and emits `PropertiesChanged`.
    pub fn set_property(&self, path: &str, interface: &str, name: &str, value: OwnedValue) {
        {
            let mut state = self.lock();
            state
                .objects
                .entry(path.to_owned())
                .or_default()
                .entry(interface.to_owned())
                .or_default()
                .insert(name.to_owned(), value.try_clone().unwrap());
        }
        let changed: HashMap<&str, Value<'_>> = [(name, Value::from(value))].into_iter().collect();
        self.connection
            .emit_signal(
                None::<&str>,
                path,
                PROPERTIES,
                "PropertiesChanged",
                &(interface, changed, Vec::<&str>::new()),
            )
            .unwrap();
    }

    /// Adds an object and emits `InterfacesAdded`.
    pub fn add_object(&self, path: &str, interfaces: Interfaces) {
        let copy = clone_interfaces(&interfaces);
        self.lock().objects.insert(path.to_owned(), interfaces);
        let path = OwnedObjectPath::try_from(path.to_owned()).unwrap();
        self.connection
            .emit_signal(
                None::<&str>,
                OBJECT_MANAGER_PATH,
                OBJECT_MANAGER,
                "InterfacesAdded",
                &(path, copy),
            )
            .unwrap();
    }

    /// Removes an object and emits `InterfacesRemoved`.
    pub fn remove_object(&self, path: &str) {
        let removed = self.lock().objects.remove(path);
        let names: Vec<String> = removed
            .map(|interfaces| interfaces.keys().cloned().collect())
            .unwrap_or_default();
        let path = OwnedObjectPath::try_from(path.to_owned()).unwrap();
        self.connection
            .emit_signal(
                None::<&str>,
                OBJECT_MANAGER_PATH,
                OBJECT_MANAGER,
                "InterfacesRemoved",
                &(path, names),
            )
            .unwrap();
    }

    /// Adds a profile (object, settings) and emits `NewConnection`, the
    /// object's `InterfacesAdded`, and a `Connections` change.
    pub fn add_profile(&self, n: u32, settings: SettingsMap) {
        let path = profile(n);
        self.lock().profiles.insert(path.clone(), settings);
        self.add_object(
            &path,
            BTreeMap::from([(
                PROFILE.to_owned(),
                props(vec![
                    ("Unsaved", v(false)),
                    ("Flags", v(0u32)),
                    ("Filename", s("/nm/test.nmconnection")),
                ]),
            )]),
        );
        let mut list = self.path_list(SETTINGS_PATH, SETTINGS, "Connections");
        list.push(path.clone());
        self.set_property(SETTINGS_PATH, SETTINGS, "Connections", ao(&list));
        self.connection
            .emit_signal(
                None::<&str>,
                SETTINGS_PATH,
                SETTINGS,
                "NewConnection",
                &OwnedObjectPath::try_from(path).unwrap(),
            )
            .unwrap();
    }

    pub fn path_list(&self, path: &str, interface: &str, name: &str) -> Vec<String> {
        self.property(path, interface, name)
            .map(|value| {
                Vec::<OwnedObjectPath>::try_from(value)
                    .unwrap()
                    .into_iter()
                    .map(|path| path.as_str().to_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Changes a profile's settings and emits `Updated`.
    pub fn update_profile(&self, path: &str, settings: SettingsMap) {
        self.lock().profiles.insert(path.to_owned(), settings);
        self.emit(path, PROFILE, "Updated", &());
    }

    pub fn emit<B>(&self, path: &str, interface: &str, member: &str, body: &B)
    where
        B: serde::Serialize + hypertk_dbus::zvariant::DynamicType,
    {
        self.connection
            .emit_signal(None::<&str>, path, interface, member, body)
            .unwrap();
    }

    /// Adds an active connection (as NetworkManager does when it activates
    /// a profile): the object, and `ActiveConnections` of the manager.
    pub fn add_active(&self, n: u32, profile_n: u32, state: u32, device_n: Option<u32>, vpn: bool) {
        let settings = self.profile_settings(&profile(profile_n)).unwrap();
        let get = |key: &str| -> String {
            settings
                .get("connection")
                .and_then(|keys| keys.get(key))
                .and_then(|value| value.downcast_ref::<&str>().ok())
                .map(str::to_owned)
                .unwrap_or_default()
        };
        let devices: Vec<String> = device_n.map(device).into_iter().collect();
        let mut interfaces = BTreeMap::from([(
            ACTIVE.to_owned(),
            props(vec![
                ("Connection", op(&profile(profile_n))),
                ("SpecificObject", op("/")),
                ("Id", s(&get("id"))),
                ("Uuid", s(&get("uuid"))),
                ("Type", s(&get("type"))),
                ("Devices", ao(&devices)),
                ("State", v(state)),
                ("StateFlags", v(0u32)),
                ("Default", v(false)),
                ("Vpn", v(vpn)),
            ]),
        )]);
        if vpn {
            interfaces.insert(
                VPN.to_owned(),
                props(vec![("VpnState", v(0u32)), ("Banner", s(""))]),
            );
        }
        self.add_object(&active(n), interfaces);
        let mut list = self.path_list(NM, MANAGER, "ActiveConnections");
        list.push(active(n));
        self.set_property(NM, MANAGER, "ActiveConnections", ao(&list));
    }

    pub fn remove_active(&self, n: u32) {
        let mut list = self.path_list(NM, MANAGER, "ActiveConnections");
        list.retain(|path| *path != active(n));
        self.set_property(NM, MANAGER, "ActiveConnections", ao(&list));
        self.remove_object(&active(n));
    }

    // ---- the fixture ------------------------------------------------------

    fn load_fixture(&self) {
        let mut state = self.lock();
        state.next_profile = 100;
        state.next_active = 100;
        let objects = &mut state.objects;
        let devices = [device(1), device(2)];
        let actives = [active(1), active(2)];
        let profiles: Vec<String> = (1..=5).map(profile).collect();
        objects.insert(
            NM.to_owned(),
            BTreeMap::from([(
                MANAGER.to_owned(),
                props(vec![
                    ("State", v(70u32)),
                    ("Connectivity", v(4u32)),
                    ("NetworkingEnabled", v(true)),
                    ("WirelessEnabled", v(true)),
                    ("WirelessHardwareEnabled", v(true)),
                    ("Devices", ao(&devices)),
                    ("ActiveConnections", ao(&actives)),
                    ("PrimaryConnection", op(&active(2))),
                    ("PrimaryConnectionType", s("802-3-ethernet")),
                    ("ActivatingConnection", op("/")),
                    ("Version", s("1.54.0")),
                ]),
            )]),
        );
        objects.insert(
            SETTINGS_PATH.to_owned(),
            BTreeMap::from([(
                SETTINGS.to_owned(),
                props(vec![("Connections", ao(&profiles))]),
            )]),
        );
        objects.insert(
            AGENT_MANAGER_PATH.to_owned(),
            BTreeMap::from([(AGENT_MANAGER.to_owned(), Props::new())]),
        );
        // D1: Ethernet.
        objects.insert(
            device(1),
            BTreeMap::from([
                (
                    DEVICE.to_owned(),
                    props(vec![
                        ("Interface", s("eth0")),
                        ("IpInterface", s("eth0")),
                        ("Driver", s("e1000e")),
                        ("DeviceType", v(1u32)),
                        ("State", v(100u32)),
                        ("StateReason", v((0u32, 0u32))),
                        ("ActiveConnection", op(&active(2))),
                        ("Ip4Config", op("/")),
                        ("Managed", v(true)),
                        ("Autoconnect", v(true)),
                        ("Real", v(true)),
                        ("AvailableConnections", ao(&[profile(2)])),
                        ("HwAddress", s("02:00:00:00:00:01")),
                    ]),
                ),
                (
                    WIRED.to_owned(),
                    props(vec![
                        ("Speed", v(1000u32)),
                        ("HwAddress", s("02:00:00:00:00:01")),
                    ]),
                ),
            ]),
        );
        // D2: Wi-Fi.
        let aps: Vec<String> = (1..=8).map(ap).collect();
        objects.insert(
            device(2),
            BTreeMap::from([
                (
                    DEVICE.to_owned(),
                    props(vec![
                        ("Interface", s("wlan0")),
                        ("IpInterface", s("wlan0")),
                        ("Driver", s("iwlwifi")),
                        ("DeviceType", v(2u32)),
                        ("State", v(100u32)),
                        ("StateReason", v((0u32, 0u32))),
                        ("ActiveConnection", op(&active(1))),
                        ("Ip4Config", op(&ip4(1))),
                        ("Managed", v(true)),
                        ("Autoconnect", v(true)),
                        ("Real", v(true)),
                        ("AvailableConnections", ao(&[profile(1), profile(5)])),
                        ("HwAddress", s("02:00:00:00:00:02")),
                    ]),
                ),
                (
                    WIRELESS.to_owned(),
                    props(vec![
                        ("HwAddress", s("02:00:00:00:00:02")),
                        ("PermHwAddress", s("02:00:00:00:00:02")),
                        ("Mode", v(2u32)),
                        ("Bitrate", v(300_000u32)),
                        ("AccessPoints", ao(&aps)),
                        ("ActiveAccessPoint", op(&ap(1))),
                        ("WirelessCapabilities", v(0x7ffu32)),
                        ("LastScan", v(1234i64)),
                    ]),
                ),
            ]),
        );
        let address: HashMap<String, OwnedValue> = HashMap::from([
            (String::from("address"), s("192.168.1.23")),
            (String::from("prefix"), v(24u32)),
        ]);
        objects.insert(
            ip4(1),
            BTreeMap::from([(
                IP4.to_owned(),
                props(vec![
                    (
                        "AddressData",
                        OwnedValue::try_from(Value::new(vec![address])).unwrap(),
                    ),
                    ("Gateway", s("192.168.1.1")),
                ]),
            )]),
        );
        // Access points: (ssid, strength, flags, wpa, rsn, bssid).
        let table: [ApRow; 8] = [
            (b"Home", 80, 1, 0, 0x188, "00:11:22:33:44:01"),
            (b"Home", 40, 1, 0, 0x188, "00:11:22:33:44:02"),
            ("Café ☕".as_bytes(), 60, 0, 0, 0, "00:11:22:33:44:03"),
            (b"", 90, 0, 0, 0, "00:11:22:33:44:04"),
            (b"Old", 50, 1, 0, 0, "00:11:22:33:44:05"),
            (b"Corp", 55, 1, 0, 0x288, "00:11:22:33:44:06"),
            (b"New3", 45, 1, 0, 0x488, "00:11:22:33:44:07"),
            (b"Free", 35, 0, 0, 0x888, "00:11:22:33:44:08"),
        ];
        for (index, (ssid, strength, flags, wpa, rsn, bssid)) in table.iter().enumerate() {
            objects.insert(
                ap(index as u32 + 1),
                BTreeMap::from([(
                    ACCESS_POINT.to_owned(),
                    props(vec![
                        ("Flags", v(*flags)),
                        ("WpaFlags", v(*wpa)),
                        ("RsnFlags", v(*rsn)),
                        ("Ssid", ay(ssid)),
                        ("Frequency", v(2437u32)),
                        ("HwAddress", s(bssid)),
                        ("Mode", v(2u32)),
                        ("MaxBitrate", v(130_000u32)),
                        ("Strength", v(*strength)),
                        ("LastSeen", v(100i32)),
                    ]),
                )]),
            );
        }
        // Profiles.
        let wifi_profile = |id: &str, n: u32, ssid: &[u8], mode: Option<&str>, timestamp: u64| {
            let mut wireless = vec![("ssid", ay(ssid))];
            if let Some(mode) = mode {
                wireless.push(("mode", s(mode)));
            }
            settings(vec![
                (
                    "connection",
                    vec![
                        ("id", s(id)),
                        ("uuid", s(&uuid(n))),
                        ("type", s("802-11-wireless")),
                        ("timestamp", v(timestamp)),
                    ],
                ),
                ("802-11-wireless", wireless),
                ("802-11-wireless-security", vec![("key-mgmt", s("wpa-psk"))]),
            ])
        };
        state.profiles.insert(
            profile(1),
            wifi_profile("Home", 1, b"Home", None, 1_700_000_000),
        );
        state.profiles.insert(
            profile(2),
            settings(vec![(
                "connection",
                vec![
                    ("id", s("Wired connection 1")),
                    ("uuid", s(&uuid(2))),
                    ("type", s("802-3-ethernet")),
                    ("timestamp", v(1_700_000_050u64)),
                ],
            )]),
        );
        state.profiles.insert(
            profile(3),
            settings(vec![
                (
                    "connection",
                    vec![
                        ("id", s("Work VPN")),
                        ("uuid", s(&uuid(3))),
                        ("type", s("vpn")),
                        ("timestamp", v(1_700_000_100u64)),
                    ],
                ),
                (
                    "vpn",
                    vec![("service-type", s("org.freedesktop.NetworkManager.openvpn"))],
                ),
            ]),
        );
        state.profiles.insert(
            profile(4),
            settings(vec![(
                "connection",
                vec![
                    ("id", s("wg0")),
                    ("uuid", s(&uuid(4))),
                    ("type", s("wireguard")),
                    ("timestamp", v(1_700_000_200u64)),
                ],
            )]),
        );
        let mut hotspot = wifi_profile("Hotspot", 5, b"Hotspot_1234", Some("ap"), 0);
        hotspot.get_mut("connection").unwrap().remove("timestamp");
        state.profiles.insert(profile(5), hotspot);
        state.secrets.insert(
            (profile(5), String::from("802-11-wireless-security")),
            settings(vec![(
                "802-11-wireless-security",
                vec![("psk", s("secretpass"))],
            )]),
        );
        for n in 1..=5 {
            state.objects.insert(
                profile(n),
                BTreeMap::from([(
                    PROFILE.to_owned(),
                    props(vec![
                        ("Unsaved", v(false)),
                        ("Flags", v(0u32)),
                        ("Filename", s("/nm/test.nmconnection")),
                    ]),
                )]),
            );
        }
        // Active connections.
        state.objects.insert(
            active(1),
            BTreeMap::from([(
                ACTIVE.to_owned(),
                props(vec![
                    ("Connection", op(&profile(1))),
                    ("SpecificObject", op(&ap(1))),
                    ("Id", s("Home")),
                    ("Uuid", s(&uuid(1))),
                    ("Type", s("802-11-wireless")),
                    ("Devices", ao(&[device(2)])),
                    ("State", v(2u32)),
                    ("StateFlags", v(0u32)),
                    ("Default", v(false)),
                    ("Vpn", v(false)),
                ]),
            )]),
        );
        state.objects.insert(
            active(2),
            BTreeMap::from([(
                ACTIVE.to_owned(),
                props(vec![
                    ("Connection", op(&profile(2))),
                    ("SpecificObject", op("/")),
                    ("Id", s("Wired connection 1")),
                    ("Uuid", s(&uuid(2))),
                    ("Type", s("802-3-ethernet")),
                    ("Devices", ao(&[device(1)])),
                    ("State", v(2u32)),
                    ("StateFlags", v(0u32)),
                    ("Default", v(true)),
                    ("Vpn", v(false)),
                ]),
            )]),
        );
    }
}

impl Drop for FakeNm {
    fn drop(&mut self) {
        // The iterator ends when the connection closes; the connection
        // closes when the last clone is dropped, which the worker holds, so
        // the thread is left to end with the process (the daemon dies with
        // the test's bus).
        drop(self.thread.take());
    }
}

fn clone_interfaces(interfaces: &Interfaces) -> HashMap<String, HashMap<String, OwnedValue>> {
    interfaces
        .iter()
        .map(|(name, props)| {
            (
                name.clone(),
                props
                    .iter()
                    .map(|(key, value)| (key.clone(), value.try_clone().unwrap()))
                    .collect(),
            )
        })
        .collect()
}

fn lock(state: &Arc<Mutex<State>>) -> MutexGuard<'_, State> {
    state.lock().unwrap()
}

// ---- the dispatcher ---------------------------------------------------------

fn handle(connection: &Connection, state: &Arc<Mutex<State>>, message: zbus::Message) {
    let header = message.header();
    let path = header
        .path()
        .map(|path| path.to_string())
        .unwrap_or_default();
    let interface = header
        .interface()
        .map(|name| name.to_string())
        .unwrap_or_default();
    let member = header
        .member()
        .map(|name| name.to_string())
        .unwrap_or_default();
    let sender = header
        .sender()
        .map(|name| name.to_string())
        .unwrap_or_default();
    drop(header);
    let record = |state: &Arc<Mutex<State>>| {
        lock(state).calls.push(Recorded {
            path: path.clone(),
            interface: interface.clone(),
            member: member.clone(),
            sender: sender.clone(),
            message: message.clone(),
        });
    };
    let unknown = || {
        connection
            .reply_error(
                &message.header(),
                "org.freedesktop.DBus.Error.UnknownMethod",
                &format!("the fake has no {interface}.{member}"),
            )
            .ok();
    };
    let unknown_object = || {
        connection
            .reply_error(
                &message.header(),
                "org.freedesktop.NetworkManager.UnknownConnection",
                &format!("no object {path}"),
            )
            .ok();
    };
    match (interface.as_str(), member.as_str()) {
        ("org.freedesktop.DBus.Peer", "Ping") => {
            connection.reply(&message.header(), &()).ok();
        }
        (OBJECT_MANAGER, "GetManagedObjects") => {
            let objects: HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>> =
                lock(state)
                    .objects
                    .iter()
                    .filter(|(object, _)| object.starts_with("/org/freedesktop/"))
                    .map(|(object, interfaces)| {
                        (
                            OwnedObjectPath::try_from(object.clone()).unwrap(),
                            clone_interfaces(interfaces),
                        )
                    })
                    .collect();
            connection.reply(&message.header(), &objects).ok();
        }
        (PROPERTIES, "GetAll") => {
            let (name,): (String,) = message.body().deserialize().unwrap();
            let all = lock(state)
                .objects
                .get(&path)
                .and_then(|interfaces| interfaces.get(&name))
                .map(|props| {
                    props
                        .iter()
                        .map(|(key, value)| (key.clone(), value.try_clone().unwrap()))
                        .collect::<HashMap<String, OwnedValue>>()
                });
            match all {
                Some(all) => {
                    connection.reply(&message.header(), &all).ok();
                }
                None => unknown_object(),
            }
        }
        (PROPERTIES, "Get") => {
            let (name, key): (String, String) = message.body().deserialize().unwrap();
            let value = lock(state)
                .objects
                .get(&path)
                .and_then(|interfaces| interfaces.get(&name))
                .and_then(|props| props.get(&key))
                .map(|value| value.try_clone().unwrap());
            match value {
                Some(value) => {
                    connection
                        .reply(&message.header(), &Value::from(value))
                        .ok();
                }
                None => unknown_object(),
            }
        }
        (PROPERTIES, "Set") => {
            record(state);
            let (name, key, value): (String, String, OwnedValue) =
                message.body().deserialize().unwrap();
            lock(state)
                .objects
                .entry(path.clone())
                .or_default()
                .entry(name.clone())
                .or_default()
                .insert(key.clone(), value.try_clone().unwrap());
            connection.reply(&message.header(), &()).ok();
            let changed: HashMap<&str, Value<'_>> =
                [(key.as_str(), Value::from(value))].into_iter().collect();
            connection
                .emit_signal(
                    None::<&str>,
                    path.as_str(),
                    PROPERTIES,
                    "PropertiesChanged",
                    &(name.as_str(), changed, Vec::<&str>::new()),
                )
                .ok();
        }
        (MANAGER, "ActivateConnection") => {
            record(state);
            let mut guard = lock(state);
            guard.next_active += 1;
            let path = OwnedObjectPath::try_from(active(guard.next_active)).unwrap();
            drop(guard);
            connection.reply(&message.header(), &path).ok();
        }
        (MANAGER, "AddAndActivateConnection") => {
            record(state);
            let mut guard = lock(state);
            guard.next_profile += 1;
            guard.next_active += 1;
            let profile_path = OwnedObjectPath::try_from(profile(guard.next_profile)).unwrap();
            let active_path = OwnedObjectPath::try_from(active(guard.next_active)).unwrap();
            drop(guard);
            connection
                .reply(&message.header(), &(profile_path, active_path))
                .ok();
        }
        (MANAGER, "DeactivateConnection" | "Enable") => {
            record(state);
            connection.reply(&message.header(), &()).ok();
        }
        (MANAGER, "CheckConnectivity") => {
            record(state);
            connection.reply(&message.header(), &4u32).ok();
        }
        (DEVICE, "Disconnect") | (WIRELESS, "RequestScan") => {
            record(state);
            connection.reply(&message.header(), &()).ok();
        }
        (SETTINGS, "AddConnection") => {
            record(state);
            let mut guard = lock(state);
            guard.next_profile += 1;
            let new = profile(guard.next_profile);
            let mut settings: SettingsMap = message.body().deserialize().unwrap();
            // NetworkManager fills in the uuid.
            settings
                .entry(String::from("connection"))
                .or_default()
                .entry(String::from("uuid"))
                .or_insert_with(|| s(&uuid(900 + guard.next_profile)));
            guard.profiles.insert(new.clone(), settings);
            drop(guard);
            connection
                .reply(&message.header(), &OwnedObjectPath::try_from(new).unwrap())
                .ok();
        }
        (PROFILE, "Update") => {
            record(state);
            let settings: SettingsMap = message.body().deserialize().unwrap();
            lock(state).profiles.insert(path.clone(), settings);
            connection.reply(&message.header(), &()).ok();
        }
        (PROFILE, "Delete") => {
            record(state);
            lock(state).profiles.remove(&path);
            connection.reply(&message.header(), &()).ok();
        }
        (PROFILE, "GetSettings") => {
            record(state);
            let settings = lock(state).profiles.get(&path).cloned();
            match settings {
                Some(settings) => {
                    connection.reply(&message.header(), &settings).ok();
                }
                None => unknown_object(),
            }
        }
        (PROFILE, "GetSecrets") => {
            record(state);
            let (setting,): (String,) = message.body().deserialize().unwrap();
            let secrets = lock(state)
                .secrets
                .get(&(path.clone(), setting))
                .cloned()
                .unwrap_or_default();
            connection.reply(&message.header(), &secrets).ok();
        }
        (AGENT_MANAGER, "Register" | "RegisterWithCapabilities" | "Unregister") => {
            record(state);
            connection.reply(&message.header(), &()).ok();
        }
        _ => unknown(),
    }
}
