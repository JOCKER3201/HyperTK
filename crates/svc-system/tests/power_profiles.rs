//! HyperTK, no upstream counterpart: `hypertk_svc_system::power_profiles`
//! against fake power-profiles-daemons on a private bus standing in for
//! the system bus.
//!
//! Expected behaviour comes from power-profiles-daemon's documented D-Bus
//! interface (`org.freedesktop.UPower.PowerProfiles` at
//! `/org/freedesktop/UPower/PowerProfiles`, the older
//! `net.hadess.PowerProfiles` at `/net/hadess/PowerProfiles`: properties
//! `ActiveProfile` (rw), `Profiles` (`aa{sv}`), `PerformanceDegraded`,
//! `Actions`; methods `HoldProfile(sss) -> u` and `ReleaseProfile(u)`) and
//! from the contract (`docs/api/hypertk-svc-system.md` sections 4 and 5).

mod power_support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hypertk_core::{EventLoop, sleep};
use hypertk_dbus::Error;
use hypertk_dbus::testing::PrivateBus;
use hypertk_dbus::zvariant::Value;
use hypertk_svc_system::{PowerProfiles, PowerProfilesChange, Profile};
use power_support::{CallLog, record, run, until};

const NEW_NAME: &str = "org.freedesktop.UPower.PowerProfiles";
const NEW_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
const OLD_NAME: &str = "net.hadess.PowerProfiles";
const OLD_PATH: &str = "/net/hadess/PowerProfiles";

/// What one fake daemon holds.
#[derive(Clone)]
struct Daemon {
    active: Arc<Mutex<String>>,
    log: CallLog,
    degraded: Arc<Mutex<String>>,
    cookie: u32,
    /// Whether the `Profiles` entries carry the newer driver keys.
    drivers: bool,
}

impl Daemon {
    fn new(active: &str, cookie: u32, drivers: bool) -> Daemon {
        Daemon {
            active: Arc::new(Mutex::new(active.to_owned())),
            log: CallLog::default(),
            degraded: Arc::new(Mutex::new(String::new())),
            cookie,
            drivers,
        }
    }

    fn profiles(&self) -> Vec<HashMap<String, Value<'static>>> {
        let entry = |profile: &str, driver: &str, extra: &[(&str, &str)]| {
            let mut map: HashMap<String, Value<'static>> = HashMap::new();
            map.insert("Profile".into(), Value::from(profile.to_owned()));
            map.insert("Driver".into(), Value::from(driver.to_owned()));
            for (key, value) in extra {
                map.insert((*key).to_owned(), Value::from((*value).to_owned()));
            }
            map
        };
        if self.drivers {
            vec![
                entry("power-saver", "placeholder", &[]),
                entry(
                    "balanced",
                    "multiple",
                    &[
                        ("PlatformDriver", "platform_profile"),
                        ("CpuDriver", "intel_pstate"),
                    ],
                ),
                entry("performance", "multiple", &[("CpuDriver", "intel_pstate")]),
            ]
        } else {
            vec![
                entry("power-saver", "placeholder", &[]),
                entry("balanced", "platform_profile", &[]),
            ]
        }
    }
}

macro_rules! fake_daemon {
    ($type:ident, $interface:literal) => {
        struct $type(Daemon);

        #[zbus::interface(name = $interface)]
        impl $type {
            #[zbus(property)]
            fn active_profile(&self) -> String {
                self.0.active.lock().unwrap().clone()
            }

            #[zbus(property)]
            fn set_active_profile(&mut self, value: String) {
                self.0.log.push(format!("ActiveProfile={value}"));
                *self.0.active.lock().unwrap() = value;
            }

            #[zbus(property)]
            fn profiles(&self) -> Vec<HashMap<String, Value<'static>>> {
                self.0.profiles()
            }

            #[zbus(property)]
            fn performance_degraded(&self) -> String {
                self.0.degraded.lock().unwrap().clone()
            }

            #[zbus(property)]
            fn actions(&self) -> Vec<String> {
                Vec::new()
            }

            #[zbus(name = "HoldProfile")]
            fn hold_profile(&self, profile: String, reason: String, application_id: String) -> u32 {
                self.0
                    .log
                    .push(format!("HoldProfile({profile},{reason},{application_id})"));
                self.0.cookie
            }

            #[zbus(name = "ReleaseProfile")]
            fn release_profile(&self, cookie: u32) {
                self.0.log.push(format!("ReleaseProfile({cookie})"));
            }
        }
    };
}

fake_daemon!(NewDaemon, "org.freedesktop.UPower.PowerProfiles");
fake_daemon!(OldDaemon, "net.hadess.PowerProfiles");

/// One connection serving both interfaces; the names are requested by the
/// tests.
fn fake(daemon: &PrivateBus, new: &Daemon, old: &Daemon) -> zbus::blocking::Connection {
    zbus::blocking::connection::Builder::address(daemon.address())
        .unwrap()
        .serve_at(NEW_PATH, NewDaemon(new.clone()))
        .unwrap()
        .serve_at(OLD_PATH, OldDaemon(old.clone()))
        .unwrap()
        .build()
        .unwrap()
}

#[test]
fn the_older_name_is_used_until_the_current_one_appears() {
    let Some(daemon) = PrivateBus::start("ppsw") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let new = Daemon::new("performance", 7, true);
    let old = Daemon::new("balanced", 3, false);
    let service = fake(&daemon, &new, &old);
    service.request_name(OLD_NAME).unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let profiles = PowerProfiles::new(&bus).unwrap();
        let (changes, callback) = record::<PowerProfilesChange>();
        let _subscription = profiles.subscribe(callback);
        until(|| profiles.is_available()).await;
        assert_eq!(profiles.bus_name().as_deref(), Some(OLD_NAME));
        assert_eq!(profiles.active(), Some(Profile::Balanced));
        assert_eq!(*changes.borrow(), [PowerProfilesChange::Available(true)]);

        // Without the newer driver keys.
        let list = profiles.profiles();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].profile, Profile::PowerSaver);
        assert_eq!(list[0].driver, "placeholder");
        assert_eq!(list[0].platform_driver, None);
        assert_eq!(list[0].cpu_driver, None);
        assert_eq!(list[1].profile, Profile::Balanced);
        assert_eq!(list[1].driver, "platform_profile");

        // The current name appears: it wins.
        service.request_name(NEW_NAME).unwrap();
        until(|| profiles.bus_name().as_deref() == Some(NEW_NAME)).await;
        assert_eq!(profiles.active(), Some(Profile::Performance));
        assert!(profiles.is_available());
        // With them: `CpuDriver` with and without `PlatformDriver`.
        let list = profiles.profiles();
        assert_eq!(list.len(), 3);
        assert_eq!(list[1].platform_driver.as_deref(), Some("platform_profile"));
        assert_eq!(list[1].cpu_driver.as_deref(), Some("intel_pstate"));
        assert_eq!(list[2].profile, Profile::Performance);
        assert_eq!(list[2].platform_driver, None);
        assert_eq!(list[2].cpu_driver.as_deref(), Some("intel_pstate"));
        assert!(changes.borrow().contains(&PowerProfilesChange::Properties));
        assert!(
            !changes
                .borrow()
                .contains(&PowerProfilesChange::Available(false))
        );

        // The one in use goes away: unavailable, then the other one.
        changes.borrow_mut().clear();
        service.release_name(NEW_NAME).unwrap();
        until(|| profiles.bus_name().as_deref() == Some(OLD_NAME) && profiles.is_available()).await;
        assert_eq!(profiles.active(), Some(Profile::Balanced));
        assert_eq!(
            *changes.borrow(),
            [
                PowerProfilesChange::Available(false),
                PowerProfilesChange::Available(true)
            ]
        );

        // Both gone.
        service.release_name(OLD_NAME).unwrap();
        until(|| !profiles.is_available()).await;
        assert_eq!(profiles.bus_name(), None);
        assert_eq!(profiles.active(), None);
        assert!(profiles.profiles().is_empty());
        let error = profiles.set_active(&Profile::PowerSaver).await.unwrap_err();
        assert!(matches!(error, Error::Gone(_)), "{error:?}");
    });
}

#[test]
fn the_current_name_wins_when_both_are_there_at_the_start() {
    let Some(daemon) = PrivateBus::start("ppboth") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let new = Daemon::new("performance", 7, true);
    let old = Daemon::new("balanced", 3, false);
    let service = fake(&daemon, &new, &old);
    service.request_name(OLD_NAME).unwrap();
    service.request_name(NEW_NAME).unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let profiles = PowerProfiles::new(&bus).unwrap();
        let (changes, callback) = record::<PowerProfilesChange>();
        let _subscription = profiles.subscribe(callback);
        until(|| profiles.is_available()).await;
        assert_eq!(profiles.bus_name().as_deref(), Some(NEW_NAME));
        sleep(Duration::from_millis(100)).await;
        assert_eq!(profiles.bus_name().as_deref(), Some(NEW_NAME));
        assert_eq!(*changes.borrow(), [PowerProfilesChange::Available(true)]);
    });
}

#[test]
fn the_active_profile_is_set_and_followed() {
    let Some(daemon) = PrivateBus::start("ppset") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let new = Daemon::new("balanced", 7, true);
    let old = Daemon::new("balanced", 3, false);
    let service = fake(&daemon, &new, &old);
    service.request_name(NEW_NAME).unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let profiles = PowerProfiles::new(&bus).unwrap();
        until(|| profiles.is_available()).await;
        let (changes, callback) = record::<PowerProfilesChange>();
        let _subscription = profiles.subscribe(callback);
        profiles.set_active(&Profile::PowerSaver).await.unwrap();
        assert!(
            new.log.contains("ActiveProfile=power-saver"),
            "{:?}",
            new.log.all()
        );
        assert!(old.log.all().is_empty());
        until(|| profiles.active() == Some(Profile::PowerSaver)).await;
        assert!(changes.borrow().contains(&PowerProfilesChange::Properties));
        assert_eq!(*new.active.lock().unwrap(), "power-saver");
        // A profile the daemon does not list is passed on as written.
        assert_eq!(Profile::parse("turbo"), Profile::Other("turbo".to_owned()));
        assert_eq!(Profile::Other("turbo".into()).as_str(), "turbo");
        assert_eq!(Profile::parse("performance").as_str(), "performance");

        // PerformanceDegraded follows (not announced: asked after a reload
        // is enough here, so announce it).
        *new.degraded.lock().unwrap() = "high-operating-temperature".into();
        power_support::announce(
            &service,
            NEW_PATH,
            NEW_NAME,
            vec![("PerformanceDegraded", "high-operating-temperature".into())],
        );
        until(|| profiles.performance_degraded() == "high-operating-temperature").await;
    });
}

#[test]
fn a_hold_is_released_when_dropped() {
    let Some(daemon) = PrivateBus::start("pphold") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let new = Daemon::new("balanced", 42, true);
    let old = Daemon::new("balanced", 3, false);
    let service = fake(&daemon, &new, &old);
    service.request_name(NEW_NAME).unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let profiles = PowerProfiles::new(&bus).unwrap();
        until(|| profiles.is_available()).await;
        let hold = profiles
            .hold(&Profile::Performance, "playing", "org.example.App")
            .await
            .unwrap();
        assert_eq!(hold.cookie(), 42);
        assert!(
            new.log
                .contains("HoldProfile(performance,playing,org.example.App)")
        );
        assert_eq!(new.log.count("ReleaseProfile(42)"), 0);
        drop(hold);
        until(|| new.log.contains("ReleaseProfile(42)")).await;
        assert_eq!(new.log.count("ReleaseProfile(42)"), 1);
    });
}

#[test]
fn nothing_is_available_without_a_daemon() {
    let Some(daemon) = PrivateBus::start("ppnone") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let profiles = PowerProfiles::new(&bus).unwrap();
        let (changes, callback) = record::<PowerProfilesChange>();
        let _subscription = profiles.subscribe(callback);
        sleep(Duration::from_millis(150)).await;
        assert!(!profiles.is_available());
        assert_eq!(profiles.bus_name(), None);
        assert_eq!(profiles.performance_degraded(), "");
        assert!(changes.borrow().is_empty());
        assert!(profiles.hold(&Profile::PowerSaver, "r", "a").await.is_err());
    });
}

#[test]
fn a_hold_is_released_only_by_the_daemon_that_gave_it() {
    // A cookie names a hold of one daemon instance; a restarted daemon
    // counts its cookies again, so releasing an old cookie by the
    // well-known name could end another client's hold.
    let Some(daemon) = PrivateBus::start("pprest") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let first = Daemon::new("balanced", 7, true);
    let second = Daemon::new("balanced", 7, true);
    let unused = Daemon::new("balanced", 0, false);
    let first_service = fake(&daemon, &first, &unused);
    first_service.request_name(NEW_NAME).unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let profiles = PowerProfiles::new(&bus).unwrap();
        until(|| profiles.is_available()).await;
        let hold = profiles
            .hold(&Profile::Performance, "playing", "org.example.App")
            .await
            .unwrap();
        // The daemon is replaced by another instance before the hold ends.
        first_service.release_name(NEW_NAME).unwrap();
        let second_service = fake(&daemon, &second, &unused);
        second_service.request_name(NEW_NAME).unwrap();
        until(|| profiles.bus_name().is_some_and(|_| profiles.is_available())).await;
        drop(hold);
        // The release goes to the instance that gave the cookie.
        until(|| first.log.contains("ReleaseProfile(7)")).await;
        sleep(Duration::from_millis(100)).await;
        assert_eq!(
            second.log.count("ReleaseProfile(7)"),
            0,
            "{:?}",
            second.log.all()
        );
        drop(second_service);
    });
}
