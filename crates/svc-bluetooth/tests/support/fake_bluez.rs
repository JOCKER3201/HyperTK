//! HyperTK, no upstream counterpart: a fake bluetoothd on a private bus
//! standing in for the system bus (the real bluetoothd and the machine's
//! adapters are never touched).
//!
//! Written from BlueZ 5.88's `doc/org.bluez.Adapter.rst`, `Device.rst`,
//! `Battery.rst`, `AgentManager.rst` and `Agent.rst` (property names and
//! types, method signatures, error names) and the D-Bus Specification
//! (`ObjectManager`, `Properties`). It is a raw message handler on a
//! `zbus::blocking` connection, so that properties can be absent, replies
//! delayed and every call recorded with its sender.

#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use hypertk_dbus::testing::PrivateBus;
use hypertk_dbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::message::Type as MessageType;

pub const ADAPTER: &str = "org.bluez.Adapter1";
pub const DEVICE: &str = "org.bluez.Device1";
pub const BATTERY: &str = "org.bluez.Battery1";
pub const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
pub const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";

pub const HCI0: &str = "/org/bluez/hci0";
pub const HCI1: &str = "/org/bluez/hci1";
pub const DEV1: &str = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01";
pub const DEV2: &str = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_02";
pub const DEV3: &str = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_03";

pub type Properties = BTreeMap<String, OwnedValue>;
pub type Interfaces = BTreeMap<String, Properties>;

/// One property value.
pub fn ov<'a>(value: impl Into<Value<'a>>) -> OwnedValue {
    value
        .into()
        .try_into()
        .expect("a value without file descriptors")
}

pub fn object_path(path: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(path).unwrap()
}

/// A property map from pairs.
pub fn props(pairs: Vec<(&str, OwnedValue)>) -> Properties {
    pairs
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect()
}

/// A call the fake received.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub sender: String,
    /// `Member args`, for example `Set /org/bluez/hci0 org.bluez.Adapter1
    /// Powered Bool(false)`.
    pub text: String,
}

struct State {
    objects: BTreeMap<String, Interfaces>,
    calls: Vec<Call>,
    /// `Connect`, `Disconnect` and `Pair` reply after this long.
    delay: Duration,
    /// Method name to the error name its next call is answered with.
    failures: HashMap<String, String>,
}

struct Shared {
    connection: zbus::blocking::Connection,
    state: Mutex<State>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The fake bluetoothd.
pub struct FakeBluez {
    shared: Arc<Shared>,
}

/// The fixture of `docs/api/hypertk-svc-bluetooth.md` section 6.
pub fn fixture() -> BTreeMap<String, Interfaces> {
    let mut objects = BTreeMap::new();
    let hci0 = props(vec![
        ("Address", ov("00:1A:7D:DA:71:13")),
        ("AddressType", ov("public")),
        ("Name", ov("host")),
        ("Alias", ov("host")),
        ("Class", ov(0x6c010cu32)),
        ("Powered", ov(true)),
        ("PowerState", ov("on")),
        ("Discoverable", ov(false)),
        ("DiscoverableTimeout", ov(180u32)),
        ("Pairable", ov(true)),
        ("PairableTimeout", ov(0u32)),
        ("Discovering", ov(false)),
    ]);
    objects.insert(
        HCI0.to_owned(),
        BTreeMap::from([(ADAPTER.to_owned(), hci0)]),
    );
    let hci1 = props(vec![
        ("Address", ov("00:1A:7D:DA:71:14")),
        ("AddressType", ov("public")),
        ("Name", ov("second")),
        ("Alias", ov("second")),
        ("Class", ov(0u32)),
        ("Powered", ov(false)),
        ("Discoverable", ov(false)),
        ("DiscoverableTimeout", ov(180u32)),
        ("Pairable", ov(true)),
        ("PairableTimeout", ov(0u32)),
        ("Discovering", ov(false)),
    ]);
    objects.insert(
        HCI1.to_owned(),
        BTreeMap::from([(ADAPTER.to_owned(), hci1)]),
    );
    objects.insert(
        DEV1.to_owned(),
        BTreeMap::from([
            (
                DEVICE.to_owned(),
                props(vec![
                    ("Address", ov("AA:BB:CC:DD:EE:01")),
                    ("AddressType", ov("public")),
                    ("Name", ov("WH-1000XM4")),
                    ("Alias", ov("Headphones")),
                    ("Icon", ov("audio-headset")),
                    ("Class", ov(0x240404u32)),
                    ("Paired", ov(true)),
                    ("Bonded", ov(true)),
                    ("Trusted", ov(true)),
                    ("Blocked", ov(false)),
                    ("Connected", ov(true)),
                    ("LegacyPairing", ov(false)),
                    ("Adapter", ov(object_path(HCI0))),
                    (
                        "UUIDs",
                        ov(vec!["0000110b-0000-1000-8000-00805f9b34fb".to_owned()]),
                    ),
                ]),
            ),
            (BATTERY.to_owned(), props(vec![("Percentage", ov(70u8))])),
        ]),
    );
    objects.insert(
        DEV2.to_owned(),
        BTreeMap::from([(
            DEVICE.to_owned(),
            props(vec![
                ("Address", ov("AA:BB:CC:DD:EE:02")),
                ("AddressType", ov("random")),
                ("Alias", ov("AA-BB-CC-DD-EE-02")),
                ("RSSI", ov(-60i16)),
                ("Paired", ov(false)),
                ("Bonded", ov(false)),
                ("Trusted", ov(false)),
                ("Blocked", ov(false)),
                ("Connected", ov(false)),
                ("LegacyPairing", ov(false)),
                ("Adapter", ov(object_path(HCI0))),
            ]),
        )]),
    );
    objects.insert(
        DEV3.to_owned(),
        BTreeMap::from([(
            DEVICE.to_owned(),
            props(vec![
                ("Address", ov("AA:BB:CC:DD:EE:03")),
                ("AddressType", ov("public")),
                ("Name", ov("Keyboard K380")),
                ("Alias", ov("Keyboard K380")),
                ("Icon", ov("input-keyboard")),
                ("Paired", ov(true)),
                ("Bonded", ov(true)),
                ("Trusted", ov(false)),
                ("Blocked", ov(false)),
                ("Connected", ov(false)),
                ("LegacyPairing", ov(false)),
                ("Adapter", ov(object_path(HCI0))),
            ]),
        )]),
    );
    objects
}

impl FakeBluez {
    /// Owns `org.bluez` on `bus` with the fixture.
    pub fn start(bus: &PrivateBus) -> FakeBluez {
        FakeBluez::start_with(bus, fixture())
    }

    /// Owns `org.bluez` on `bus` with these objects.
    pub fn start_with(bus: &PrivateBus, objects: BTreeMap<String, Interfaces>) -> FakeBluez {
        let connection = bus.blocking_connection().expect("connect the fake BlueZ");
        let shared = Arc::new(Shared {
            connection: connection.clone(),
            state: Mutex::new(State {
                objects,
                calls: Vec::new(),
                delay: Duration::ZERO,
                failures: HashMap::new(),
            }),
        });
        connection.request_name("org.bluez").expect("own org.bluez");
        let worker = shared.clone();
        let messages = zbus::blocking::MessageIterator::from(&connection);
        std::thread::spawn(move || {
            for message in messages {
                let Ok(message) = message else { break };
                if message.message_type() == MessageType::MethodCall {
                    handle(&worker, message);
                }
            }
        });
        FakeBluez { shared }
    }

    /// The fake's unique name (the owner of `org.bluez`).
    pub fn unique_name(&self) -> String {
        self.shared.connection.unique_name().unwrap().to_string()
    }

    pub fn connection(&self) -> &zbus::blocking::Connection {
        &self.shared.connection
    }

    /// Every call so far, in order.
    pub fn calls(&self) -> Vec<Call> {
        self.shared.state().calls.clone()
    }

    /// The texts of the calls so far.
    pub fn call_texts(&self) -> Vec<String> {
        self.calls().into_iter().map(|call| call.text).collect()
    }

    /// Whether a call with exactly this text was received.
    pub fn has_call(&self, text: &str) -> bool {
        self.calls().iter().any(|call| call.text == text)
    }

    /// The first call whose text starts with `prefix`.
    pub fn find_call(&self, prefix: &str) -> Option<Call> {
        self.calls()
            .into_iter()
            .find(|call| call.text.starts_with(prefix))
    }

    pub fn count_calls(&self, prefix: &str) -> usize {
        self.calls()
            .iter()
            .filter(|call| call.text.starts_with(prefix))
            .count()
    }

    /// `Connect`, `Disconnect` and `Pair` reply after `delay`.
    pub fn set_delay(&self, delay: Duration) {
        self.shared.state().delay = delay;
    }

    /// The next call of `method` is answered with this error name.
    pub fn fail_next(&self, method: &str, error_name: &str) {
        self.shared
            .state()
            .failures
            .insert(method.to_owned(), error_name.to_owned());
    }

    /// Changes a property and announces it (`PropertiesChanged`).
    pub fn set_property(&self, path: &str, interface: &str, name: &str, value: OwnedValue) {
        set_and_announce(&self.shared, path, interface, name, value);
    }

    /// Removes a property and announces it as invalidated.
    pub fn remove_property(&self, path: &str, interface: &str, name: &str) {
        {
            let mut state = self.shared.state();
            if let Some(properties) = state
                .objects
                .get_mut(path)
                .and_then(|interfaces| interfaces.get_mut(interface))
            {
                properties.remove(name);
            }
        }
        self.shared
            .connection
            .emit_signal(
                None::<&str>,
                path,
                PROPERTIES,
                "PropertiesChanged",
                &(interface, HashMap::<&str, Value<'_>>::new(), vec![name]),
            )
            .unwrap();
    }

    /// Adds an object (or interfaces to one) and announces it
    /// (`InterfacesAdded`).
    pub fn add_object(&self, path: &str, interfaces: Interfaces) {
        {
            let mut state = self.shared.state();
            let object = state.objects.entry(path.to_owned()).or_default();
            for (name, properties) in &interfaces {
                object.insert(name.clone(), properties.clone());
            }
        }
        let body: HashMap<&str, HashMap<&str, &OwnedValue>> = interfaces
            .iter()
            .map(|(name, properties)| {
                (
                    name.as_str(),
                    properties
                        .iter()
                        .map(|(key, value)| (key.as_str(), value))
                        .collect(),
                )
            })
            .collect();
        self.shared
            .connection
            .emit_signal(
                None::<&str>,
                "/",
                OBJECT_MANAGER,
                "InterfacesAdded",
                &(ObjectPath::try_from(path).unwrap(), body),
            )
            .unwrap();
    }

    /// Removes an object and announces it (`InterfacesRemoved`).
    pub fn remove_object(&self, path: &str) {
        let names: Vec<String> = {
            let mut state = self.shared.state();
            state
                .objects
                .remove(path)
                .map(|interfaces| interfaces.keys().cloned().collect())
                .unwrap_or_default()
        };
        announce_removed(&self.shared, path, names);
    }

    /// Removes some interfaces of an object and announces it.
    pub fn remove_interfaces(&self, path: &str, names: &[&str]) {
        {
            let mut state = self.shared.state();
            if let Some(object) = state.objects.get_mut(path) {
                for name in names {
                    object.remove(*name);
                }
            }
        }
        announce_removed(
            &self.shared,
            path,
            names.iter().map(|name| (*name).to_owned()).collect(),
        );
    }

    /// Releases `org.bluez` (bluetoothd leaves the bus).
    pub fn release_name(&self) {
        self.shared.connection.release_name("org.bluez").unwrap();
    }

    /// Owns `org.bluez` again.
    pub fn own_name(&self) {
        self.shared.connection.request_name("org.bluez").unwrap();
    }

    /// Calls `method` of `org.bluez.Agent1` at `path` of the connection
    /// `destination` from the fake's connection (the owner of `org.bluez`);
    /// the reply arrives on the channel.
    pub fn call_agent<B>(
        &self,
        destination: &str,
        path: &str,
        method: &str,
        body: B,
    ) -> Receiver<Result<zbus::Message, zbus::Error>>
    where
        B: zbus::export::serde::Serialize + hypertk_dbus::zvariant::DynamicType + Send + 'static,
    {
        call_from(&self.shared.connection, destination, path, method, body)
    }
}

/// A blocking call from `connection` on a thread of its own.
pub fn call_from<B>(
    connection: &zbus::blocking::Connection,
    destination: &str,
    path: &str,
    method: &str,
    body: B,
) -> Receiver<Result<zbus::Message, zbus::Error>>
where
    B: zbus::export::serde::Serialize + hypertk_dbus::zvariant::DynamicType + Send + 'static,
{
    let (sender, receiver) = channel();
    let connection = connection.clone();
    let destination = destination.to_owned();
    let path = path.to_owned();
    let method = method.to_owned();
    std::thread::spawn(move || {
        let reply = connection.call_method(
            Some(destination.as_str()),
            path.as_str(),
            Some("org.bluez.Agent1"),
            method.as_str(),
            &body,
        );
        let _ = sender.send(reply);
    });
    receiver
}

fn announce_removed(shared: &Shared, path: &str, names: Vec<String>) {
    shared
        .connection
        .emit_signal(
            None::<&str>,
            "/",
            OBJECT_MANAGER,
            "InterfacesRemoved",
            &(ObjectPath::try_from(path).unwrap(), names),
        )
        .unwrap();
}

fn set_and_announce(shared: &Shared, path: &str, interface: &str, name: &str, value: OwnedValue) {
    {
        let mut state = shared.state();
        let properties = state
            .objects
            .entry(path.to_owned())
            .or_default()
            .entry(interface.to_owned())
            .or_default();
        properties.insert(name.to_owned(), value.try_clone().unwrap());
    }
    let changed: HashMap<&str, &OwnedValue> = HashMap::from([(name, &value)]);
    shared
        .connection
        .emit_signal(
            None::<&str>,
            path,
            PROPERTIES,
            "PropertiesChanged",
            &(interface, changed, Vec::<&str>::new()),
        )
        .unwrap();
}

fn record(shared: &Shared, sender: &str, text: String) {
    shared.state().calls.push(Call {
        sender: sender.to_owned(),
        text,
    });
}

fn handle(shared: &Arc<Shared>, message: zbus::Message) {
    let header = message.header();
    let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
    let path = header.path().map(|p| p.to_string()).unwrap_or_default();
    let interface = header
        .interface()
        .map(|i| i.to_string())
        .unwrap_or_default();
    let member = header.member().map(|m| m.to_string()).unwrap_or_default();
    let connection = &shared.connection;
    let body = message.body();

    // Error injection (`Set` is keyed `Set`).
    let failure = shared.state().failures.remove(&member);

    let reply_failure = |name: &str| {
        connection
            .reply_error(&header, name.to_owned(), &"injected failure")
            .unwrap();
    };

    match (interface.as_str(), member.as_str()) {
        (OBJECT_MANAGER, "GetManagedObjects") => {
            let objects: HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>> =
                shared
                    .state()
                    .objects
                    .iter()
                    .map(|(path, interfaces)| {
                        (
                            object_path(path),
                            interfaces
                                .iter()
                                .map(|(name, properties)| {
                                    (
                                        name.clone(),
                                        properties
                                            .iter()
                                            .map(|(key, value)| {
                                                (key.clone(), value.try_clone().unwrap())
                                            })
                                            .collect(),
                                    )
                                })
                                .collect(),
                        )
                    })
                    .collect();
            connection.reply(&header, &objects).unwrap();
        }
        (PROPERTIES, "Get") => {
            let (interface, name): (String, String) = body.deserialize().unwrap();
            let value = shared
                .state()
                .objects
                .get(&path)
                .and_then(|object| object.get(&interface))
                .and_then(|properties| properties.get(&name))
                .map(|value| value.try_clone().unwrap());
            match value {
                Some(value) => connection.reply(&header, &(value,)).unwrap(),
                None => reply_failure("org.freedesktop.DBus.Error.UnknownProperty"),
            }
        }
        (PROPERTIES, "GetAll") => {
            let (interface,): (String,) = body.deserialize().unwrap();
            let all: HashMap<String, OwnedValue> = shared
                .state()
                .objects
                .get(&path)
                .and_then(|object| object.get(&interface))
                .map(|properties| {
                    properties
                        .iter()
                        .map(|(key, value)| (key.clone(), value.try_clone().unwrap()))
                        .collect()
                })
                .unwrap_or_default();
            connection.reply(&header, &(all,)).unwrap();
        }
        (PROPERTIES, "Set") => {
            let (interface, name, value): (String, String, OwnedValue) =
                body.deserialize().unwrap();
            record(
                shared,
                &sender,
                format!("Set {path} {interface} {name} {:?}", *value),
            );
            if let Some(error) = failure {
                reply_failure(&error);
                return;
            }
            set_and_announce(shared, &path, &interface, &name, value);
            connection.reply(&header, &()).unwrap();
        }
        (ADAPTER, "StartDiscovery" | "StopDiscovery") => {
            record(shared, &sender, format!("{member} {path}"));
            if let Some(error) = failure {
                reply_failure(&error);
                return;
            }
            let discovering = member == "StartDiscovery";
            set_and_announce(shared, &path, ADAPTER, "Discovering", ov(discovering));
            connection.reply(&header, &()).unwrap();
        }
        (ADAPTER, "RemoveDevice") => {
            let (device,): (OwnedObjectPath,) = body.deserialize().unwrap();
            record(shared, &sender, format!("RemoveDevice {path} {device}"));
            if let Some(error) = failure {
                reply_failure(&error);
                return;
            }
            let names: Vec<String> = shared
                .state()
                .objects
                .remove(device.as_str())
                .map(|interfaces| interfaces.keys().cloned().collect())
                .unwrap_or_default();
            announce_removed(shared, device.as_str(), names);
            connection.reply(&header, &()).unwrap();
        }
        (DEVICE, "Connect" | "Disconnect" | "Pair") => {
            record(shared, &sender, format!("{member} {path}"));
            let delay = shared.state().delay;
            let shared = shared.clone();
            let message = message.clone();
            std::thread::spawn(move || {
                std::thread::sleep(delay);
                let header = message.header();
                if let Some(error) = failure {
                    shared
                        .connection
                        .reply_error(&header, error, &"injected failure")
                        .unwrap();
                    return;
                }
                let path = header.path().unwrap().to_string();
                match header.member().unwrap().as_str() {
                    "Connect" => set_and_announce(&shared, &path, DEVICE, "Connected", ov(true)),
                    "Disconnect" => {
                        set_and_announce(&shared, &path, DEVICE, "Connected", ov(false))
                    }
                    _ => set_and_announce(&shared, &path, DEVICE, "Paired", ov(true)),
                }
                shared.connection.reply(&header, &()).unwrap();
            });
        }
        (DEVICE, "CancelPairing") => {
            record(shared, &sender, format!("CancelPairing {path}"));
            connection.reply(&header, &()).unwrap();
        }
        ("org.bluez.AgentManager1", "RegisterAgent") => {
            let (agent, capability): (OwnedObjectPath, String) = body.deserialize().unwrap();
            record(
                shared,
                &sender,
                format!("RegisterAgent {agent} {capability}"),
            );
            match failure {
                Some(error) => reply_failure(&error),
                None => connection.reply(&header, &()).unwrap(),
            }
        }
        ("org.bluez.AgentManager1", "UnregisterAgent" | "RequestDefaultAgent") => {
            let (agent,): (OwnedObjectPath,) = body.deserialize().unwrap();
            record(shared, &sender, format!("{member} {agent}"));
            match failure {
                Some(error) => reply_failure(&error),
                None => connection.reply(&header, &()).unwrap(),
            }
        }
        _ => reply_failure("org.freedesktop.DBus.Error.UnknownMethod"),
    }
}
