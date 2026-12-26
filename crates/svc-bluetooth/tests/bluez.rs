//! HyperTK, no upstream counterpart: `Bluetooth` against a fake bluetoothd
//! on a private bus (`support/fake_bluez.rs`).
//!
//! Expected values come from BlueZ 5.88's `doc/org.bluez.Adapter.rst`,
//! `Device.rst` and `Battery.rst` (property names, types, the `PowerState`
//! values, method signatures, error names) and the D-Bus Specification, and
//! from `docs/api/hypertk-svc-bluetooth.md` sections 5 and 6, never from
//! running the code under test. Every wait is bounded.

mod support;

use std::time::Duration;

use hypertk_core::EventLoop;
use hypertk_dbus::testing::PrivateBus;
use hypertk_svc_bluetooth::{AdapterPowerState, Bluetooth, BluetoothChange, DeviceState, Error};

use support::fake_bluez::{
    ADAPTER, BATTERY, DEV1, DEV2, DEV3, DEVICE, FakeBluez, HCI0, HCI1, Interfaces, fixture,
    object_path, ov, props,
};
use support::{record, run, settle, until};

/// A fake and a client on private buses; `None` without a dbus-daemon.
fn start(tag: &str) -> Option<(PrivateBus, FakeBluez)> {
    let bus = PrivateBus::start(tag)?;
    let fake = FakeBluez::start(&bus);
    Some((bus, fake))
}

#[test]
fn loads_adapters_and_devices() {
    let Some((bus, _fake)) = start("btload") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = bus.connect().await.unwrap();
        let bluetooth = Bluetooth::new(&system).unwrap();
        let (changes, callback) = record::<BluetoothChange>();
        let _subscription = bluetooth.subscribe(callback);
        until(|| bluetooth.is_available()).await;
        assert_eq!(
            changes.borrow().as_slice(),
            [BluetoothChange::Available(true)]
        );

        let adapters = bluetooth.adapters();
        let ids: Vec<&str> = adapters.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["hci0", "hci1"]);
        let hci0 = &adapters[0];
        assert_eq!(hci0.path, HCI0);
        assert_eq!(hci0.address, "00:1A:7D:DA:71:13");
        assert_eq!(hci0.address_type, "public");
        assert_eq!(hci0.name, "host");
        assert_eq!(hci0.alias, "host");
        assert_eq!(hci0.class, 0x6c010c);
        assert!(hci0.powered);
        assert_eq!(hci0.power_state, AdapterPowerState::On);
        assert!(!hci0.discoverable);
        assert_eq!(hci0.discoverable_timeout, 180);
        assert!(hci0.pairable);
        assert_eq!(hci0.pairable_timeout, 0);
        assert!(!hci0.discovering);
        // hci1 has no PowerState: derived from Powered (false).
        assert!(!adapters[1].powered);
        assert_eq!(adapters[1].power_state, AdapterPowerState::Off);
        assert_eq!(bluetooth.default_adapter().unwrap().path, HCI0);
        assert_eq!(bluetooth.adapter(HCI1).unwrap().alias, "second");
        assert!(bluetooth.adapter("/org/bluez/hci9").is_none());

        let devices = bluetooth.adapter_devices(HCI0);
        let paths: Vec<&str> = devices.iter().map(|d| d.path.as_str()).collect();
        assert_eq!(paths, [DEV1, DEV2, DEV3]);
        assert_eq!(bluetooth.devices().len(), 3);
        assert!(bluetooth.adapter_devices(HCI1).is_empty());

        let headphones = &devices[0];
        assert_eq!(headphones.alias, "Headphones");
        assert_eq!(headphones.name.as_deref(), Some("WH-1000XM4"));
        assert_eq!(headphones.address, "AA:BB:CC:DD:EE:01");
        assert_eq!(headphones.adapter, HCI0);
        assert_eq!(headphones.icon.as_deref(), Some("audio-headset"));
        assert_eq!(headphones.class, Some(0x240404));
        assert!(headphones.paired && headphones.bonded && headphones.trusted);
        assert!(headphones.connected && !headphones.blocked);
        assert_eq!(headphones.state, DeviceState::Connected);
        assert!(!headphones.pairing);
        assert_eq!(headphones.battery_percentage, Some(70));
        assert_eq!(headphones.battery(), Some(0.7));
        assert_eq!(headphones.uuids, ["0000110b-0000-1000-8000-00805f9b34fb"]);

        let unknown = &devices[1];
        assert_eq!(unknown.name, None);
        assert_eq!(unknown.alias, "AA-BB-CC-DD-EE-02");
        assert_eq!(unknown.rssi, Some(-60));
        assert_eq!(unknown.address_type, "random");
        assert!(!unknown.paired);
        assert_eq!(unknown.battery(), None);
        assert_eq!(unknown.state, DeviceState::Disconnected);

        let keyboard = bluetooth.device(DEV3).unwrap();
        assert_eq!(keyboard.icon.as_deref(), Some("input-keyboard"));
        assert!(keyboard.paired && !keyboard.connected);
        assert!(bluetooth.device("/org/bluez/hci0/dev_nope").is_none());
    });
}

#[test]
fn power_state_values() {
    // The values of Adapter.rst's PowerState list.
    assert_eq!(AdapterPowerState::parse("on", false), AdapterPowerState::On);
    assert_eq!(
        AdapterPowerState::parse("off", true),
        AdapterPowerState::Off
    );
    assert_eq!(
        AdapterPowerState::parse("off-enabling", false),
        AdapterPowerState::TurningOn
    );
    assert_eq!(
        AdapterPowerState::parse("on-disabling", true),
        AdapterPowerState::TurningOff
    );
    assert_eq!(
        AdapterPowerState::parse("off-blocked", false),
        AdapterPowerState::Blocked
    );
    // Unknown or absent: from Powered.
    assert_eq!(AdapterPowerState::parse("", true), AdapterPowerState::On);
    assert_eq!(AdapterPowerState::parse("?", false), AdapterPowerState::Off);
}

#[test]
fn adapters_are_ordered_by_their_number() {
    let Some(bus) = PrivateBus::start("btord") else {
        return;
    };
    let adapter = |address: &str| -> Interfaces {
        Interfaces::from([(
            ADAPTER.to_owned(),
            props(vec![("Address", ov(address)), ("Powered", ov(true))]),
        )])
    };
    let objects = [
        ("/org/bluez/hci10", "10"),
        ("/org/bluez/hci2", "02"),
        ("/org/bluez/hci0", "00"),
    ]
    .into_iter()
    .map(|(path, address)| (path.to_owned(), adapter(address)))
    .collect();
    let _fake = FakeBluez::start_with(&bus, objects);
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = bus.connect().await.unwrap();
        let bluetooth = Bluetooth::new(&system).unwrap();
        until(|| bluetooth.is_available()).await;
        let ids: Vec<String> = bluetooth.adapters().into_iter().map(|a| a.id).collect();
        assert_eq!(ids, ["hci0", "hci2", "hci10"]);
        assert_eq!(bluetooth.default_adapter().unwrap().id, "hci0");
    });
}

#[test]
fn follows_property_changes_and_objects() {
    let Some((bus, fake)) = start("btchg") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = bus.connect().await.unwrap();
        let bluetooth = Bluetooth::new(&system).unwrap();
        until(|| bluetooth.is_available()).await;
        let (changes, callback) = record::<BluetoothChange>();
        let _subscription = bluetooth.subscribe(callback);
        let seen = |change: BluetoothChange| changes.borrow().contains(&change);

        fake.set_property(HCI0, ADAPTER, "Powered", ov(false));
        until(|| seen(BluetoothChange::Adapter(HCI0.to_owned()))).await;
        assert!(!bluetooth.default_adapter().unwrap().powered);

        fake.set_property(DEV3, DEVICE, "Connected", ov(true));
        until(|| seen(BluetoothChange::Device(DEV3.to_owned()))).await;
        let keyboard = bluetooth.device(DEV3).unwrap();
        assert!(keyboard.connected);
        assert_eq!(keyboard.state, DeviceState::Connected);

        // Battery1 appearing on a known device is a change of the device.
        changes.borrow_mut().clear();
        fake.add_object(
            DEV3,
            Interfaces::from([(BATTERY.to_owned(), props(vec![("Percentage", ov(35u8))]))]),
        );
        until(|| bluetooth.device(DEV3).unwrap().battery_percentage == Some(35)).await;
        assert!(seen(BluetoothChange::Device(DEV3.to_owned())));
        assert!(!seen(BluetoothChange::DeviceAdded(DEV3.to_owned())));
        fake.set_property(DEV3, BATTERY, "Percentage", ov(34u8));
        until(|| bluetooth.device(DEV3).unwrap().battery() == Some(0.34)).await;
        // ... and its removal clears the battery.
        fake.remove_interfaces(DEV3, &[BATTERY]);
        until(|| bluetooth.device(DEV3).unwrap().battery_percentage.is_none()).await;

        // A new device.
        let fourth = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_04";
        fake.add_object(
            fourth,
            Interfaces::from([(
                DEVICE.to_owned(),
                props(vec![
                    ("Address", ov("AA:BB:CC:DD:EE:04")),
                    ("Alias", ov("Mouse")),
                    ("Paired", ov(false)),
                    ("Connected", ov(false)),
                    ("Adapter", ov(support::fake_bluez::object_path(HCI0))),
                ]),
            )]),
        );
        until(|| seen(BluetoothChange::DeviceAdded(fourth.to_owned()))).await;
        assert_eq!(bluetooth.device(fourth).unwrap().alias, "Mouse");
        assert_eq!(bluetooth.adapter_devices(HCI0).len(), 4);
        fake.remove_object(fourth);
        until(|| seen(BluetoothChange::DeviceRemoved(fourth.to_owned()))).await;
        assert!(bluetooth.device(fourth).is_none());

        // The default adapter goes with its adapter.
        changes.borrow_mut().clear();
        fake.remove_object(HCI0);
        until(|| seen(BluetoothChange::DefaultAdapter(Some(HCI1.to_owned())))).await;
        assert!(seen(BluetoothChange::AdapterRemoved(HCI0.to_owned())));
        assert_eq!(bluetooth.default_adapter().unwrap().path, HCI1);
        let order: Vec<BluetoothChange> = changes
            .borrow()
            .iter()
            .filter(|c| {
                matches!(
                    c,
                    BluetoothChange::AdapterRemoved(_) | BluetoothChange::DefaultAdapter(_)
                )
            })
            .cloned()
            .collect();
        assert_eq!(
            order,
            [
                BluetoothChange::AdapterRemoved(HCI0.to_owned()),
                BluetoothChange::DefaultAdapter(Some(HCI1.to_owned())),
            ]
        );
    });
}

#[test]
fn bluetoothd_leaving_and_returning() {
    let Some((bus, fake)) = start("btgone") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = bus.connect().await.unwrap();
        let bluetooth = Bluetooth::new(&system).unwrap();
        until(|| bluetooth.is_available()).await;
        let (changes, callback) = record::<BluetoothChange>();
        let _subscription = bluetooth.subscribe(callback);

        fake.release_name();
        until(|| !bluetooth.is_available()).await;
        assert!(bluetooth.adapters().is_empty());
        assert!(bluetooth.devices().is_empty());
        assert!(bluetooth.default_adapter().is_none());
        {
            let list = changes.borrow();
            assert_eq!(list.last(), Some(&BluetoothChange::Available(false)));
            assert!(list.contains(&BluetoothChange::DeviceRemoved(DEV1.to_owned())));
            assert!(list.contains(&BluetoothChange::AdapterRemoved(HCI0.to_owned())));
            assert!(list.contains(&BluetoothChange::DefaultAdapter(None)));
        }
        // Calls say so.
        let error = bluetooth.set_powered(HCI0, true).await.unwrap_err();
        assert!(matches!(error, Error::Unavailable), "{error:?}");

        changes.borrow_mut().clear();
        fake.own_name();
        until(|| bluetooth.is_available()).await;
        assert_eq!(
            changes.borrow().as_slice(),
            [BluetoothChange::Available(true)]
        );
        assert_eq!(bluetooth.adapters().len(), 2);
        assert_eq!(bluetooth.devices().len(), 3);
    });
}

/// A device of the fixture's shape on `adapter`.
fn device_on(adapter: &str, number: u8) -> Interfaces {
    Interfaces::from([(
        DEVICE.to_owned(),
        props(vec![
            ("Address", ov(format!("AA:BB:CC:DD:EE:{number:02X}"))),
            ("AddressType", ov("public")),
            ("Alias", ov(format!("Device {number}"))),
            ("Paired", ov(false)),
            ("Bonded", ov(false)),
            ("Trusted", ov(false)),
            ("Blocked", ov(false)),
            ("Connected", ov(false)),
            ("LegacyPairing", ov(false)),
            ("Adapter", ov(object_path(adapter))),
        ]),
    )])
}

/// An adapter of the fixture's second one's shape.
fn adapter_like_hci1(address: &str) -> Interfaces {
    let mut adapter = fixture().remove(HCI1).unwrap();
    adapter
        .get_mut(ADAPTER)
        .unwrap()
        .insert(String::from("Address"), ov(address));
    adapter
}

#[test]
fn a_new_bluetoothd_replacing_the_old_one_announces_the_difference() {
    const HCI2: &str = "/org/bluez/hci2";
    const DEV4: &str = "/org/bluez/hci1/dev_AA_BB_CC_DD_EE_04";
    const DEV5: &str = "/org/bluez/hci1/dev_AA_BB_CC_DD_EE_05";
    const DEV6: &str = "/org/bluez/hci2/dev_AA_BB_CC_DD_EE_06";
    let Some(bus) = PrivateBus::start("btswap") else {
        return;
    };
    // The old bluetoothd: the fixture and a device on the second adapter.
    let mut old = fixture();
    old.insert(DEV4.to_owned(), device_on(HCI1, 4));
    let first = FakeBluez::start_with(&bus, old);
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = bus.connect().await.unwrap();
        let bluetooth = Bluetooth::new(&system).unwrap();
        until(|| bluetooth.is_available()).await;
        assert_eq!(bluetooth.default_adapter().unwrap().path, HCI0);
        assert_eq!(bluetooth.devices().len(), 4);
        let (changes, callback) = record::<BluetoothChange>();
        let _subscription = bluetooth.subscribe(callback);

        // The new one: the first adapter and its devices are gone, a third
        // adapter with a device and a new device on the second adapter are
        // there, and DEV4 is as it was. The name changes owner directly (the
        // new daemon replaces the old one), so the service never sees
        // bluetoothd absent.
        let mut new = fixture();
        for path in [HCI0, DEV1, DEV2, DEV3] {
            new.remove(path);
        }
        new.insert(DEV4.to_owned(), device_on(HCI1, 4));
        new.insert(DEV5.to_owned(), device_on(HCI1, 5));
        new.insert(HCI2.to_owned(), adapter_like_hci1("00:1A:7D:DA:71:15"));
        new.insert(DEV6.to_owned(), device_on(HCI2, 6));
        let second = FakeBluez::start_with(&bus, new);
        assert_ne!(first.unique_name(), second.unique_name());
        until(|| bluetooth.adapter(HCI0).is_none()).await;
        // Everything arrives with the one reload: let anything else show.
        settle(Duration::from_millis(200)).await;

        // Removals (devices, then adapters), additions (adapters, then
        // devices), the default adapter's change, then the rest.
        assert_eq!(
            changes.borrow().as_slice(),
            [
                BluetoothChange::DeviceRemoved(DEV1.to_owned()),
                BluetoothChange::DeviceRemoved(DEV2.to_owned()),
                BluetoothChange::DeviceRemoved(DEV3.to_owned()),
                BluetoothChange::AdapterRemoved(HCI0.to_owned()),
                BluetoothChange::AdapterAdded(HCI2.to_owned()),
                BluetoothChange::DeviceAdded(DEV5.to_owned()),
                BluetoothChange::DeviceAdded(DEV6.to_owned()),
                BluetoothChange::DefaultAdapter(Some(HCI1.to_owned())),
                BluetoothChange::Adapter(HCI1.to_owned()),
                BluetoothChange::Device(DEV4.to_owned()),
            ]
        );
        assert!(bluetooth.is_available());
        assert_eq!(bluetooth.default_adapter().unwrap().path, HCI1);
        let adapters: Vec<String> = bluetooth.adapters().into_iter().map(|a| a.path).collect();
        assert_eq!(adapters, [HCI1, HCI2]);
        let devices: Vec<String> = bluetooth.devices().into_iter().map(|d| d.path).collect();
        assert_eq!(devices, [DEV4, DEV5, DEV6]);
        assert_eq!(bluetooth.adapter_devices(HCI2).len(), 1);
    });
}

#[test]
fn writes_properties_and_calls_adapter_methods() {
    let Some((bus, fake)) = start("btadap") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = bus.connect().await.unwrap();
        let bluetooth = Bluetooth::new(&system).unwrap();
        until(|| bluetooth.is_available()).await;
        let me = system.unique_name().unwrap();

        bluetooth.set_powered(HCI0, false).await.unwrap();
        bluetooth.set_discoverable(HCI0, true).await.unwrap();
        bluetooth.set_discoverable_timeout(HCI0, 60).await.unwrap();
        bluetooth.set_pairable(HCI0, false).await.unwrap();
        bluetooth.set_pairable_timeout(HCI0, 30).await.unwrap();
        bluetooth.set_adapter_alias(HCI0, "desk").await.unwrap();
        let calls = fake.call_texts();
        let sets: Vec<&str> = calls.iter().map(String::as_str).collect();
        assert_eq!(
            sets,
            [
                "Set /org/bluez/hci0 org.bluez.Adapter1 Powered Bool(false)",
                "Set /org/bluez/hci0 org.bluez.Adapter1 Discoverable Bool(true)",
                "Set /org/bluez/hci0 org.bluez.Adapter1 DiscoverableTimeout U32(60)",
                "Set /org/bluez/hci0 org.bluez.Adapter1 Pairable Bool(false)",
                "Set /org/bluez/hci0 org.bluez.Adapter1 PairableTimeout U32(30)",
                "Set /org/bluez/hci0 org.bluez.Adapter1 Alias Str(\"desk\")",
            ]
        );
        assert!(fake.calls().iter().all(|call| call.sender == me));
        // The new values arrive as PropertiesChanged (the fake sends it).
        until(|| {
            let adapter = bluetooth.default_adapter().unwrap();
            !adapter.powered
                && adapter.discoverable
                && adapter.discoverable_timeout == 60
                && !adapter.pairable
                && adapter.pairable_timeout == 30
                && adapter.alias == "desk"
        })
        .await;

        bluetooth.start_discovery(HCI0).await.unwrap();
        until(|| bluetooth.default_adapter().unwrap().discovering).await;
        bluetooth.stop_discovery(HCI0).await.unwrap();
        until(|| !bluetooth.default_adapter().unwrap().discovering).await;
        assert!(fake.has_call("StartDiscovery /org/bluez/hci0"));
        assert!(fake.has_call("StopDiscovery /org/bluez/hci0"));

        let error = bluetooth.set_powered("/org/bluez/hci9", true).await;
        assert!(matches!(error, Err(Error::NotFound(path)) if path == "/org/bluez/hci9"));
        let error = bluetooth.start_discovery(DEV1).await;
        assert!(matches!(error, Err(Error::NotFound(_))));
    });
}

#[test]
fn connect_and_disconnect_show_their_state() {
    let Some((bus, fake)) = start("btconn") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = bus.connect().await.unwrap();
        let bluetooth = Bluetooth::new(&system).unwrap();
        until(|| bluetooth.is_available()).await;
        let (changes, callback) = record::<BluetoothChange>();
        let _subscription = bluetooth.subscribe(callback);
        // The state of DEV2 at each of its changes.
        let states: std::rc::Rc<std::cell::RefCell<Vec<DeviceState>>> = Default::default();
        let (watched, sink) = (bluetooth.clone(), states.clone());
        let _states = bluetooth.subscribe(move |change| {
            if *change == BluetoothChange::Device(DEV2.to_owned()) {
                sink.borrow_mut().push(watched.device(DEV2).unwrap().state);
            }
        });
        fake.set_delay(Duration::from_millis(200));

        let connecting = bluetooth.connect(DEV2);
        let watch = async {
            until(|| bluetooth.device(DEV2).unwrap().state == DeviceState::Connecting).await;
            // The state is held for the delay of the fake's reply.
            assert!(!bluetooth.device(DEV2).unwrap().connected);
        };
        let (result, ()) = futures_lite::future::zip(connecting, watch).await;
        result.unwrap();
        assert!(fake.has_call("Connect /org/bluez/hci0/dev_AA_BB_CC_DD_EE_02"));
        // After the reply the property says Connected; the state never
        // fell back to Disconnected in between.
        let device = bluetooth.device(DEV2).unwrap();
        assert!(device.connected);
        assert_eq!(device.state, DeviceState::Connected);
        let device_changes = changes
            .borrow()
            .iter()
            .filter(|c| **c == BluetoothChange::Device(DEV2.to_owned()))
            .count();
        assert!(device_changes >= 2, "{device_changes}");
        let mut states = states.borrow().clone();
        states.dedup();
        assert_eq!(
            states,
            [DeviceState::Connecting, DeviceState::Connected],
            "no Disconnected between the call and the property"
        );

        let disconnecting = bluetooth.disconnect(DEV1);
        let watch = async {
            until(|| bluetooth.device(DEV1).unwrap().state == DeviceState::Disconnecting).await;
        };
        let (result, ()) = futures_lite::future::zip(disconnecting, watch).await;
        result.unwrap();
        let device = bluetooth.device(DEV1).unwrap();
        assert!(!device.connected);
        assert_eq!(device.state, DeviceState::Disconnected);
        assert!(fake.has_call("Disconnect /org/bluez/hci0/dev_AA_BB_CC_DD_EE_01"));
    });
}

#[test]
fn a_failed_connect_keeps_the_error_and_restores_the_state() {
    let Some((bus, fake)) = start("btfail") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = bus.connect().await.unwrap();
        let bluetooth = Bluetooth::new(&system).unwrap();
        until(|| bluetooth.is_available()).await;
        fake.set_delay(Duration::from_millis(100));
        fake.fail_next("Connect", "org.bluez.Error.Failed");
        let connecting = bluetooth.connect(DEV3);
        let watch = async {
            until(|| bluetooth.device(DEV3).unwrap().state == DeviceState::Connecting).await;
        };
        let (result, ()) = futures_lite::future::zip(connecting, watch).await;
        let error = result.unwrap_err();
        match &error {
            Error::Dbus(inner) => assert_eq!(inner.error_name(), Some("org.bluez.Error.Failed")),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(
            bluetooth.device(DEV3).unwrap().state,
            DeviceState::Disconnected
        );
    });
}

#[test]
fn pair_cancel_trust_block_alias_and_forget() {
    let Some((bus, fake)) = start("btdev") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = bus.connect().await.unwrap();
        let bluetooth = Bluetooth::new(&system).unwrap();
        until(|| bluetooth.is_available()).await;
        fake.set_delay(Duration::from_millis(100));

        let pairing = bluetooth.pair(DEV2);
        let watch = async {
            until(|| bluetooth.device(DEV2).unwrap().pairing).await;
            assert!(!bluetooth.device(DEV2).unwrap().paired);
        };
        let (result, ()) = futures_lite::future::zip(pairing, watch).await;
        result.unwrap();
        let device = bluetooth.device(DEV2).unwrap();
        assert!(!device.pairing);
        assert!(device.paired);
        assert!(fake.has_call("Pair /org/bluez/hci0/dev_AA_BB_CC_DD_EE_02"));

        bluetooth.cancel_pairing(DEV2).await.unwrap();
        assert!(fake.has_call("CancelPairing /org/bluez/hci0/dev_AA_BB_CC_DD_EE_02"));

        bluetooth.set_trusted(DEV2, true).await.unwrap();
        bluetooth.set_blocked(DEV2, true).await.unwrap();
        bluetooth.set_device_alias(DEV2, "Pen").await.unwrap();
        assert!(fake.has_call(
            "Set /org/bluez/hci0/dev_AA_BB_CC_DD_EE_02 org.bluez.Device1 Trusted Bool(true)"
        ));
        assert!(fake.has_call(
            "Set /org/bluez/hci0/dev_AA_BB_CC_DD_EE_02 org.bluez.Device1 Blocked Bool(true)"
        ));
        assert!(fake.has_call(
            "Set /org/bluez/hci0/dev_AA_BB_CC_DD_EE_02 org.bluez.Device1 Alias Str(\"Pen\")"
        ));
        until(|| {
            let device = bluetooth.device(DEV2).unwrap();
            device.trusted && device.blocked && device.alias == "Pen"
        })
        .await;

        bluetooth.remove_device(DEV3).await.unwrap();
        assert!(
            fake.has_call("RemoveDevice /org/bluez/hci0 /org/bluez/hci0/dev_AA_BB_CC_DD_EE_03")
        );
        until(|| bluetooth.device(DEV3).is_none()).await;

        for result in [
            bluetooth.connect("/org/bluez/hci0/dev_nope").await,
            bluetooth.pair("/org/bluez/hci0/dev_nope").await,
            bluetooth.set_trusted(HCI0, true).await,
            bluetooth.remove_device(HCI0).await,
        ] {
            assert!(matches!(result, Err(Error::NotFound(_))), "{result:?}");
        }
        settle(Duration::from_millis(10)).await;
    });
}

#[test]
fn a_cancelled_call_gives_the_state_back() {
    let Some((bus, fake)) = start("btcncl") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = bus.connect().await.unwrap();
        let bluetooth = Bluetooth::new(&system).unwrap();
        until(|| bluetooth.is_available()).await;
        fake.set_delay(Duration::from_secs(5));
        let task = hypertk_core::spawn_local({
            let bluetooth = bluetooth.clone();
            async move {
                let _ = bluetooth.connect(DEV2).await;
            }
        });
        until(|| bluetooth.device(DEV2).unwrap().state == DeviceState::Connecting).await;
        drop(task);
        until(|| bluetooth.device(DEV2).unwrap().state == DeviceState::Disconnected).await;
    });
}
