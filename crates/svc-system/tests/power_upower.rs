//! HyperTK, no upstream counterpart: `hypertk_svc_system::upower` against a
//! fake UPower on a private bus standing in for the system bus.
//!
//! Expected behaviour comes from UPower's interface documentation
//! (`org.freedesktop.UPower.xml`: `EnumerateDevices`, `GetDisplayDevice`,
//! `DeviceAdded`, `DeviceRemoved`, `OnBattery`; `org.freedesktop.UPower.
//! Device.xml`: the property names and types, `Type` 2 = Battery, 5 =
//! Mouse; `State` 1 = Charging, 2 = Discharging, 4 = Fully charged;
//! `WarningLevel`) and from Quickshell's documented `UPowerDevice` (the
//! percentage as a fraction, `isLaptopBattery`).

mod power_support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use hypertk_core::{EventLoop, sleep};
use hypertk_dbus::testing::PrivateBus;
use hypertk_dbus::zvariant::OwnedObjectPath;
use hypertk_svc_system::upower::{UPOWER_NAME, UPOWER_PATH};
use hypertk_svc_system::{DeviceKind, DeviceState, UPower, UPowerChange, WarningLevel};
use power_support::{announce, record, run, until};

const DEVICE: &str = "org.freedesktop.UPower.Device";
const BATTERY: &str = "/org/freedesktop/UPower/devices/battery_BAT0";
const MOUSE: &str = "/org/freedesktop/UPower/devices/mouse_hidpp_battery_0";
const DISPLAY: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const KEYBOARD: &str = "/org/freedesktop/UPower/devices/keyboard_hid_1";

#[derive(Clone)]
struct Data {
    native_path: String,
    kind: u32,
    state: u32,
    percentage: f64,
    time_to_empty: i64,
    time_to_full: i64,
    icon: String,
    present: bool,
    rechargeable: bool,
    power_supply: bool,
    energy: (f64, f64, f64),
    warning: u32,
    vendor: String,
    model: String,
}

impl Data {
    fn battery() -> Data {
        Data {
            native_path: "BAT0".into(),
            kind: 2,
            state: 1,
            percentage: 57.0,
            time_to_empty: 0,
            time_to_full: 5400,
            icon: "battery-good-charging-symbolic".into(),
            present: true,
            rechargeable: true,
            power_supply: true,
            energy: (28.5, 50.0, 12.25),
            warning: 1,
            vendor: "ACME".into(),
            model: "B-1".into(),
        }
    }

    fn mouse() -> Data {
        Data {
            native_path: "hidpp_battery_0".into(),
            kind: 5,
            state: 4,
            percentage: 100.0,
            time_to_empty: 0,
            time_to_full: 0,
            icon: "battery-full-charged-symbolic".into(),
            present: true,
            rechargeable: true,
            power_supply: false,
            energy: (0.0, 0.0, 0.0),
            warning: 1,
            vendor: "Maus".into(),
            model: "M-5".into(),
        }
    }
}

struct Device(Arc<Mutex<Data>>);

impl Device {
    fn get<T>(&self, read: impl FnOnce(&Data) -> T) -> T {
        read(&self.0.lock().unwrap())
    }
}

#[zbus::interface(name = "org.freedesktop.UPower.Device")]
impl Device {
    #[zbus(property)]
    fn native_path(&self) -> String {
        self.get(|d| d.native_path.clone())
    }
    #[zbus(property, name = "Type")]
    fn kind(&self) -> u32 {
        self.get(|d| d.kind)
    }
    #[zbus(property)]
    fn state(&self) -> u32 {
        self.get(|d| d.state)
    }
    #[zbus(property)]
    fn percentage(&self) -> f64 {
        self.get(|d| d.percentage)
    }
    #[zbus(property)]
    fn time_to_empty(&self) -> i64 {
        self.get(|d| d.time_to_empty)
    }
    #[zbus(property)]
    fn time_to_full(&self) -> i64 {
        self.get(|d| d.time_to_full)
    }
    #[zbus(property)]
    fn icon_name(&self) -> String {
        self.get(|d| d.icon.clone())
    }
    #[zbus(property)]
    fn is_present(&self) -> bool {
        self.get(|d| d.present)
    }
    #[zbus(property)]
    fn is_rechargeable(&self) -> bool {
        self.get(|d| d.rechargeable)
    }
    #[zbus(property)]
    fn power_supply(&self) -> bool {
        self.get(|d| d.power_supply)
    }
    #[zbus(property)]
    fn energy(&self) -> f64 {
        self.get(|d| d.energy.0)
    }
    #[zbus(property)]
    fn energy_full(&self) -> f64 {
        self.get(|d| d.energy.1)
    }
    #[zbus(property)]
    fn energy_rate(&self) -> f64 {
        self.get(|d| d.energy.2)
    }
    #[zbus(property)]
    fn warning_level(&self) -> u32 {
        self.get(|d| d.warning)
    }
    #[zbus(property)]
    fn vendor(&self) -> String {
        self.get(|d| d.vendor.clone())
    }
    #[zbus(property)]
    fn model(&self) -> String {
        self.get(|d| d.model.clone())
    }
}

struct Daemon {
    on_battery: Arc<Mutex<bool>>,
    /// The paths `EnumerateDevices` answers.
    devices: Arc<Mutex<Vec<String>>>,
}

#[zbus::interface(name = "org.freedesktop.UPower")]
impl Daemon {
    #[zbus(name = "EnumerateDevices")]
    fn enumerate_devices(&self) -> Vec<OwnedObjectPath> {
        self.devices
            .lock()
            .unwrap()
            .iter()
            .map(|path| OwnedObjectPath::try_from(path.as_str()).unwrap())
            .collect()
    }

    #[zbus(name = "GetDisplayDevice")]
    fn get_display_device(&self) -> OwnedObjectPath {
        OwnedObjectPath::try_from(DISPLAY).unwrap()
    }

    #[zbus(property)]
    fn on_battery(&self) -> bool {
        *self.on_battery.lock().unwrap()
    }

    #[zbus(property)]
    fn daemon_version(&self) -> String {
        "1.90.0".to_owned()
    }
}

struct Fake {
    connection: zbus::blocking::Connection,
    battery: Arc<Mutex<Data>>,
    display: Arc<Mutex<Data>>,
    on_battery: Arc<Mutex<bool>>,
    devices: Arc<Mutex<Vec<String>>>,
}

/// A fake UPower with a battery, a mouse and the display device; `named`:
/// whether it owns the bus name right away.
fn fake_upower(daemon: &PrivateBus, named: bool) -> Fake {
    let battery = Arc::new(Mutex::new(Data::battery()));
    let display = Arc::new(Mutex::new(Data::battery()));
    let on_battery = Arc::new(Mutex::new(false));
    let devices = Arc::new(Mutex::new(vec![BATTERY.to_owned(), MOUSE.to_owned()]));
    let mut builder = zbus::blocking::connection::Builder::address(daemon.address())
        .unwrap()
        .serve_at(
            UPOWER_PATH,
            Daemon {
                on_battery: on_battery.clone(),
                devices: devices.clone(),
            },
        )
        .unwrap()
        .serve_at(BATTERY, Device(battery.clone()))
        .unwrap()
        .serve_at(MOUSE, Device(Arc::new(Mutex::new(Data::mouse()))))
        .unwrap()
        .serve_at(DISPLAY, Device(display.clone()))
        .unwrap();
    if named {
        builder = builder.name(UPOWER_NAME).unwrap();
    }
    Fake {
        connection: builder.build().unwrap(),
        battery,
        display,
        on_battery,
        devices,
    }
}

#[test]
fn devices_load_with_their_properties() {
    let Some(daemon) = PrivateBus::start("upload") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let _fake = fake_upower(&daemon, true);
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let upower = UPower::new(&bus).unwrap();
        let (changes, callback) = record::<UPowerChange>();
        let _subscription = upower.subscribe(callback);
        until(|| upower.is_available()).await;
        assert_eq!(*changes.borrow(), [UPowerChange::Available(true)]);
        assert!(!upower.on_battery());

        let devices = upower.devices();
        assert_eq!(devices.len(), 2);
        let (battery, mouse) = (&devices[0], &devices[1]);
        assert_eq!(battery.path(), BATTERY);
        assert_eq!(mouse.path(), MOUSE);
        assert!(battery.is_loaded() && mouse.is_loaded());
        assert_eq!(battery.kind(), DeviceKind::Battery);
        assert_eq!(battery.state(), DeviceState::Charging);
        assert_eq!(battery.percentage(), 57.0);
        assert!((battery.fraction() - 0.57).abs() < 1e-9);
        assert_eq!(battery.native_path(), "BAT0");
        assert_eq!(battery.time_to_full(), Duration::from_secs(5400));
        assert_eq!(battery.time_to_empty(), Duration::ZERO);
        assert_eq!(battery.icon_name(), "battery-good-charging-symbolic");
        assert!(battery.is_present() && battery.is_rechargeable() && battery.power_supply());
        assert_eq!(battery.energy(), (28.5, 50.0, 12.25));
        assert_eq!(battery.warning_level(), WarningLevel::None);
        assert_eq!(
            battery.vendor_model(),
            ("ACME".to_owned(), "B-1".to_owned())
        );
        assert!(battery.is_laptop_battery());

        assert_eq!(mouse.kind(), DeviceKind::Mouse);
        assert_eq!(mouse.state(), DeviceState::FullyCharged);
        assert!(!mouse.is_laptop_battery());
        assert!(!mouse.power_supply());

        let display = upower.display_device().expect("a display device");
        assert_eq!(display.path(), DISPLAY);
        assert!(display.is_loaded());
        assert!(display.is_laptop_battery());
        assert!((display.fraction() - 0.57).abs() < 1e-9);
        // Handles of the same device are equal; different devices are not.
        assert_eq!(upower.devices()[0], *battery);
        assert_ne!(*battery, *mouse);
        assert_ne!(display, *battery);
    });
}

#[test]
fn property_changes_reach_devices_and_the_service() {
    let Some(daemon) = PrivateBus::start("upchg") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let fake = fake_upower(&daemon, true);
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let upower = UPower::new(&bus).unwrap();
        until(|| upower.is_available()).await;
        let battery = upower.devices()[0].clone();
        let display = upower.display_device().unwrap();
        let (changes, callback) = record::<UPowerChange>();
        let _subscription = upower.subscribe(callback);
        let (names, callback) = record::<Vec<String>>();
        let _device_subscription = battery.subscribe({
            let mut callback = callback;
            move |names: &[String]| callback(&names.to_vec())
        });

        {
            let mut data = fake.battery.lock().unwrap();
            data.state = 2;
            data.percentage = 41.5;
        }
        announce(
            &fake.connection,
            BATTERY,
            DEVICE,
            vec![("State", 2u32.into()), ("Percentage", 41.5f64.into())],
        );
        until(|| battery.state() == DeviceState::Discharging).await;
        assert_eq!(battery.percentage(), 41.5);
        assert_eq!(
            *names.borrow(),
            [vec!["Percentage".to_owned(), "State".to_owned()]]
        );
        assert!(changes.borrow().iter().any(
            |change| matches!(change, UPowerChange::DeviceChanged(device) if *device == battery)
        ));

        // The display device's changes arrive too.
        fake.display.lock().unwrap().percentage = 10.0;
        announce(
            &fake.connection,
            DISPLAY,
            DEVICE,
            vec![("Percentage", 10.0f64.into())],
        );
        until(|| display.percentage() == 10.0).await;
        assert!(changes.borrow().iter().any(
            |change| matches!(change, UPowerChange::DeviceChanged(device) if *device == display)
        ));

        // OnBattery.
        *fake.on_battery.lock().unwrap() = true;
        announce(
            &fake.connection,
            UPOWER_PATH,
            "org.freedesktop.UPower",
            vec![("OnBattery", true.into())],
        );
        until(|| upower.on_battery()).await;
        assert!(changes.borrow().contains(&UPowerChange::OnBattery(true)));
    });
}

#[test]
fn devices_come_and_go() {
    let Some(daemon) = PrivateBus::start("upadd") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let fake = fake_upower(&daemon, true);
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let upower = UPower::new(&bus).unwrap();
        until(|| upower.is_available()).await;
        let (changes, callback) = record::<UPowerChange>();
        let _subscription = upower.subscribe(callback);

        let keyboard = Data {
            kind: 6,
            power_supply: false,
            native_path: "hid_1".into(),
            percentage: 80.0,
            ..Data::mouse()
        };
        fake.connection
            .object_server()
            .at(KEYBOARD, Device(Arc::new(Mutex::new(keyboard))))
            .unwrap();
        fake.devices.lock().unwrap().push(KEYBOARD.to_owned());
        fake.connection
            .emit_signal(
                None::<&str>,
                UPOWER_PATH,
                "org.freedesktop.UPower",
                "DeviceAdded",
                &(OwnedObjectPath::try_from(KEYBOARD).unwrap(),),
            )
            .unwrap();
        until(|| upower.devices().len() == 3).await;
        let added = upower.devices()[2].clone();
        assert_eq!(added.path(), KEYBOARD);
        // Loaded before it is announced; the last one in the list.
        assert!(added.is_loaded());
        assert_eq!(added.kind(), DeviceKind::Keyboard);
        assert!(
            changes
                .borrow()
                .contains(&UPowerChange::DeviceAdded(added.clone()))
        );

        fake.devices.lock().unwrap().retain(|path| path != MOUSE);
        fake.connection
            .emit_signal(
                None::<&str>,
                UPOWER_PATH,
                "org.freedesktop.UPower",
                "DeviceRemoved",
                &(OwnedObjectPath::try_from(MOUSE).unwrap(),),
            )
            .unwrap();
        until(|| upower.devices().len() == 2).await;
        let paths: Vec<String> = upower
            .devices()
            .iter()
            .map(|device| device.path())
            .collect();
        assert_eq!(paths, [BATTERY, KEYBOARD]);
        let removed = changes
            .borrow()
            .iter()
            .any(|change| matches!(change, UPowerChange::DeviceRemoved(device) if device.path() == MOUSE));
        assert!(removed, "{:?}", changes.borrow());
    });
}

#[test]
fn the_daemon_may_be_absent_and_come_back() {
    let Some(daemon) = PrivateBus::start("upgone") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let fake = fake_upower(&daemon, false);
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let upower = UPower::new(&bus).unwrap();
        let (changes, callback) = record::<UPowerChange>();
        let _subscription = upower.subscribe(callback);
        // Nobody owns the name yet.
        sleep(Duration::from_millis(150)).await;
        assert!(!upower.is_available());
        assert!(upower.devices().is_empty());
        assert!(upower.display_device().is_none());
        assert!(changes.borrow().is_empty());

        fake.connection.request_name(UPOWER_NAME).unwrap();
        until(|| upower.is_available()).await;
        assert_eq!(upower.devices().len(), 2);
        assert!(upower.display_device().is_some());
        assert_eq!(*changes.borrow(), [UPowerChange::Available(true)]);

        // It goes away: no devices, not available.
        fake.connection.release_name(UPOWER_NAME).unwrap();
        until(|| !upower.is_available()).await;
        assert!(upower.devices().is_empty());
        assert!(changes.borrow().contains(&UPowerChange::Available(false)));
        let removed = changes
            .borrow()
            .iter()
            .filter(|change| matches!(change, UPowerChange::DeviceRemoved(_)))
            .count();
        assert_eq!(removed, 2);

        // And back, with a changed state.
        fake.battery.lock().unwrap().percentage = 12.0;
        changes.borrow_mut().clear();
        fake.connection.request_name(UPOWER_NAME).unwrap();
        until(|| upower.is_available()).await;
        assert_eq!(upower.devices().len(), 2);
        assert_eq!(upower.devices()[0].percentage(), 12.0);
        assert!(changes.borrow().contains(&UPowerChange::Available(true)));
    });
}
