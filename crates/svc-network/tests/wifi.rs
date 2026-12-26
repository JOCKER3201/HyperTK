//! HyperTK, no upstream counterpart: the decisions of `hypertk-svc-network`'s
//! Wi-Fi layer (`wifi.rs`) against a fake NetworkManager on a private bus.
//!
//! The rules under test are the ones of `docs/api/hypertk-svc-network.md`
//! section 5 and the module docs of `wifi.rs`: which saved profile
//! `connect_wifi` activates (the latest `connection.timestamp`, ties the first
//! in `Settings.Connections` order), which profiles make a network known
//! (`802-11-wireless`, the same SSID, a mode other than `ap`, no
//! `interface-name` or the device's), which access point is the best one
//! (strongest, then the active one, then `AccessPoints` order) and when a
//! network is `connected` (device `Activated`) or `state_changing` (the
//! device's active connection `Activating` or `Deactivating`, its specific
//! object or, for `/`, its profile's SSID in the network). Device and
//! connection state values come from the installed
//! `org.freedesktop.NetworkManager.Device.xml` and `.Connection.Active.xml`
//! (`NM_DEVICE_STATE_*`, `NM_ACTIVE_CONNECTION_STATE_*`). Every wait is
//! bounded (20 s).

mod support;

use std::collections::BTreeMap;

use hypertk_core::EventLoop;
use hypertk_dbus::testing::PrivateBus;
use hypertk_dbus::zvariant::{OwnedObjectPath, OwnedValue};
use hypertk_dbus::{Bus, Secret};
use hypertk_svc_network::{ActiveState, DeviceState, NetworkManager, WifiNetwork, WifiSecurity};
use support::fake_nm::{self as fake, FakeNm, SettingsMap};
use support::{run, until};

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

fn loaded(env: &Env) -> NetworkManager {
    let nm = NetworkManager::new(&env.system).unwrap();
    run(&env.event_loop, until(|| nm.is_available()));
    nm
}

fn path(text: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(text.to_owned()).unwrap()
}

fn wifi() -> String {
    fake::device(2)
}

/// Adds an access point to the Wi-Fi device (`flags`, `wpa`, `rsn` as the
/// interface description's `NM80211ApFlags` and security flags) and waits
/// until the service has it.
fn add_ap(
    env: &Env,
    nm: &NetworkManager,
    n: u32,
    ssid: &[u8],
    strength: u8,
    (flags, wpa, rsn): (u32, u32, u32),
) {
    env.fake.add_object(
        &fake::ap(n),
        BTreeMap::from([(
            fake::ACCESS_POINT.to_owned(),
            fake::props(vec![
                ("Flags", fake::v(flags)),
                ("WpaFlags", fake::v(wpa)),
                ("RsnFlags", fake::v(rsn)),
                ("Ssid", fake::ay(ssid)),
                ("Strength", fake::v(strength)),
                ("HwAddress", fake::s(&format!("00:11:22:33:55:{n:02x}"))),
            ]),
        )]),
    );
    let mut list = env.fake.path_list(&wifi(), fake::WIRELESS, "AccessPoints");
    list.push(fake::ap(n));
    env.fake
        .set_property(&wifi(), fake::WIRELESS, "AccessPoints", fake::ao(&list));
    run(
        &env.event_loop,
        until(|| nm.access_point(&fake::ap(n)).is_some()),
    );
    run(
        &env.event_loop,
        until(|| {
            nm.access_points(&wifi())
                .iter()
                .any(|ap| ap.path == fake::ap(n))
        }),
    );
}

/// A saved Wi-Fi station profile for `ssid`.
fn wifi_profile(
    n: u32,
    ssid: &[u8],
    mode: Option<&str>,
    interface: Option<&str>,
    timestamp: u64,
) -> SettingsMap {
    let mut connection = vec![
        ("id", fake::s(&format!("profile {n}"))),
        ("uuid", fake::s(&fake::uuid(n))),
        ("type", fake::s("802-11-wireless")),
        ("timestamp", fake::v(timestamp)),
    ];
    if let Some(interface) = interface {
        connection.push(("interface-name", fake::s(interface)));
    }
    let mut wireless = vec![("ssid", fake::ay(ssid))];
    if let Some(mode) = mode {
        wireless.push(("mode", fake::s(mode)));
    }
    fake::settings(vec![
        ("connection", connection),
        ("802-11-wireless", wireless),
        (
            "802-11-wireless-security",
            vec![("key-mgmt", fake::s("wpa-psk"))],
        ),
    ])
}

/// Adds the profile and waits until the service has read its settings.
fn add_profile(env: &Env, nm: &NetworkManager, n: u32, settings: SettingsMap) {
    env.fake.add_profile(n, settings);
    run(
        &env.event_loop,
        until(|| nm.connection(&fake::profile(n)).is_some()),
    );
}

fn network(nm: &NetworkManager, ssid: &[u8]) -> WifiNetwork {
    nm.wifi_networks(&wifi())
        .into_iter()
        .find(|network| network.ssid == ssid)
        .unwrap_or_else(|| panic!("no network {}", String::from_utf8_lossy(ssid)))
}

fn set_device_state(env: &Env, nm: &NetworkManager, state: u32, expected: DeviceState) {
    env.fake
        .set_property(&wifi(), fake::DEVICE, "State", fake::v(state));
    run(
        &env.event_loop,
        until(|| {
            nm.device(&wifi())
                .is_some_and(|device| device.state == expected)
        }),
    );
}

/// Sets a property of an active connection and waits until `ready`.
fn set_active(env: &Env, n: u32, property: &str, value: OwnedValue, ready: impl Fn() -> bool) {
    env.fake
        .set_property(&fake::active(n), fake::ACTIVE, property, value);
    run(&env.event_loop, until(ready));
}

// ---- which profile ----------------------------------------------------------------

#[test]
fn the_latest_timestamp_picks_the_profile_and_a_tie_the_first_in_connections_order() {
    let Some(env) = setup("wfprof") else { return };
    let nm = loaded(&env);
    add_ap(&env, &nm, 10, b"Multi", 50, (1, 0, 0x188));
    // Added in the order 10, 12, 11, 13: the two with the latest timestamp
    // (300) tie, and the one earlier in `Connections` (12) must win over the
    // one with the lower number.
    add_profile(&env, &nm, 10, wifi_profile(10, b"Multi", None, None, 100));
    add_profile(&env, &nm, 12, wifi_profile(12, b"Multi", None, None, 300));
    add_profile(&env, &nm, 11, wifi_profile(11, b"Multi", None, None, 300));
    add_profile(&env, &nm, 13, wifi_profile(13, b"Multi", None, None, 200));

    let multi = network(&nm, b"Multi");
    assert!(multi.known);
    assert_eq!(
        multi.profiles,
        [
            fake::uuid(12),
            fake::uuid(11),
            fake::uuid(13),
            fake::uuid(10)
        ]
    );
    run(&env.event_loop, nm.connect_wifi(&wifi(), b"Multi", None)).unwrap();
    let activations = env.fake.calls_of("ActivateConnection");
    assert_eq!(activations.len(), 1);
    assert_eq!(
        activations[0].args::<(OwnedObjectPath, OwnedObjectPath, OwnedObjectPath)>(),
        (path(&fake::profile(12)), path(&wifi()), path(&fake::ap(10)))
    );

    // The profile with a newer activation moves to the front.
    env.fake.update_profile(
        &fake::profile(10),
        wifi_profile(10, b"Multi", None, None, 900),
    );
    run(
        &env.event_loop,
        until(|| {
            nm.connection(&fake::profile(10))
                .is_some_and(|profile| profile.settings.timestamp() == 900)
        }),
    );
    assert_eq!(network(&nm, b"Multi").profiles[0], fake::uuid(10));
    run(&env.event_loop, nm.connect_wifi(&wifi(), b"Multi", None)).unwrap();
    assert_eq!(
        env.fake.calls_of("ActivateConnection")[1]
            .args::<(OwnedObjectPath, OwnedObjectPath, OwnedObjectPath)>()
            .0,
        path(&fake::profile(10))
    );
}

#[test]
fn a_secret_goes_into_the_profile_that_is_activated() {
    let Some(env) = setup("wfsecret") else { return };
    let nm = loaded(&env);
    add_ap(&env, &nm, 10, b"Multi", 50, (1, 0, 0x188));
    add_profile(&env, &nm, 10, wifi_profile(10, b"Multi", None, None, 100));
    add_profile(&env, &nm, 11, wifi_profile(11, b"Multi", None, None, 200));
    run(
        &env.event_loop,
        nm.connect_wifi(&wifi(), b"Multi", Some(&Secret::copy_from("hunter22!"))),
    )
    .unwrap();
    // The newer profile (11) is updated and activated; the older is left.
    let updates = env.fake.calls_of("Update");
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].path, fake::profile(11));
    assert_eq!(
        env.fake.calls_of("ActivateConnection")[0]
            .args::<(OwnedObjectPath, OwnedObjectPath, OwnedObjectPath)>()
            .0,
        path(&fake::profile(11))
    );
}

#[test]
fn only_station_profiles_for_this_device_make_a_network_known() {
    let Some(env) = setup("wfknown") else { return };
    let nm = loaded(&env);
    add_ap(&env, &nm, 10, b"Excl", 50, (1, 0, 0x188));
    // A hotspot profile of the same SSID.
    add_profile(
        &env,
        &nm,
        20,
        wifi_profile(20, b"Excl", Some("ap"), None, 500),
    );
    // A profile bound to another interface.
    add_profile(
        &env,
        &nm,
        21,
        wifi_profile(21, b"Excl", None, Some("wlan1"), 400),
    );
    // Another connection type that merely carries the same SSID key.
    let mut ethernet = wifi_profile(22, b"Excl", None, None, 300);
    ethernet
        .get_mut("connection")
        .unwrap()
        .insert(String::from("type"), fake::s("802-3-ethernet"));
    add_profile(&env, &nm, 22, ethernet);
    // The same text with a different SSID.
    add_profile(&env, &nm, 23, wifi_profile(23, b"Excl2", None, None, 200));
    let excl = network(&nm, b"Excl");
    assert!(!excl.known);
    assert!(excl.profiles.is_empty());

    // An empty interface-name binds nothing; the device's own name binds it
    // here. The infrastructure mode may be spelled out.
    add_profile(
        &env,
        &nm,
        24,
        wifi_profile(24, b"Excl", Some("infrastructure"), Some("wlan0"), 100),
    );
    add_profile(
        &env,
        &nm,
        25,
        wifi_profile(25, b"Excl", None, Some(""), 150),
    );
    let excl = network(&nm, b"Excl");
    assert!(excl.known);
    assert_eq!(excl.profiles, [fake::uuid(25), fake::uuid(24)]);

    // Forgetting deletes exactly these.
    run(&env.event_loop, nm.forget_wifi(&wifi(), b"Excl")).unwrap();
    let deleted: Vec<String> = env
        .fake
        .calls_of("Delete")
        .into_iter()
        .map(|call| call.path)
        .collect();
    assert_eq!(deleted, [fake::profile(25), fake::profile(24)]);
}

// ---- which access point -----------------------------------------------------------

#[test]
fn the_best_access_point_is_the_strongest_then_the_active_one_then_the_first() {
    let Some(env) = setup("wfbest") else { return };
    let nm = loaded(&env);
    // Three equally strong access points and a weaker one.
    for (n, strength) in [(30, 60), (31, 60), (32, 60), (33, 50)] {
        add_ap(&env, &nm, n, b"Tie", strength, (1, 0, 0x188));
    }
    let tie = network(&nm, b"Tie");
    assert_eq!(
        tie.access_points,
        [fake::ap(30), fake::ap(31), fake::ap(32), fake::ap(33)]
    );
    assert!((tie.strength - 0.6).abs() < 1e-9);

    // The active access point wins the tie, not a weaker one.
    for (active, expected) in [
        (32, [fake::ap(32), fake::ap(30), fake::ap(31), fake::ap(33)]),
        (33, [fake::ap(30), fake::ap(31), fake::ap(32), fake::ap(33)]),
    ] {
        env.fake.set_property(
            &wifi(),
            fake::WIRELESS,
            "ActiveAccessPoint",
            fake::op(&fake::ap(active)),
        );
        run(
            &env.event_loop,
            until(|| {
                nm.device(&wifi())
                    .and_then(|device| device.wifi)
                    .and_then(|details| details.active_access_point)
                    == Some(fake::ap(active))
            }),
        );
        assert_eq!(network(&nm, b"Tie").access_points, expected);
    }

    // The strongest wins whatever the order, and gives the security. A
    // secured network without a secret is still added, with the best access
    // point as the specific object.
    add_ap(&env, &nm, 34, b"Tie2", 40, (0, 0, 0));
    add_ap(&env, &nm, 35, b"Tie2", 70, (1, 0, 0x188));
    add_ap(&env, &nm, 36, b"Tie2", 70, (0, 0, 0));
    let tie2 = network(&nm, b"Tie2");
    assert_eq!(
        tie2.access_points,
        [fake::ap(35), fake::ap(36), fake::ap(34)]
    );
    assert_eq!(tie2.security, WifiSecurity::Wpa2Psk);
    assert!((tie2.strength - 0.7).abs() < 1e-9);
    run(&env.event_loop, nm.connect_wifi(&wifi(), b"Tie2", None)).unwrap();
    let added = env.fake.calls_of("AddAndActivateConnection");
    assert_eq!(added.len(), 1);
    let (_, device, specific) = added[0].args::<(SettingsMap, OwnedObjectPath, OwnedObjectPath)>();
    assert_eq!(device, path(&wifi()));
    assert_eq!(specific, path(&fake::ap(35)));
}

// ---- connected and state_changing ---------------------------------------------------

#[test]
fn a_network_is_connected_only_while_the_device_is_activated() {
    let Some(env) = setup("wfconn") else { return };
    let nm = loaded(&env);
    assert!(network(&nm, b"Home").connected);
    assert_eq!(nm.connected_wifi_network(&wifi()).unwrap().name, "Home");
    // IP configuration under way: the access point is still the active
    // one, but the device is not connected yet.
    set_device_state(&env, &nm, 70, DeviceState::IpConfig);
    assert!(!network(&nm, b"Home").connected);
    assert!(nm.connected_wifi_network(&wifi()).is_none());
    set_device_state(&env, &nm, 100, DeviceState::Activated);
    assert!(network(&nm, b"Home").connected);
    // Another network is never connected.
    assert!(!network(&nm, "Café ☕".as_bytes()).connected);
}

#[test]
fn state_changing_follows_the_specific_object_or_the_profiles_ssid() {
    let Some(env) = setup("wfchg") else { return };
    let nm = loaded(&env);
    let home = || network(&nm, b"Home").state_changing;
    let old = || network(&nm, b"Old").state_changing;
    // Activated: nothing changes.
    assert!(!home());

    // Deactivating, with the access point as the specific object.
    set_active(&env, 1, "State", fake::v(3u32), || {
        nm.active_connection(&fake::active(1))
            .is_some_and(|active| active.state == ActiveState::Deactivating)
    });
    assert!(home());
    assert!(!old());

    // Activating with `/` as the specific object: the profile's SSID
    // (Home) decides.
    set_active(&env, 1, "SpecificObject", fake::op("/"), || {
        nm.active_connection(&fake::active(1))
            .is_some_and(|active| active.specific_object.is_none())
    });
    assert!(home());
    assert!(!old());
    set_active(&env, 1, "State", fake::v(1u32), || {
        nm.active_connection(&fake::active(1))
            .is_some_and(|active| active.state == ActiveState::Activating)
    });
    assert!(home());
    assert!(!old());

    // Activated and deactivated connections change nothing, even with `/`.
    for (value, state) in [
        (2u32, ActiveState::Activated),
        (4, ActiveState::Deactivated),
    ] {
        set_active(&env, 1, "State", fake::v(value), || {
            nm.active_connection(&fake::active(1))
                .is_some_and(|active| active.state == state)
        });
        assert!(!home());
    }

    // Another network's profile activating on `/`: that network changes.
    add_ap(&env, &nm, 10, b"Excl", 50, (1, 0, 0x188));
    add_profile(&env, &nm, 20, wifi_profile(20, b"Excl", None, None, 10));
    env.fake.add_active(10, 20, 1, Some(2), false);
    run(
        &env.event_loop,
        until(|| nm.active_connection(&fake::active(10)).is_some()),
    );
    env.fake.set_property(
        &wifi(),
        fake::DEVICE,
        "ActiveConnection",
        fake::op(&fake::active(10)),
    );
    run(
        &env.event_loop,
        until(|| {
            nm.device(&wifi())
                .is_some_and(|device| device.active_connection == Some(fake::active(10)))
        }),
    );
    assert!(network(&nm, b"Excl").state_changing);
    assert!(!home());
    assert!(!old());
}
