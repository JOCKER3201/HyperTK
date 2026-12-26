//! HyperTK, no upstream counterpart: `hypertk-svc-network`'s manager, Wi-Fi,
//! hotspot and VPN against a fake NetworkManager on a private bus
//! (`tests/support/fake_nm.rs`).
//!
//! Expected values come from the installed interface descriptions
//! (`org.freedesktop.NetworkManager*.xml`: names, signatures, property
//! types), `nm-settings-dbus(5)`, nmcli(1) (column names, the default order
//! `active:name:path`) and the QML shell's `Core/NmConnections.qml`,
//! `Core/Hotspot.qml`, `Core/VpnConnections.qml`, never from running the
//! code under test. Every wait is bounded (20 s).

mod support;

use std::collections::BTreeMap;
use std::time::Duration;

use hypertk_core::EventLoop;
use hypertk_dbus::testing::PrivateBus;
use hypertk_dbus::zvariant::OwnedObjectPath;
use hypertk_dbus::{Bus, Secret};
use hypertk_svc_network::{
    ActiveState, ConnectionFailure, ConnectionSettings, Connectivity, DeviceState,
    DeviceStateReason, DeviceType, Error, NetworkChange, NetworkManager, NmState, VpnState,
    WifiSecurity,
};
use support::fake_nm::{self as fake, FakeNm, SettingsMap};
use support::{record, run, settle, until};

struct Env {
    event_loop: EventLoop,
    fake: FakeNm,
    system: Bus,
    _bus: PrivateBus,
}

fn setup(tag: &str) -> Option<Env> {
    let event_loop = EventLoop::new().unwrap();
    let bus = PrivateBus::start(tag)?;
    let fake = FakeNm::start(&bus);
    let system = run(&event_loop, bus.connect()).unwrap();
    Some(Env {
        event_loop,
        fake,
        system,
        _bus: bus,
    })
}

/// A service that has loaded.
fn loaded(env: &Env) -> NetworkManager {
    let nm = NetworkManager::new(&env.system).unwrap();
    run(&env.event_loop, until(|| nm.is_available()));
    nm
}

fn path(text: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(text.to_owned()).unwrap()
}

// ---- loading ------------------------------------------------------------------

#[test]
fn loads_the_manager_devices_and_addresses() {
    let Some(env) = setup("nmload") else { return };
    let nm = NetworkManager::new(&env.system).unwrap();
    assert!(!nm.is_available());
    let (events, callback) = record::<NetworkChange>();
    let _subscription = nm.subscribe(callback);
    run(&env.event_loop, until(|| nm.is_available()));
    run(&env.event_loop, settle(Duration::from_millis(200)));

    let manager = nm.manager();
    assert_eq!(manager.state, NmState::ConnectedGlobal);
    assert_eq!(manager.connectivity, Connectivity::Full);
    assert!(manager.networking_enabled);
    assert!(manager.wireless_enabled);
    assert!(manager.wireless_hardware_enabled);
    assert_eq!(manager.primary_connection, Some(fake::active(2)));
    assert_eq!(manager.primary_connection_type, "802-3-ethernet");
    assert_eq!(manager.activating_connection, None);
    assert_eq!(manager.version, "1.54.0");

    let devices = nm.devices();
    let paths: Vec<&str> = devices.iter().map(|device| device.path.as_str()).collect();
    assert_eq!(paths, [fake::device(1), fake::device(2)]);
    let wifi = nm.wifi_device().unwrap();
    assert_eq!(wifi.path, fake::device(2));
    assert_eq!(wifi.interface, "wlan0");
    assert_eq!(wifi.device_type, DeviceType::Wifi);
    assert_eq!(wifi.state, DeviceState::Activated);
    assert!(wifi.can_be_access_point());
    assert_eq!(wifi.ip4_gateway, "192.168.1.1");
    assert_eq!(wifi.ip4_addresses.len(), 1);
    assert_eq!(wifi.ip4_addresses[0].address.to_string(), "192.168.1.23");
    assert_eq!(wifi.ip4_addresses[0].prefix, 24);
    assert_eq!(wifi.active_connection, Some(fake::active(1)));
    let details = wifi.wifi.unwrap();
    assert_eq!(details.access_points.len(), 8);
    assert_eq!(details.active_access_point, Some(fake::ap(1)));
    assert_eq!(details.last_scan, Some(1234));
    let wired = nm.connected_wired_device().unwrap();
    assert_eq!(wired.path, fake::device(1));
    assert!(wired.is_connected());
    assert_eq!(wired.wired_speed, Some(1000));
    assert_eq!(wired.ip4_addresses.len(), 0);
    assert_eq!(
        nm.device_by_interface("wlan0").unwrap().path,
        fake::device(2)
    );

    // One announcement stands for everything that was there.
    assert_eq!(*events.borrow(), [NetworkChange::Available(true)]);

    let actives = nm.active_connections();
    assert_eq!(actives.len(), 2);
    assert_eq!(actives[0].state, ActiveState::Activated);
    assert_eq!(actives[0].specific_object, Some(fake::ap(1)));
    assert!(actives[1].default4);
    assert_eq!(nm.connections().len(), 5);
    assert_eq!(
        nm.connection_by_uuid(&fake::uuid(3)).unwrap().id(),
        "Work VPN"
    );
}

// ---- Wi-Fi networks -----------------------------------------------------------

#[test]
fn groups_access_points_into_networks() {
    let Some(env) = setup("nmnets") else { return };
    let nm = loaded(&env);
    let aps = nm.access_points(&fake::device(2));
    assert_eq!(aps.len(), 8);
    assert_eq!(aps[2].ssid_text(), "Café ☕");
    assert_eq!(aps[0].bssid, "00:11:22:33:44:01");
    let security: Vec<WifiSecurity> = aps.iter().map(|ap| ap.security()).collect();
    assert_eq!(
        security,
        [
            WifiSecurity::Wpa2Psk,
            WifiSecurity::Wpa2Psk,
            WifiSecurity::Open,
            WifiSecurity::Open,
            WifiSecurity::StaticWep,
            WifiSecurity::Wpa2Eap,
            WifiSecurity::Sae,
            WifiSecurity::Owe,
        ]
    );

    let networks = nm.wifi_networks(&fake::device(2));
    let names: Vec<&str> = networks
        .iter()
        .map(|network| network.name.as_str())
        .collect();
    assert_eq!(names, ["Home", "Café ☕", "Old", "Corp", "New3", "Free"]);
    let home = &networks[0];
    assert_eq!(home.access_points, [fake::ap(1), fake::ap(2)]);
    assert!((home.strength - 0.8).abs() < 1e-9);
    assert!(home.known);
    assert_eq!(home.profiles, [fake::uuid(1)]);
    assert!(home.connected);
    assert!(!home.state_changing);
    assert_eq!(home.security, WifiSecurity::Wpa2Psk);
    let cafe = &networks[1];
    assert_eq!(cafe.security, WifiSecurity::Open);
    assert!((cafe.strength - 0.6).abs() < 1e-9);
    assert!(!cafe.known);
    assert!(!cafe.connected);
    assert_eq!(
        nm.connected_wifi_network(&fake::device(2)).unwrap().name,
        "Home"
    );
    // The Ethernet device has no networks; neither has an unknown path.
    assert!(nm.wifi_networks(&fake::device(1)).is_empty());
    assert!(nm.wifi_networks("/nowhere").is_empty());
}

#[test]
fn a_network_is_state_changing_while_its_connection_activates() {
    let Some(env) = setup("nmchg") else { return };
    let nm = loaded(&env);
    let (events, callback) = record::<NetworkChange>();
    let _subscription = nm.subscribe(callback);
    env.fake
        .set_property(&fake::active(1), fake::ACTIVE, "State", fake::v(1u32));
    run(
        &env.event_loop,
        until(|| {
            events
                .borrow()
                .contains(&NetworkChange::ActiveConnection(fake::active(1)))
        }),
    );
    let home = nm.wifi_networks(&fake::device(2)).remove(0);
    assert!(home.state_changing);
    env.fake
        .set_property(&fake::active(1), fake::ACTIVE, "State", fake::v(2u32));
    run(
        &env.event_loop,
        until(|| {
            events
                .borrow()
                .iter()
                .filter(|event| **event == NetworkChange::ActiveConnection(fake::active(1)))
                .count()
                == 2
        }),
    );
    assert!(!nm.wifi_networks(&fake::device(2)).remove(0).state_changing);
}

// ---- summaries ----------------------------------------------------------------

#[test]
fn summarises_the_profiles_as_nmcli_lists_them() {
    let Some(env) = setup("nmsum") else { return };
    let nm = loaded(&env);
    let rows = nm.connection_summaries();
    let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
    // nmcli puts the profile that holds the default route first, then the
    // other active ones, then the rest, each group by name (bytewise).
    assert_eq!(
        names,
        ["Wired connection 1", "Home", "Hotspot", "Work VPN", "wg0"]
    );
    let home = &rows[1];
    assert_eq!(home.uuid, fake::uuid(1));
    assert_eq!(home.connection_type, "802-11-wireless");
    assert!(home.active);
    assert_eq!(home.state, ActiveState::Activated);
    assert_eq!(home.state.nmcli_text(), "activated");
    assert_eq!(home.timestamp, 1_700_000_000);
    assert_eq!(home.path, fake::profile(1));
    assert!(rows[0].active && rows[0].timestamp == 1_700_000_050);
    for row in &rows[2..] {
        assert!(!row.active);
        assert_eq!(row.state, ActiveState::Unknown);
        assert_eq!(row.state.nmcli_text(), "");
    }
    assert_eq!(rows[3].timestamp, 1_700_000_100);
}

/// The system's own tool reads the same rows from the fake, when it can.
#[test]
fn matches_nmclis_own_rows_when_it_can_read_the_fake() {
    use std::process::{Command, Stdio};
    let Some(env) = setup("nmcli") else { return };
    let nm = loaded(&env);
    let Some(nmcli) = std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| dir.join("nmcli"))
            .find(|candidate| candidate.is_file())
    }) else {
        eprintln!("skipped: nmcli not found");
        return;
    };
    let address = env._bus.address().to_owned();
    let mut child = Command::new(nmcli)
        .args([
            "-t",
            "-f",
            "NAME,UUID,TYPE,ACTIVE,STATE,TIMESTAMP",
            "connection",
            "show",
        ])
        .env_clear()
        .env("DBUS_SYSTEM_BUS_ADDRESS", address)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if std::time::Instant::now() > deadline {
            child.kill().ok();
            child.wait().ok();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let output = child.stdout.take().map(|mut out| {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut out, &mut text).ok();
        text
    });
    match (status, output) {
        (Some(status), Some(text)) if status.success() => {
            let rows: Vec<Vec<String>> = text
                .lines()
                .map(|line| {
                    // Terse mode escapes `:` and `\` with a backslash.
                    let mut fields = vec![String::new()];
                    let mut chars = line.chars();
                    while let Some(c) = chars.next() {
                        match c {
                            '\\' => fields.last_mut().unwrap().extend(chars.next()),
                            ':' => fields.push(String::new()),
                            other => fields.last_mut().unwrap().push(other),
                        }
                    }
                    fields
                })
                .collect();
            let ours: Vec<Vec<String>> = nm
                .connection_summaries()
                .iter()
                .map(|row| {
                    vec![
                        row.name.clone(),
                        row.uuid.clone(),
                        row.connection_type.clone(),
                        String::from(if row.active { "yes" } else { "no" }),
                        row.state.nmcli_text().to_owned(),
                        row.timestamp.to_string(),
                    ]
                })
                .collect();
            assert_eq!(rows, ours);
        }
        _ => eprintln!("skipped: nmcli cannot use the fake"),
    }
}

// ---- changes ------------------------------------------------------------------

#[test]
fn follows_property_changes_and_failures() {
    let Some(env) = setup("nmprop") else { return };
    let nm = loaded(&env);
    let (events, callback) = record::<NetworkChange>();
    let _subscription = nm.subscribe(callback);

    env.fake
        .set_property(&fake::ap(2), fake::ACCESS_POINT, "Strength", fake::v(55u8));
    run(
        &env.event_loop,
        until(|| {
            events
                .borrow()
                .contains(&NetworkChange::AccessPoint(fake::ap(2)))
        }),
    );
    assert_eq!(nm.access_point(&fake::ap(2)).unwrap().strength, 55);

    env.fake
        .set_property(fake::NM, fake::MANAGER, "State", fake::v(40u32));
    run(
        &env.event_loop,
        until(|| events.borrow().contains(&NetworkChange::Manager)),
    );
    assert_eq!(nm.manager().state, NmState::Connecting);

    env.fake.emit(
        &fake::device(2),
        fake::DEVICE,
        "StateChanged",
        &(120u32, 50u32, 7u32),
    );
    run(
        &env.event_loop,
        until(|| {
            events.borrow().iter().any(|event| {
                matches!(event, NetworkChange::DeviceFailed { device, reason }
                    if *device == fake::device(2) && *reason == DeviceStateReason(7))
            })
        }),
    );
    assert_eq!(
        ConnectionFailure::from_reason(DeviceStateReason(7)),
        ConnectionFailure::NoSecrets
    );
}

#[test]
fn follows_new_updated_and_removed_profiles() {
    let Some(env) = setup("nmprof") else { return };
    let nm = loaded(&env);
    let (events, callback) = record::<(NetworkChange, bool)>();
    let watcher = nm.clone();
    let mut callback = callback;
    let _subscription = nm.subscribe(move |change| {
        // The settings are in the cache by the time the change is announced.
        let known = match change {
            NetworkChange::ConnectionAdded(path) | NetworkChange::Connection(path) => {
                watcher.connection(path).is_some()
            }
            _ => true,
        };
        callback(&(change.clone(), known));
    });
    let reads = env.fake.count("GetSettings");

    env.fake.add_profile(
        6,
        fake::settings(vec![(
            "connection",
            vec![
                ("id", fake::s("Cafe")),
                ("uuid", fake::s(&fake::uuid(6))),
                ("type", fake::s("802-11-wireless")),
            ],
        )]),
    );
    run(
        &env.event_loop,
        until(|| {
            events
                .borrow()
                .contains(&(NetworkChange::ConnectionAdded(fake::profile(6)), true))
        }),
    );
    assert!(env.fake.count("GetSettings") > reads);
    assert_eq!(nm.connection(&fake::profile(6)).unwrap().id(), "Cafe");
    assert_eq!(nm.connections().len(), 6);

    let reads = env.fake.count("GetSettings");
    let mut renamed = env.fake.profile_settings(&fake::profile(1)).unwrap();
    renamed
        .get_mut("connection")
        .unwrap()
        .insert(String::from("id"), fake::s("Home 2"));
    env.fake.update_profile(&fake::profile(1), renamed);
    run(
        &env.event_loop,
        until(|| {
            events
                .borrow()
                .contains(&(NetworkChange::Connection(fake::profile(1)), true))
        }),
    );
    assert!(env.fake.count("GetSettings") > reads);
    assert_eq!(nm.connection(&fake::profile(1)).unwrap().id(), "Home 2");

    // Removed: the list property and the object go.
    let mut list = env
        .fake
        .path_list(fake::SETTINGS_PATH, fake::SETTINGS, "Connections");
    list.retain(|path| *path != fake::profile(6));
    env.fake.remove_object(&fake::profile(6));
    env.fake.set_property(
        fake::SETTINGS_PATH,
        fake::SETTINGS,
        "Connections",
        fake::ao(&list),
    );
    run(
        &env.event_loop,
        until(|| {
            events
                .borrow()
                .iter()
                .any(|(event, _)| *event == NetworkChange::ConnectionRemoved(fake::profile(6)))
        }),
    );
    assert!(nm.connection(&fake::profile(6)).is_none());
}

#[test]
fn follows_added_and_removed_devices_and_access_points() {
    let Some(env) = setup("nmdev") else { return };
    let nm = loaded(&env);
    let (events, callback) = record::<NetworkChange>();
    let _subscription = nm.subscribe(callback);

    // A new access point: the object first, then the device's list.
    env.fake.add_object(
        &fake::ap(9),
        BTreeMap::from([(
            fake::ACCESS_POINT.to_owned(),
            fake::props(vec![
                ("Flags", fake::v(0u32)),
                ("WpaFlags", fake::v(0u32)),
                ("RsnFlags", fake::v(0u32)),
                ("Ssid", fake::ay(b"Newcomer")),
                ("Strength", fake::v(70u8)),
                ("HwAddress", fake::s("00:11:22:33:44:09")),
            ]),
        )]),
    );
    assert_eq!(nm.access_points(&fake::device(2)).len(), 8);
    let mut list = env
        .fake
        .path_list(&fake::device(2), fake::WIRELESS, "AccessPoints");
    list.push(fake::ap(9));
    env.fake.set_property(
        &fake::device(2),
        fake::WIRELESS,
        "AccessPoints",
        fake::ao(&list),
    );
    run(
        &env.event_loop,
        until(|| {
            events.borrow().contains(&NetworkChange::AccessPointAdded {
                device: fake::device(2),
                path: fake::ap(9),
            })
        }),
    );
    assert_eq!(nm.access_points(&fake::device(2)).len(), 9);
    assert!(
        nm.wifi_networks(&fake::device(2))
            .iter()
            .any(|n| n.name == "Newcomer")
    );

    // And gone: the list first, then the object.
    list.retain(|path| *path != fake::ap(9));
    env.fake.set_property(
        &fake::device(2),
        fake::WIRELESS,
        "AccessPoints",
        fake::ao(&list),
    );
    env.fake.remove_object(&fake::ap(9));
    run(
        &env.event_loop,
        until(|| {
            events
                .borrow()
                .contains(&NetworkChange::AccessPointRemoved {
                    device: fake::device(2),
                    path: fake::ap(9),
                })
        }),
    );

    // A device removed with its listing.
    let mut devices = env.fake.path_list(fake::NM, fake::MANAGER, "Devices");
    devices.retain(|path| *path != fake::device(1));
    env.fake
        .set_property(fake::NM, fake::MANAGER, "Devices", fake::ao(&devices));
    run(
        &env.event_loop,
        until(|| {
            events
                .borrow()
                .contains(&NetworkChange::DeviceRemoved(fake::device(1)))
        }),
    );
    assert_eq!(nm.devices().len(), 1);
    assert!(nm.connected_wired_device().is_none());
}

#[test]
fn clears_when_networkmanager_leaves_and_reloads_when_it_returns() {
    let Some(env) = setup("nmgone") else { return };
    let nm = loaded(&env);
    let (events, callback) = record::<NetworkChange>();
    let _subscription = nm.subscribe(callback);
    env.fake.release_name();
    run(&env.event_loop, until(|| !nm.is_available()));
    assert!(nm.devices().is_empty());
    assert!(nm.connections().is_empty());
    assert!(nm.active_connections().is_empty());
    assert!(nm.wifi_device().is_none());
    assert_eq!(nm.manager(), Default::default());
    assert_eq!(*events.borrow(), [NetworkChange::Available(false)]);
    assert!(matches!(
        run(&env.event_loop, nm.activate_by_uuid(&fake::uuid(3))),
        Err(Error::Unavailable)
    ));
    env.fake.take_name();
    run(&env.event_loop, until(|| nm.is_available()));
    assert_eq!(nm.devices().len(), 2);
    assert_eq!(nm.connections().len(), 5);
    assert_eq!(
        *events.borrow(),
        [
            NetworkChange::Available(false),
            NetworkChange::Available(true)
        ]
    );
}

// ---- methods ------------------------------------------------------------------

#[test]
fn calls_the_general_methods() {
    let Some(env) = setup("nmcall") else { return };
    let nm = loaded(&env);
    run(&env.event_loop, nm.set_wireless_enabled(false)).unwrap();
    let sets = env.fake.calls_of("Set");
    assert_eq!(sets.len(), 1);
    assert_eq!(sets[0].path, fake::NM);
    let (interface, name, value): (String, String, hypertk_dbus::zvariant::OwnedValue) =
        sets[0].args();
    assert_eq!(interface, fake::MANAGER);
    assert_eq!(name, "WirelessEnabled");
    assert!(!value.downcast_ref::<bool>().unwrap());
    run(&env.event_loop, until(|| !nm.manager().wireless_enabled));

    run(&env.event_loop, nm.set_networking_enabled(false)).unwrap();
    let enable = env.fake.calls_of("Enable");
    assert!(!enable[0].args::<bool>());

    assert_eq!(
        run(&env.event_loop, nm.check_connectivity()).unwrap(),
        Connectivity::Full
    );

    let active = run(&env.event_loop, nm.activate_by_uuid(&fake::uuid(3))).unwrap();
    assert!(active.starts_with(&format!("{}/ActiveConnection/", fake::NM)));
    let activations = env.fake.calls_of("ActivateConnection");
    assert_eq!(
        activations[0].args::<(OwnedObjectPath, OwnedObjectPath, OwnedObjectPath)>(),
        (path(&fake::profile(3)), path("/"), path("/"))
    );
    assert!(matches!(
        run(&env.event_loop, nm.activate_by_uuid("no-such-uuid")),
        Err(Error::NotFound(_))
    ));

    run(&env.event_loop, nm.deactivate_by_uuid(&fake::uuid(1))).unwrap();
    assert_eq!(
        env.fake.calls_of("DeactivateConnection")[0].args::<OwnedObjectPath>(),
        path(&fake::active(1))
    );
    assert!(matches!(
        run(&env.event_loop, nm.deactivate_by_uuid(&fake::uuid(4))),
        Err(Error::NotFound(_))
    ));
    assert_eq!(env.fake.count("DeactivateConnection"), 1);

    run(&env.event_loop, nm.disconnect_device(&fake::device(2))).unwrap();
    assert_eq!(env.fake.calls_of("Disconnect")[0].path, fake::device(2));
    assert!(matches!(
        run(&env.event_loop, nm.disconnect_device("/nowhere")),
        Err(Error::NotFound(_))
    ));
}

#[test]
fn edits_profiles_and_reads_secrets() {
    let Some(env) = setup("nmedit") else { return };
    let nm = loaded(&env);
    let added = fake::settings(vec![(
        "connection",
        vec![("id", fake::s("Test")), ("type", fake::s("802-3-ethernet"))],
    )]);
    let new = run(
        &env.event_loop,
        nm.add_connection(&ConnectionSettings::from_map(added.clone())),
    )
    .unwrap();
    assert!(new.starts_with(&format!("{}/Settings/", fake::NM)));
    assert_eq!(
        env.fake.calls_of("AddConnection")[0].args::<SettingsMap>(),
        added
    );

    let mut changed = added.clone();
    changed
        .get_mut("connection")
        .unwrap()
        .insert(String::from("id"), fake::s("Renamed"));
    run(
        &env.event_loop,
        nm.update_connection(
            &fake::profile(2),
            &ConnectionSettings::from_map(changed.clone()),
        ),
    )
    .unwrap();
    let updates = env.fake.calls_of("Update");
    assert_eq!(updates[0].path, fake::profile(2));
    assert_eq!(updates[0].args::<SettingsMap>(), changed);

    run(&env.event_loop, nm.delete_connection(&fake::profile(4))).unwrap();
    assert_eq!(env.fake.calls_of("Delete")[0].path, fake::profile(4));

    let secrets = run(
        &env.event_loop,
        nm.connection_secrets(&fake::profile(5), "802-11-wireless-security"),
    )
    .unwrap();
    assert_eq!(
        secrets
            .get_str("802-11-wireless-security", "psk")
            .as_deref(),
        Some("secretpass")
    );
    let calls = env.fake.calls_of("GetSecrets");
    assert_eq!(calls[0].args::<String>(), "802-11-wireless-security");

    let read = run(&env.event_loop, nm.connection_settings(&fake::profile(1))).unwrap();
    assert_eq!(read.id().as_deref(), Some("Home"));
    assert_eq!(read.timestamp(), 1_700_000_000);
}

#[test]
fn scans_while_a_handle_lives() {
    let Some(env) = setup("nmscan") else { return };
    let nm = loaded(&env);
    assert!(matches!(
        nm.start_scanning(&fake::device(1)),
        Err(Error::Unsupported(_))
    ));
    assert!(matches!(
        nm.start_scanning("/nowhere"),
        Err(Error::NotFound(_))
    ));
    let handle = nm.start_scanning(&fake::device(2)).unwrap();
    assert_eq!(handle.device(), fake::device(2));
    run(
        &env.event_loop,
        until(|| env.fake.count("RequestScan") == 1),
    );
    let scan = &env.fake.calls_of("RequestScan")[0];
    assert_eq!(scan.path, fake::device(2));
    assert!(
        scan.args::<std::collections::HashMap<String, hypertk_dbus::zvariant::OwnedValue>>()
            .is_empty()
    );
    drop(handle);
    run(&env.event_loop, settle(Duration::from_millis(300)));
    assert_eq!(env.fake.count("RequestScan"), 1);
    // One more by hand.
    run(&env.event_loop, nm.request_scan(&fake::device(2))).unwrap();
    assert_eq!(env.fake.count("RequestScan"), 2);
}

/// The repeat takes one `SCAN_INTERVAL` of real time; two handles share the
/// one timer.
#[test]
fn scans_again_every_interval_with_one_timer_for_two_handles() {
    let Some(env) = setup("nmscan2") else { return };
    let nm = loaded(&env);
    let first = nm.start_scanning(&fake::device(2)).unwrap();
    let second = nm.start_scanning(&fake::device(2)).unwrap();
    run(
        &env.event_loop,
        until(|| env.fake.count("RequestScan") == 2),
    );
    run(
        &env.event_loop,
        settle(hypertk_svc_network::manager::SCAN_INTERVAL + Duration::from_millis(500)),
    );
    // Two at the start (one per handle), one more for the interval.
    assert_eq!(env.fake.count("RequestScan"), 3);
    drop(first);
    run(
        &env.event_loop,
        settle(hypertk_svc_network::manager::SCAN_INTERVAL + Duration::from_millis(500)),
    );
    assert_eq!(env.fake.count("RequestScan"), 4);
    drop(second);
}

// ---- connecting ---------------------------------------------------------------

fn expected_station(
    ssid: &[u8],
    security: Vec<(&str, hypertk_dbus::zvariant::OwnedValue)>,
) -> SettingsMap {
    let id = String::from_utf8_lossy(ssid).into_owned();
    let mut expected = fake::settings(vec![
        (
            "connection",
            vec![("type", fake::s("802-11-wireless")), ("id", fake::s(&id))],
        ),
        (
            "802-11-wireless",
            vec![
                ("ssid", fake::ay(ssid)),
                ("mode", fake::s("infrastructure")),
            ],
        ),
    ]);
    if !security.is_empty() {
        expected.insert(
            String::from("802-11-wireless-security"),
            fake::props(security),
        );
    }
    expected
}

#[test]
fn connects_to_new_networks() {
    let Some(env) = setup("nmconn") else { return };
    let nm = loaded(&env);
    let device = fake::device(2);

    let active = run(
        &env.event_loop,
        nm.connect_wifi(&device, "Café ☕".as_bytes(), None),
    )
    .unwrap();
    assert!(active.contains("/ActiveConnection/"));
    let calls = env.fake.calls_of("AddAndActivateConnection");
    assert_eq!(
        calls[0].args::<(SettingsMap, OwnedObjectPath, OwnedObjectPath)>(),
        (
            expected_station("Café ☕".as_bytes(), vec![]),
            path(&device),
            path(&fake::ap(3))
        )
    );

    let secret = Secret::copy_from("correct horse");
    run(
        &env.event_loop,
        nm.connect_wifi(&device, b"New3", Some(&secret)),
    )
    .unwrap();
    let calls = env.fake.calls_of("AddAndActivateConnection");
    assert_eq!(
        calls[1].args::<(SettingsMap, OwnedObjectPath, OwnedObjectPath)>(),
        (
            expected_station(
                b"New3",
                vec![
                    ("key-mgmt", fake::s("sae")),
                    ("psk", fake::s("correct horse"))
                ]
            ),
            path(&device),
            path(&fake::ap(7))
        )
    );

    run(
        &env.event_loop,
        nm.connect_wifi(&device, b"Old", Some(&Secret::copy_from("abcde"))),
    )
    .unwrap();
    run(
        &env.event_loop,
        nm.connect_wifi(
            &device,
            b"Old",
            Some(&Secret::copy_from("my long passphrase")),
        ),
    )
    .unwrap();
    let calls = env.fake.calls_of("AddAndActivateConnection");
    assert_eq!(
        calls[2]
            .args::<(SettingsMap, OwnedObjectPath, OwnedObjectPath)>()
            .0,
        expected_station(
            b"Old",
            vec![
                ("key-mgmt", fake::s("none")),
                ("wep-key0", fake::s("abcde")),
                ("wep-key-type", fake::v(1u32)),
            ]
        )
    );
    assert_eq!(
        calls[3]
            .args::<(SettingsMap, OwnedObjectPath, OwnedObjectPath)>()
            .0["802-11-wireless-security"]["wep-key-type"],
        fake::v(2u32)
    );

    // A secured network without a secret is still added: the secret agent
    // is asked for the key then.
    run(&env.event_loop, nm.connect_wifi(&device, b"New3", None)).unwrap();
    let calls = env.fake.calls_of("AddAndActivateConnection");
    assert_eq!(
        calls[4]
            .args::<(SettingsMap, OwnedObjectPath, OwnedObjectPath)>()
            .0,
        expected_station(b"New3", vec![("key-mgmt", fake::s("sae"))])
    );

    run(&env.event_loop, nm.connect_wifi(&device, b"Free", None)).unwrap();
    let calls = env.fake.calls_of("AddAndActivateConnection");
    assert_eq!(
        calls[5]
            .args::<(SettingsMap, OwnedObjectPath, OwnedObjectPath)>()
            .0,
        expected_station(b"Free", vec![("key-mgmt", fake::s("owe"))])
    );
}

#[test]
fn refuses_what_it_can_check_before_sending() {
    let Some(env) = setup("nmbad") else { return };
    let nm = loaded(&env);
    let device = fake::device(2);
    for (ssid, secret) in [
        (&b"Corp"[..], Some("a password")),
        (b"New3", Some("short")),
        ("Café ☕".as_bytes(), Some("x")),
    ] {
        let secret = secret.map(Secret::copy_from);
        let result = run(
            &env.event_loop,
            nm.connect_wifi(&device, ssid, secret.as_ref()),
        );
        assert!(
            matches!(result, Err(Error::InvalidArgument(_))),
            "{ssid:?}: {result:?}"
        );
    }
    assert!(matches!(
        run(&env.event_loop, nm.connect_wifi(&device, b"Nowhere", None)),
        Err(Error::NotFound(_))
    ));
    assert!(matches!(
        run(
            &env.event_loop,
            nm.connect_wifi(&fake::device(1), b"Home", None)
        ),
        Err(Error::Unsupported(_))
    ));
    assert_eq!(env.fake.count("AddAndActivateConnection"), 0);
    assert_eq!(env.fake.count("ActivateConnection"), 0);
    assert_eq!(env.fake.count("Update"), 0);
}

#[test]
fn connects_to_known_networks_and_forgets_them() {
    let Some(env) = setup("nmknown") else { return };
    let nm = loaded(&env);
    let device = fake::device(2);
    run(&env.event_loop, nm.connect_wifi(&device, b"Home", None)).unwrap();
    assert_eq!(
        env.fake.calls_of("ActivateConnection")[0].args::<(
            OwnedObjectPath,
            OwnedObjectPath,
            OwnedObjectPath
        )>(),
        (path(&fake::profile(1)), path(&device), path(&fake::ap(1)))
    );
    assert_eq!(env.fake.count("Update"), 0);

    run(
        &env.event_loop,
        nm.connect_wifi(&device, b"Home", Some(&Secret::copy_from("newpassword"))),
    )
    .unwrap();
    let updates = env.fake.calls_of("Update");
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].path, fake::profile(1));
    let sent = updates[0].args::<SettingsMap>();
    assert_eq!(
        sent["802-11-wireless-security"]["psk"],
        fake::s("newpassword")
    );
    assert_eq!(
        sent["802-11-wireless-security"]["key-mgmt"],
        fake::s("wpa-psk")
    );
    assert_eq!(sent["connection"]["id"], fake::s("Home"));
    let activations = env.fake.calls_of("ActivateConnection");
    assert_eq!(activations.len(), 2);
    // The update comes before the second activation.
    let order: Vec<String> = env
        .fake
        .calls()
        .into_iter()
        .map(|call| call.member)
        .collect();
    let update = order.iter().position(|member| member == "Update").unwrap();
    let last = order
        .iter()
        .rposition(|member| member == "ActivateConnection")
        .unwrap();
    assert!(update < last);

    run(&env.event_loop, nm.disconnect_wifi(&device, b"Home")).unwrap();
    assert_eq!(env.fake.count("Disconnect"), 1);
    // Not connected to it: nothing to do.
    run(&env.event_loop, nm.disconnect_wifi(&device, b"Old")).unwrap();
    assert_eq!(env.fake.count("Disconnect"), 1);

    run(&env.event_loop, nm.forget_wifi(&device, b"Home")).unwrap();
    let deletes = env.fake.calls_of("Delete");
    assert_eq!(deletes.len(), 1);
    assert_eq!(deletes[0].path, fake::profile(1));
}

// ---- the hotspot --------------------------------------------------------------

#[test]
fn reports_the_hotspot() {
    let Some(env) = setup("nmhot") else { return };
    let nm = loaded(&env);
    let state = nm.hotspot();
    assert!(state.supported);
    assert_eq!(state.device, "wlan0");
    assert_eq!(state.profile, Some(fake::uuid(5)));
    assert_eq!(state.ssid, "Hotspot_1234");
    assert!(!state.enabled);
    assert!(!state.activating);

    env.fake.add_active(3, 5, 2, Some(2), false);
    run(&env.event_loop, until(|| nm.hotspot().enabled));
    assert!(!nm.hotspot().activating);
    env.fake
        .set_property(&fake::active(3), fake::ACTIVE, "State", fake::v(1u32));
    run(&env.event_loop, until(|| nm.hotspot().activating));
    assert!(!nm.hotspot().enabled);

    // The hotspot profile is not a "known network" of the Wi-Fi list.
    assert!(
        nm.wifi_networks(&fake::device(2))
            .iter()
            .all(|network| network.profiles != [fake::uuid(5)])
    );
}

#[test]
fn configures_the_hotspot() {
    let Some(env) = setup("nmhot2") else { return };
    let nm = loaded(&env);
    let password = Secret::copy_from("password123");
    let uuid = run(
        &env.event_loop,
        nm.configure_hotspot("MyHotspot", &password),
    )
    .unwrap();
    assert_eq!(uuid, fake::uuid(5));
    let updates = env.fake.calls_of("Update");
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].path, fake::profile(5));
    let sent = updates[0].args::<SettingsMap>();
    assert_eq!(sent["802-11-wireless"]["ssid"], fake::ay(b"MyHotspot"));
    assert_eq!(sent["802-11-wireless"]["mode"], fake::s("ap"));
    assert_eq!(
        sent["802-11-wireless-security"]["key-mgmt"],
        fake::s("wpa-psk")
    );
    assert_eq!(
        sent["802-11-wireless-security"]["psk"],
        fake::s("password123")
    );
    // Not running: no restart.
    assert_eq!(env.fake.count("ActivateConnection"), 0);

    // Running: the profile is activated again after the update.
    env.fake.add_active(3, 5, 2, Some(2), false);
    run(&env.event_loop, until(|| nm.hotspot().enabled));
    run(
        &env.event_loop,
        nm.configure_hotspot("MyHotspot2", &Secret::copy_from("password456")),
    )
    .unwrap();
    let order: Vec<String> = env
        .fake
        .calls()
        .into_iter()
        .map(|call| call.member)
        .filter(|member| member != "GetSettings")
        .collect();
    assert_eq!(order, ["Update", "Update", "ActivateConnection"]);
    assert_eq!(
        env.fake.calls_of("ActivateConnection")[0].args::<(
            OwnedObjectPath,
            OwnedObjectPath,
            OwnedObjectPath
        )>(),
        (path(&fake::profile(5)), path(&fake::device(2)), path("/"))
    );

    // Refused before anything is sent.
    env.fake.clear_calls();
    for (ssid, password) in [
        ("x".repeat(33), "password123"),
        (String::from("MyHotspot"), "short"),
        (String::from("MyHotspot"), &"0123456789abcdef".repeat(4)),
    ] {
        let result = run(
            &env.event_loop,
            nm.configure_hotspot(&ssid, &Secret::copy_from(password)),
        );
        assert!(
            matches!(result, Err(Error::InvalidArgument(_))),
            "{result:?}"
        );
    }
    assert!(env.fake.calls().is_empty());
}

#[test]
fn makes_a_hotspot_profile_when_there_is_none() {
    let Some(env) = setup("nmhot3") else { return };
    // Without the hotspot profile.
    let mut list = env
        .fake
        .path_list(fake::SETTINGS_PATH, fake::SETTINGS, "Connections");
    list.retain(|path| *path != fake::profile(5));
    env.fake.set_property(
        fake::SETTINGS_PATH,
        fake::SETTINGS,
        "Connections",
        fake::ao(&list),
    );
    env.fake.remove_object(&fake::profile(5));
    let nm = loaded(&env);
    assert_eq!(nm.hotspot().profile, None);
    assert!(nm.hotspot().supported);
    let password = Secret::copy_from("password123");
    let uuid = run(
        &env.event_loop,
        nm.configure_hotspot("MyHotspot", &password),
    )
    .unwrap();
    assert!(!uuid.is_empty());
    let adds = env.fake.calls_of("AddConnection");
    assert_eq!(adds.len(), 1);
    let expected = ConnectionSettings::hotspot("wlan0", "MyHotspot", &password).unwrap();
    assert_eq!(adds[0].args::<SettingsMap>(), expected.map);
    let sent = adds[0].args::<SettingsMap>();
    assert_eq!(sent["connection"]["id"], fake::s("Hotspot"));
    assert_eq!(sent["connection"]["type"], fake::s("802-11-wireless"));
    assert_eq!(sent["connection"]["autoconnect"], fake::v(false));
    assert_eq!(sent["connection"]["interface-name"], fake::s("wlan0"));
    assert_eq!(sent["802-11-wireless"]["ssid"], fake::ay(b"MyHotspot"));
    assert_eq!(sent["802-11-wireless"]["mode"], fake::s("ap"));
    assert_eq!(
        sent["802-11-wireless-security"]["key-mgmt"],
        fake::s("wpa-psk")
    );
    assert_eq!(
        sent["802-11-wireless-security"]["psk"],
        fake::s("password123")
    );
    assert_eq!(sent["ipv4"]["method"], fake::s("shared"));
    // Starting needs a profile; the shell configures one first.
    assert!(matches!(
        run(&env.event_loop, nm.set_hotspot_enabled(true)),
        Err(Error::InvalidArgument(_))
    ));
}

#[test]
fn starts_and_stops_the_hotspot() {
    let Some(env) = setup("nmhot4") else { return };
    let nm = loaded(&env);
    run(&env.event_loop, nm.set_hotspot_enabled(true)).unwrap();
    assert_eq!(
        env.fake.calls_of("ActivateConnection")[0].args::<(
            OwnedObjectPath,
            OwnedObjectPath,
            OwnedObjectPath
        )>(),
        (path(&fake::profile(5)), path(&fake::device(2)), path("/"))
    );
    // Stopping a stopped hotspot is nothing.
    run(&env.event_loop, nm.set_hotspot_enabled(false)).unwrap();
    assert_eq!(env.fake.count("DeactivateConnection"), 0);
    env.fake.add_active(3, 5, 2, Some(2), false);
    run(&env.event_loop, until(|| nm.hotspot().enabled));
    run(&env.event_loop, nm.set_hotspot_enabled(false)).unwrap();
    assert_eq!(
        env.fake.calls_of("DeactivateConnection")[0].args::<OwnedObjectPath>(),
        path(&fake::active(3))
    );
    let (ssid, password) = run(&env.event_loop, nm.hotspot_secrets()).unwrap().unwrap();
    assert_eq!(ssid, "Hotspot_1234");
    assert_eq!(password.expose(), "secretpass");
    assert_eq!(format!("{password:?}"), "Secret(..)");
}

// ---- VPN ----------------------------------------------------------------------

#[test]
fn lists_and_controls_vpn_profiles() {
    let Some(env) = setup("nmvpn") else { return };
    let nm = loaded(&env);
    let profiles = nm.vpn_profiles();
    let names: Vec<&str> = profiles
        .iter()
        .map(|profile| profile.name.as_str())
        .collect();
    assert_eq!(names, ["Work VPN", "wg0"]);
    assert_eq!(
        profiles[0].service_type,
        "org.freedesktop.NetworkManager.openvpn"
    );
    assert_eq!(profiles[0].connection_type, "vpn");
    assert_eq!(profiles[0].timestamp, 1_700_000_100);
    assert_eq!(profiles[1].service_type, "");
    assert!(!profiles[0].is_active() && !profiles[0].is_activating());

    let by_name = |name: &str| {
        nm.vpn_profiles()
            .into_iter()
            .find(|profile| profile.name == name)
            .unwrap()
    };
    env.fake.add_active(4, 4, 1, None, false);
    run(&env.event_loop, until(|| by_name("wg0").is_activating()));
    let wg = &by_name("wg0");
    assert!(!wg.is_active());
    assert_eq!(wg.state, ActiveState::Activating);
    assert_eq!(wg.active_connection, Some(fake::active(4)));

    // A plugin VPN reports its own state.
    env.fake.add_active(5, 3, 2, None, true);
    run(&env.event_loop, until(|| by_name("Work VPN").is_active()));
    assert_eq!(by_name("Work VPN").vpn_state, Some(VpnState::Unknown));
    env.fake
        .set_property(&fake::active(5), fake::VPN, "VpnState", fake::v(5u32));
    run(
        &env.event_loop,
        until(|| by_name("Work VPN").vpn_state == Some(VpnState::Activated)),
    );

    env.fake.remove_active(5);
    run(&env.event_loop, until(|| !by_name("Work VPN").is_active()));
    run(&env.event_loop, nm.connect_vpn(&fake::uuid(3))).unwrap();
    assert_eq!(
        env.fake.calls_of("ActivateConnection")[0].args::<(
            OwnedObjectPath,
            OwnedObjectPath,
            OwnedObjectPath
        )>(),
        (path(&fake::profile(3)), path("/"), path("/"))
    );
    assert!(matches!(
        run(&env.event_loop, nm.connect_vpn(&fake::uuid(1))),
        Err(Error::InvalidArgument(_))
    ));
    assert!(matches!(
        run(&env.event_loop, nm.disconnect_vpn(&fake::uuid(3))),
        Err(Error::NotFound(_))
    ));
    // An activation in progress is cancelled.
    run(&env.event_loop, nm.disconnect_vpn(&fake::uuid(4))).unwrap();
    assert_eq!(
        env.fake.calls_of("DeactivateConnection")[0].args::<OwnedObjectPath>(),
        path(&fake::active(4))
    );
}
