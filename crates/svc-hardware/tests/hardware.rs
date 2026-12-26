//! HyperTK, no upstream counterpart: hypertk-svc-hardware on fixture trees.
//!
//! Sysfs and device trees are built under `CARGO_TARGET_TMPDIR`; the
//! kernel's sockets are stood in for by `socketpair`s (uevent datagrams,
//! `/dev/rfkill` records as `SOCK_SEQPACKET` packets, `struct input_event`s
//! as the kernel writes them); logind is a fake service on a private bus.
//! Expected values come from the kernel's documented formats (`rfkill.h`,
//! `input.h`, the sysfs ABI documents), Android's `OrientationEventListener`
//! and the QML shell's `torch.js` and `rfkillOutput.js`, worked out by hand
//! in the comments. Every wait is bounded.

use std::cell::RefCell;
use std::fs;
use std::future::Future;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hypertk_core::{EventLoop, sleep};
use hypertk_dbus::testing::PrivateBus;
use hypertk_svc_hardware::{
    Accelerometer, Backlight, BacklightKind, BrightnessWriter, Error, Gamepads, GamepadsChange,
    LightSensor, Orientation, Rfkill, RfkillChange, RfkillEvent, RfkillOp, RfkillType, Roots,
    SessionBrightness, Switch, SwitchKind, Uevent, Uevents, list_backlights, list_iio_devices,
    list_leds,
};
use rustix::net::{AddressFamily, SocketFlags, SocketType};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// A fresh, empty directory for one test.
fn fixture(tag: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("svc-hardware-{tag}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

fn is_root() -> bool {
    rustix::process::geteuid().is_root()
}

fn pair(kind: SocketType) -> (OwnedFd, OwnedFd) {
    rustix::net::socketpair(AddressFamily::UNIX, kind, SocketFlags::CLOEXEC, None).unwrap()
}

fn send(fd: &OwnedFd, bytes: &[u8]) {
    assert_eq!(rustix::io::write(fd, bytes).unwrap(), bytes.len());
}

/// Dispatches the loop until `done` or `timeout`; returns `done()`.
fn run_until(event_loop: &EventLoop, timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while !done() {
        if Instant::now() >= deadline {
            return false;
        }
        event_loop.dispatch(Some(Duration::from_millis(5))).unwrap();
    }
    true
}

/// Dispatches the loop for `duration` (to show that nothing happens).
fn run_for(event_loop: &EventLoop, duration: Duration) {
    run_until(event_loop, duration, || false);
}

const WAIT: Duration = Duration::from_secs(10);

/// Runs `future` on the loop, failing after 20 s.
fn block_on<F: Future>(event_loop: &EventLoop, future: F) -> F::Output {
    let bounded = futures_lite::future::or(async { Some(future.await) }, async {
        sleep(Duration::from_secs(20)).await;
        None
    });
    event_loop
        .block_on(bounded)
        .unwrap()
        .expect("the test timed out")
}

fn record<T: Clone + 'static>() -> (Rc<RefCell<Vec<T>>>, impl FnMut(&T) + 'static) {
    let list = Rc::new(RefCell::new(Vec::new()));
    let sink = list.clone();
    (list, move |value: &T| sink.borrow_mut().push(value.clone()))
}

/// A uevent socket pair: the `Uevents` and the kernel's end.
fn uevent_pair() -> (Uevents, OwnedFd) {
    let (ours, kernel) = pair(SocketType::DGRAM);
    (Uevents::from_fd(ours).unwrap(), kernel)
}

fn event(action: &str, devpath: &str, subsystem: &str) -> Uevent {
    Uevent {
        action: action.to_owned(),
        devpath: devpath.to_owned(),
        subsystem: subsystem.to_owned(),
        ..Uevent::default()
    }
}

fn assert_close(got: f64, want: f64) {
    assert!((got - want).abs() < 1e-9, "{got} is not {want}");
}

// ---------------------------------------------------------------------------
// Uevents
// ---------------------------------------------------------------------------

#[test]
fn uevents_reach_the_subscribers_of_their_subsystem() {
    let event_loop = EventLoop::new().unwrap();
    let (uevents, kernel) = uevent_pair();
    let (all, all_callback) = record::<Uevent>();
    let (backlights, backlight_callback) = record::<Uevent>();
    let (leds, led_callback) = record::<Uevent>();
    let _all = uevents.subscribe(None, all_callback);
    let _backlights = uevents.subscribe(Some("backlight"), backlight_callback);
    let led_subscription = uevents.subscribe(Some("leds"), led_callback);

    // A datagram written by hand in the kernel's format.
    send(
        &kernel,
        b"change@/devices/pci0000:00/0000:00:02.0/backlight/acpi_video0\0ACTION=change\0DEVPATH=/devices/pci0000:00/0000:00:02.0/backlight/acpi_video0\0SUBSYSTEM=backlight\0SEQNUM=4711\0",
    );
    // udev's own message is skipped.
    send(&kernel, b"libudev\0\xfe\xed\xca\xfe\x28\0\0\0\0\0\0\0");
    // So is a datagram that does not parse.
    send(&kernel, b"not a uevent");
    send(
        &kernel,
        &event("add", "/devices/virtual/leds/white:torch", "leds").encode(),
    );
    assert!(run_until(&event_loop, WAIT, || all.borrow().len() == 2));
    run_for(&event_loop, Duration::from_millis(30));

    assert_eq!(all.borrow().len(), 2);
    let backlights = backlights.borrow();
    assert_eq!(backlights.len(), 1);
    assert_eq!(backlights[0].action, "change");
    assert_eq!(
        backlights[0].devpath,
        "/devices/pci0000:00/0000:00:02.0/backlight/acpi_video0"
    );
    assert_eq!(
        backlights[0].vars.get("SEQNUM").map(String::as_str),
        Some("4711")
    );
    assert_eq!(leds.borrow().len(), 1);
    assert_eq!(leds.borrow()[0].action, "add");

    // A dropped subscription hears nothing more.
    drop(led_subscription);
    send(
        &kernel,
        &event("remove", "/devices/virtual/leds/white:torch", "leds").encode(),
    );
    assert!(run_until(&event_loop, WAIT, || all.borrow().len() == 3));
    assert_eq!(leds.borrow().len(), 1);
}

#[test]
fn a_callback_may_unsubscribe_itself_and_others() {
    let event_loop = EventLoop::new().unwrap();
    let (uevents, kernel) = uevent_pair();
    let first = Rc::new(RefCell::new(None));
    let calls = Rc::new(RefCell::new(0));
    let slot = first.clone();
    let counted = calls.clone();
    *first.borrow_mut() = Some(uevents.subscribe(None, move |_| {
        *counted.borrow_mut() += 1;
        slot.borrow_mut().take();
    }));
    send(&kernel, &event("add", "/a", "x").encode());
    send(&kernel, &event("add", "/b", "x").encode());
    run_for(&event_loop, Duration::from_millis(60));
    assert_eq!(*calls.borrow(), 1, "unsubscribed from inside its own call");
}

// ---------------------------------------------------------------------------
// Backlights
// ---------------------------------------------------------------------------

/// `intel_backlight` (raw), `acpi_video0` (firmware), `nvidia_0` (platform)
/// as links into a device tree, as sysfs has them.
fn backlight_tree(tag: &str) -> Roots {
    let root = fixture(tag);
    let devices = root.join("sys/devices/pci0000:00/0000:00:02.0/backlight");
    let class = root.join("sys/class/backlight");
    fs::create_dir_all(&class).unwrap();
    for (name, kind, max, brightness, actual) in [
        ("intel_backlight", "raw", 7500, 3000, 3000),
        ("acpi_video0", "firmware", 100, 50, 48),
        ("nvidia_0", "platform", 255, 255, 255),
    ] {
        let dir = devices.join(name);
        write(&dir.join("type"), &format!("{kind}\n"));
        write(&dir.join("max_brightness"), &format!("{max}\n"));
        write(&dir.join("brightness"), &format!("{brightness}\n"));
        write(&dir.join("actual_brightness"), &format!("{actual}\n"));
        symlink(&dir, class.join(name)).unwrap();
    }
    Roots::new(root.join("sys"), root.join("dev"))
}

#[test]
fn backlights_are_listed_firmware_first() {
    let roots = backlight_tree("bl-list");
    let list = list_backlights(&roots).unwrap();
    let names: Vec<&str> = list.iter().map(|info| info.name.as_str()).collect();
    // The ABI document's order of trust: firmware, platform, raw.
    assert_eq!(names, ["acpi_video0", "nvidia_0", "intel_backlight"]);
    assert_eq!(list[0].kind, BacklightKind::Firmware);
    assert_eq!(list[0].max_brightness, 100);
    assert_eq!(list[1].kind, BacklightKind::Platform);
    assert_eq!(list[2].kind, BacklightKind::Raw);
    assert_eq!(list[2].max_brightness, 7500);

    // Without the class directory there is nothing, not an error.
    let none = Roots::new(fixture("bl-none").join("sys"), "/nonexistent");
    assert_eq!(list_backlights(&none).unwrap(), []);
}

#[test]
fn a_backlight_follows_its_change_uevents() {
    let roots = backlight_tree("bl-follow");
    let event_loop = EventLoop::new().unwrap();
    let (uevents, kernel) = uevent_pair();
    let backlight = Backlight::open_preferred(&roots, &uevents)
        .unwrap()
        .unwrap();
    assert_eq!(backlight.name(), "acpi_video0");
    assert_eq!(backlight.kind(), BacklightKind::Firmware);
    assert_eq!(backlight.max_brightness(), 100);
    assert_eq!(backlight.brightness(), 50);
    assert_eq!(backlight.actual_brightness(), 48);
    assert_close(backlight.fraction(), 0.5);
    let (values, callback) = record::<u32>();
    let _subscription = backlight.subscribe(callback);

    let class = roots.class("backlight");
    // The hotkey changes the file, the kernel announces it.
    write(&class.join("acpi_video0/brightness"), "70\n");
    write(&class.join("acpi_video0/actual_brightness"), "70\n");
    send(
        &kernel,
        b"change@/devices/pci0000:00/0000:00:02.0/backlight/acpi_video0\0ACTION=change\0DEVPATH=/devices/pci0000:00/0000:00:02.0/backlight/acpi_video0\0SUBSYSTEM=backlight\0SEQNUM=4711\0",
    );
    assert!(run_until(&event_loop, WAIT, || !values.borrow().is_empty()));
    assert_eq!(*values.borrow(), [70]);
    assert_eq!(backlight.brightness(), 70);
    assert_eq!(backlight.actual_brightness(), 70);
    assert_close(backlight.fraction(), 0.7);

    // Another backlight's event, and an `add`, change nothing.
    write(&class.join("acpi_video0/brightness"), "80\n");
    send(
        &kernel,
        &event(
            "change",
            "/devices/pci0000:00/0000:00:02.0/backlight/intel_backlight",
            "backlight",
        )
        .encode(),
    );
    send(
        &kernel,
        &event(
            "add",
            "/devices/pci0000:00/0000:00:02.0/backlight/acpi_video0",
            "backlight",
        )
        .encode(),
    );
    run_for(&event_loop, Duration::from_millis(60));
    assert_eq!(backlight.brightness(), 70);
    assert_eq!(*values.borrow(), [70]);

    // An explicit refresh reads it (and says so).
    backlight.refresh().unwrap();
    assert_eq!(*values.borrow(), [70, 80]);
    backlight.refresh().unwrap();
    assert_eq!(*values.borrow(), [70, 80], "unchanged: no callback");

    // A missing backlight is an error, a missing class no backlight.
    assert!(Backlight::open(&roots, "nope", &uevents).is_err());
    assert!(Backlight::open(&roots, "../backlight", &uevents).is_err());
    let none = Roots::new(fixture("bl-follow-none").join("sys"), "/nonexistent");
    assert!(
        Backlight::open_preferred(&none, &uevents)
            .unwrap()
            .is_none()
    );
}

#[test]
fn setting_the_brightness_through_sysfs_clamps_and_rereads() {
    let roots = backlight_tree("bl-sysfs");
    let event_loop = EventLoop::new().unwrap();
    let (uevents, _kernel) = uevent_pair();
    let backlight = Backlight::open_preferred(&roots, &uevents)
        .unwrap()
        .unwrap();
    let (values, callback) = record::<u32>();
    let _subscription = backlight.subscribe(callback);
    let writer = BrightnessWriter::Sysfs(roots.clone());
    let file = roots.class("backlight").join("acpi_video0/brightness");

    block_on(&event_loop, backlight.set(40, &writer)).unwrap();
    assert_eq!(read(&file).trim(), "40");
    assert_eq!(backlight.brightness(), 40);
    // Above the maximum (100): clamped.
    block_on(&event_loop, backlight.set(150, &writer)).unwrap();
    assert_eq!(read(&file).trim(), "100");
    assert_eq!(backlight.brightness(), 100);
    assert_eq!(*values.borrow(), [40, 100]);

    // The writer refuses what is not a brightness file of the two classes.
    for (subsystem, name) in [
        ("input", "event0"),
        ("backlight", "../leds"),
        ("backlight", ""),
    ] {
        let error = block_on(&event_loop, writer.write(subsystem, name, 1)).unwrap_err();
        assert!(
            matches!(error, Error::Invalid(_)),
            "{subsystem}/{name}: {error}"
        );
    }
    // A device that is not there is an I/O error.
    let error = block_on(&event_loop, writer.write("backlight", "nope", 1)).unwrap_err();
    assert!(matches!(error, Error::Io(_)), "{error}");
}

// ---------------------------------------------------------------------------
// logind
// ---------------------------------------------------------------------------

type Calls = Arc<Mutex<Vec<(String, String, u32)>>>;

/// logind's manager as far as the crate asks.
struct Manager {
    by_pid: Arc<Mutex<Vec<u32>>>,
    fail_by_pid: bool,
}

fn object_path(path: &str) -> zbus::zvariant::OwnedObjectPath {
    zbus::zvariant::OwnedObjectPath::try_from(path).unwrap()
}

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Manager {
    #[zbus(name = "GetSessionByPID")]
    fn get_session_by_pid(&self, pid: u32) -> zbus::fdo::Result<zbus::zvariant::OwnedObjectPath> {
        self.by_pid.lock().unwrap().push(pid);
        if self.fail_by_pid {
            return Err(zbus::fdo::Error::Failed(
                "no session for this process".into(),
            ));
        }
        Ok(object_path("/org/freedesktop/login1/session/_31"))
    }

    fn get_session(&self, id: &str) -> zbus::fdo::Result<zbus::zvariant::OwnedObjectPath> {
        match id {
            "1" => Ok(object_path("/org/freedesktop/login1/session/_31")),
            "inactive" => Ok(object_path("/org/freedesktop/login1/session/_32")),
            _ => Err(zbus::fdo::Error::Failed(format!("no session {id}"))),
        }
    }
}

/// A logind session; `SetBrightness` is refused while it is not active.
struct Session {
    id: String,
    active: bool,
    calls: Calls,
}

#[zbus::interface(name = "org.freedesktop.login1.Session")]
impl Session {
    fn set_brightness(&self, subsystem: &str, name: &str, value: u32) -> zbus::fdo::Result<()> {
        if !self.active {
            return Err(zbus::fdo::Error::AccessDenied(
                "the session is not active".into(),
            ));
        }
        self.calls
            .lock()
            .unwrap()
            .push((subsystem.to_owned(), name.to_owned(), value));
        Ok(())
    }

    #[zbus(property)]
    fn id(&self) -> String {
        self.id.clone()
    }
}

fn fake_logind(
    daemon: &PrivateBus,
    fail_by_pid: bool,
    sessions: &[(&str, &str, bool)],
) -> (zbus::blocking::Connection, Calls, Arc<Mutex<Vec<u32>>>) {
    let calls: Calls = Arc::new(Mutex::new(Vec::new()));
    let by_pid = Arc::new(Mutex::new(Vec::new()));
    let mut builder = zbus::blocking::connection::Builder::address(daemon.address())
        .unwrap()
        .serve_at(
            "/org/freedesktop/login1",
            Manager {
                by_pid: by_pid.clone(),
                fail_by_pid,
            },
        )
        .unwrap();
    for (path, id, active) in sessions {
        builder = builder
            .serve_at(
                *path,
                Session {
                    id: (*id).to_owned(),
                    active: *active,
                    calls: calls.clone(),
                },
            )
            .unwrap();
    }
    let connection = builder
        .name("org.freedesktop.login1")
        .unwrap()
        .build()
        .unwrap();
    (connection, calls, by_pid)
}

#[test]
fn brightness_is_written_through_the_session_of_this_process() {
    let Some(daemon) = PrivateBus::start("hwlogind") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let (_service, calls, by_pid) = fake_logind(
        &daemon,
        false,
        &[
            ("/org/freedesktop/login1/session/_31", "1", true),
            ("/org/freedesktop/login1/session/_32", "inactive", false),
        ],
    );
    let roots = backlight_tree("bl-logind");
    let (uevents, _kernel) = uevent_pair();
    let backlight = Backlight::open_preferred(&roots, &uevents)
        .unwrap()
        .unwrap();

    block_on(&event_loop, async {
        let system = daemon.connect().await.unwrap();
        // No id: logind is asked for this process's session.
        let session = SessionBrightness::connect(&system, None).await.unwrap();
        assert_eq!(
            session.session_path(),
            "/org/freedesktop/login1/session/_31"
        );
        assert_eq!(*by_pid.lock().unwrap(), [std::process::id()]);

        let writer = BrightnessWriter::Logind(session);
        backlight.set(40, &writer).await.unwrap();
        // The maximum is 100: the 150 is clamped before logind sees it.
        backlight.set(150, &writer).await.unwrap();
        // LEDs go through the same call.
        writer.write("leds", "white:torch", 1).await.unwrap();
        assert_eq!(
            *calls.lock().unwrap(),
            [
                ("backlight".to_owned(), "acpi_video0".to_owned(), 40),
                ("backlight".to_owned(), "acpi_video0".to_owned(), 100),
                ("leds".to_owned(), "white:torch".to_owned(), 1),
            ]
        );
        // logind did not write the file in this fake: the value is re-read
        // as it is.
        assert_eq!(backlight.brightness(), 50);

        // A session id that logind knows is used; an unknown one falls back
        // to the process's session.
        let named = SessionBrightness::connect(&system, Some("inactive"))
            .await
            .unwrap();
        assert_eq!(named.session_path(), "/org/freedesktop/login1/session/_32");
        let fallback = SessionBrightness::connect(&system, Some("nobody"))
            .await
            .unwrap();
        assert_eq!(
            fallback.session_path(),
            "/org/freedesktop/login1/session/_31"
        );

        // logind's refusal is a D-Bus error.
        let error = named.set("backlight", "acpi_video0", 1).await.unwrap_err();
        match error {
            Error::Dbus(error) => {
                assert_eq!(
                    error.error_name(),
                    Some("org.freedesktop.DBus.Error.AccessDenied")
                )
            }
            other => panic!("{other:?}"),
        }
        // A subsystem that is neither is refused before any call.
        let error = BrightnessWriter::Logind(named)
            .write("input", "event0", 1)
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Invalid(_)));
    });
}

#[test]
fn the_auto_session_is_the_last_resort() {
    let Some(daemon) = PrivateBus::start("hwauto") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let (_service, calls, _by_pid) = fake_logind(
        &daemon,
        true,
        &[("/org/freedesktop/login1/session/auto", "7", true)],
    );
    block_on(&event_loop, async {
        let system = daemon.connect().await.unwrap();
        let session = SessionBrightness::connect(&system, None).await.unwrap();
        assert_eq!(
            session.session_path(),
            "/org/freedesktop/login1/session/auto"
        );
        session.set("backlight", "acpi_video0", 12).await.unwrap();
        assert_eq!(calls.lock().unwrap().len(), 1);
    });
}

#[test]
fn without_logind_the_session_is_an_error() {
    let Some(daemon) = PrivateBus::start("hwnolgn") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    block_on(&event_loop, async {
        let system = daemon.connect().await.unwrap();
        let error = SessionBrightness::connect(&system, None).await.unwrap_err();
        match error {
            Error::Dbus(error) => assert!(error.is_no_owner(), "{error:?}"),
            other => panic!("{other:?}"),
        }
    });
}

// ---------------------------------------------------------------------------
// LEDs
// ---------------------------------------------------------------------------

#[test]
fn leds_are_listed_and_the_torch_is_picked() {
    let root = fixture("leds");
    let class = root.join("sys/class/leds");
    // input3::capslock (a keyboard LED), white:flash (writable), led1:torch
    // (read-only), a flash LED named by its strobe file.
    for (name, files, max, brightness, mode) in [
        (
            "input3::capslock",
            &["brightness", "max_brightness", "trigger"][..],
            1,
            0,
            0o644,
        ),
        (
            "white:flash",
            &["brightness", "max_brightness", "flash_brightness"][..],
            255,
            3,
            0o644,
        ),
        (
            "led1:torch",
            &["brightness", "max_brightness"][..],
            100,
            0,
            0o444,
        ),
        (
            "camera-led",
            &["brightness", "max_brightness", "flash_strobe"][..],
            10,
            0,
            0o644,
        ),
    ] {
        let dir = class.join(name);
        for file in files {
            write(&dir.join(file), "0\n");
        }
        write(&dir.join("max_brightness"), &format!("{max}\n"));
        write(&dir.join("brightness"), &format!("{brightness}\n"));
        fs::set_permissions(dir.join("brightness"), fs::Permissions::from_mode(mode)).unwrap();
    }
    let roots = Roots::new(root.join("sys"), root.join("dev"));
    let leds = list_leds(&roots).unwrap();
    let names: Vec<&str> = leds.iter().map(|led| led.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "camera-led",
            "input3::capslock",
            "led1:torch",
            "white:flash"
        ]
    );
    let flash = leds.iter().find(|led| led.name == "white:flash").unwrap();
    assert_eq!(
        flash.files,
        ["brightness", "flash_brightness", "max_brightness"]
    );
    assert_eq!((flash.max_brightness, flash.brightness), (255, 3));
    assert!(flash.writable);
    let torch = leds.iter().find(|led| led.name == "led1:torch").unwrap();
    // Root can write a file whatever its mode.
    assert_eq!(torch.writable, is_root());

    // The first writable torch in name order: camera-led (flash_strobe).
    assert_eq!(
        hypertk_svc_hardware::pick_torch(&leds, true).map(|led| led.name.as_str()),
        Some("camera-led")
    );
    // Without it, led1:torch is the first torch that logind could write.
    let without: Vec<_> = leds
        .iter()
        .filter(|led| led.name != "camera-led")
        .cloned()
        .collect();
    assert_eq!(
        hypertk_svc_hardware::pick_torch(&without, false).map(|led| led.name.as_str()),
        Some("led1:torch")
    );
    let expected_writable = if is_root() {
        "led1:torch"
    } else {
        "white:flash"
    };
    assert_eq!(
        hypertk_svc_hardware::pick_torch(&without, true).map(|led| led.name.as_str()),
        Some(expected_writable)
    );

    // Writing: clamped to the maximum, read back straight from the file.
    let event_loop = EventLoop::new().unwrap();
    let led = hypertk_svc_hardware::Led::open(&roots, "white:flash").unwrap();
    assert_eq!(led.name(), "white:flash");
    assert_eq!(led.max_brightness(), 255);
    assert_eq!(led.brightness().unwrap(), 3);
    let writer = BrightnessWriter::Sysfs(roots.clone());
    block_on(&event_loop, led.set(1000, &writer)).unwrap();
    assert_eq!(led.brightness().unwrap(), 255);
    block_on(&event_loop, led.set(0, &writer)).unwrap();
    assert_eq!(led.brightness().unwrap(), 0);
    assert!(hypertk_svc_hardware::Led::open(&roots, "nope").is_err());

    let none = Roots::new(fixture("leds-none").join("sys"), "/nonexistent");
    assert_eq!(list_leds(&none).unwrap(), []);
}

// ---------------------------------------------------------------------------
// rfkill
// ---------------------------------------------------------------------------

fn rfkill_record(index: u32, kind: u8, op: u8, soft: u8, hard: u8) -> Vec<u8> {
    let mut bytes = index.to_ne_bytes().to_vec();
    bytes.extend_from_slice(&[kind, op, soft, hard]);
    bytes
}

const ADD: u8 = 0;
const DEL: u8 = 1;
const CHANGE: u8 = 2;
const WLAN: u8 = 1;
const BLUETOOTH: u8 = 2;
const GPS: u8 = 6;

fn rfkill_roots(tag: &str) -> Roots {
    let root = fixture(tag);
    write(&root.join("sys/class/rfkill/rfkill0/name"), "phy0\n");
    write(&root.join("sys/class/rfkill/rfkill1/name"), "hci0\n");
    Roots::new(root.join("sys"), root.join("dev"))
}

/// The bytes the test (the kernel) can read that the code under test wrote.
fn receive(fd: &OwnedFd) -> Vec<u8> {
    let mut buffer = [0u8; 64];
    let count = rustix::io::read(fd, &mut buffer[..]).unwrap();
    buffer[..count].to_vec()
}

#[test]
fn rfkill_follows_the_kernels_events_and_writes_whole_events() {
    let roots = rfkill_roots("rfkill");
    let event_loop = EventLoop::new().unwrap();
    let (ours, kernel) = pair(SocketType::SEQPACKET);
    // The kernel queued an ADD per device when the file was opened.
    send(&kernel, &rfkill_record(0, WLAN, ADD, 0, 0));
    send(&kernel, &rfkill_record(1, BLUETOOTH, ADD, 0, 0));
    send(&kernel, &rfkill_record(2, GPS, ADD, 0, 0));
    let rfkill = Rfkill::from_fd(ours, &roots, true).unwrap();
    let devices = rfkill.devices();
    assert_eq!(devices.len(), 3);
    assert_eq!(
        (devices[0].index, devices[0].kind, devices[0].name.as_str()),
        (0, RfkillType::Wlan, "phy0")
    );
    assert_eq!(
        (devices[1].index, devices[1].kind, devices[1].name.as_str()),
        (1, RfkillType::Bluetooth, "hci0")
    );
    // No sysfs entry: no name.
    assert_eq!(
        (devices[2].kind, devices[2].name.as_str()),
        (RfkillType::Gps, "")
    );
    assert!(rfkill.has_radios());
    assert!(!rfkill.airplane_mode());
    let (changes, callback) = record::<RfkillChange>();
    let _subscription = rfkill.subscribe(callback);

    // wlan is blocked in software: not every radio is.
    send(&kernel, &rfkill_record(0, WLAN, CHANGE, 1, 0));
    assert!(run_until(&event_loop, WAIT, || changes.borrow().len() == 1));
    assert!(!rfkill.airplane_mode());
    // bluetooth by its switch: every wireless radio is blocked now (gps
    // does not count).
    send(&kernel, &rfkill_record(1, BLUETOOTH, CHANGE, 0, 1));
    assert!(run_until(&event_loop, WAIT, || changes.borrow().len() == 2));
    assert!(rfkill.airplane_mode());
    match &changes.borrow()[1] {
        RfkillChange::Changed(device) => {
            assert_eq!((device.index, device.soft, device.hard), (1, false, true));
            assert_eq!(device.name, "hci0");
        }
        other => panic!("{other:?}"),
    }
    // The same state again is no change.
    send(&kernel, &rfkill_record(1, BLUETOOTH, CHANGE, 0, 1));
    run_for(&event_loop, Duration::from_millis(30));
    assert_eq!(changes.borrow().len(), 2);

    // Writes are the 8 bytes of the header: idx 1 (native-endian), type 2,
    // op CHANGE (2), soft 1, hard 0.
    rfkill.set_blocked(1, true).unwrap();
    let mut want = 1u32.to_ne_bytes().to_vec();
    want.extend_from_slice(&[0x02, 0x02, 0x01, 0x00]);
    assert_eq!(receive(&kernel), want);
    rfkill.set_blocked(1, false).unwrap();
    let mut want = 1u32.to_ne_bytes().to_vec();
    want.extend_from_slice(&[0x02, 0x02, 0x00, 0x00]);
    assert_eq!(receive(&kernel), want);
    // An index nobody announced has the type "all" (the kernel ignores it).
    rfkill.set_blocked(9, true).unwrap();
    assert_eq!(receive(&kernel)[4], 0);
    // Airplane mode: one CHANGE_ALL (op 3) for type ALL (0), idx 0.
    rfkill.set_airplane_mode(true).unwrap();
    assert_eq!(receive(&kernel), [0, 0, 0, 0, 0x00, 0x03, 0x01, 0x00]);
    rfkill.set_airplane_mode(false).unwrap();
    assert_eq!(receive(&kernel), [0, 0, 0, 0, 0x00, 0x03, 0x00, 0x00]);
    rfkill.set_type_blocked(RfkillType::Wlan, true).unwrap();
    assert_eq!(receive(&kernel), [0, 0, 0, 0, 0x01, 0x03, 0x01, 0x00]);

    // The extended event (a ninth byte, hard_block_reasons) parses.
    let mut extended = rfkill_record(2, GPS, CHANGE, 1, 0);
    extended.push(1);
    send(&kernel, &extended);
    assert!(run_until(&event_loop, WAIT, || changes.borrow().len() == 3));
    assert!(rfkill.devices()[2].soft);
    assert!(rfkill.airplane_mode(), "gps is no radio");

    // A device that goes away, one that shows up with a CHANGE.
    send(&kernel, &rfkill_record(2, GPS, DEL, 0, 0));
    assert!(run_until(&event_loop, WAIT, || changes.borrow().len() == 4));
    assert!(matches!(&changes.borrow()[3], RfkillChange::Removed(device) if device.index == 2));
    assert_eq!(rfkill.devices().len(), 2);
    send(&kernel, &rfkill_record(5, WLAN, CHANGE, 0, 0));
    assert!(run_until(&event_loop, WAIT, || changes.borrow().len() == 5));
    assert!(matches!(&changes.borrow()[4], RfkillChange::Added(device) if device.index == 5));
    assert!(!rfkill.airplane_mode(), "the new wlan is not blocked");
    assert_eq!(
        rfkill
            .devices()
            .iter()
            .map(|device| device.index)
            .collect::<Vec<_>>(),
        [0, 1, 5]
    );
    // DEL of an unknown device is nothing.
    send(&kernel, &rfkill_record(8, WLAN, DEL, 0, 0));
    run_for(&event_loop, Duration::from_millis(30));
    assert_eq!(changes.borrow().len(), 5);
}

#[test]
fn rfkill_without_radios_is_never_airplane_mode() {
    let roots = rfkill_roots("rfkill-none");
    let (ours, kernel) = pair(SocketType::SEQPACKET);
    send(&kernel, &rfkill_record(2, GPS, ADD, 1, 1));
    let _event_loop = EventLoop::new().unwrap();
    let rfkill = Rfkill::from_fd(ours, &roots, true).unwrap();
    assert!(!rfkill.has_radios());
    assert!(!rfkill.airplane_mode());
}

#[test]
fn a_read_only_rfkill_refuses_to_write() {
    let roots = rfkill_roots("rfkill-ro");
    let (ours, _kernel) = pair(SocketType::SEQPACKET);
    let _event_loop = EventLoop::new().unwrap();
    let rfkill = Rfkill::from_fd(ours, &roots, false).unwrap();
    let error = rfkill.set_blocked(0, true).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    let error = rfkill.set_airplane_mode(true).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
}

#[test]
fn events_encode_as_the_kernel_reads_them() {
    let event = RfkillEvent {
        index: 3,
        kind: RfkillType::Wwan,
        op: RfkillOp::ChangeAll,
        soft: true,
        hard: false,
    };
    let mut want = 3u32.to_ne_bytes().to_vec();
    want.extend_from_slice(&[5, 3, 1, 0]);
    assert_eq!(event.encode().to_vec(), want);
    assert_eq!(RfkillEvent::parse(&want), Some(event));
}

// ---------------------------------------------------------------------------
// IIO
// ---------------------------------------------------------------------------

/// `iio:device0` an accelerometer with raw values, scale 0.009806650 and a
/// mount matrix that swaps x and y, `iio:device1` a light sensor with raw
/// value, scale and offset.
fn iio_tree(tag: &str) -> (Roots, PathBuf) {
    let root = fixture(tag);
    let devices = root.join("sys/bus/iio/devices");
    let accel = devices.join("iio:device0");
    write(&accel.join("name"), "accel_3d\n");
    for axis in ["x", "y", "z"] {
        write(&accel.join(format!("in_accel_{axis}_raw")), "0\n");
    }
    write(&accel.join("in_accel_scale"), "0.009806650\n");
    write(
        &accel.join("in_accel_mount_matrix"),
        "0, 1, 0; 1, 0, 0; 0, 0, 1\n",
    );
    let light = devices.join("iio:device1");
    write(&light.join("name"), "als\n");
    write(&light.join("in_illuminance_raw"), "500\n");
    write(&light.join("in_illuminance_scale"), "0.5\n");
    write(&light.join("in_illuminance_offset"), "10\n");
    // Not sensors the crate wants, and the order of device numbers.
    for number in [2, 10] {
        write(&devices.join(format!("iio:device{number}/name")), "other\n");
    }
    write(&devices.join("trigger0/name"), "trigger\n");
    (Roots::new(root.join("sys"), root.join("dev")), accel)
}

fn set_raw(accel: &Path, x: i32, y: i32, z: i32) {
    write(&accel.join("in_accel_x_raw"), &format!("{x}\n"));
    write(&accel.join("in_accel_y_raw"), &format!("{y}\n"));
    write(&accel.join("in_accel_z_raw"), &format!("{z}\n"));
}

#[test]
fn iio_devices_are_listed_by_number() {
    let (roots, accel) = iio_tree("iio-list");
    let list = list_iio_devices(&roots).unwrap();
    let dirs: Vec<&str> = list
        .iter()
        .map(|device| device.dir.file_name().unwrap().to_str().unwrap())
        .collect();
    assert_eq!(
        dirs,
        ["iio:device0", "iio:device1", "iio:device2", "iio:device10"]
    );
    assert_eq!(list[0].dir, accel);
    assert_eq!(list[0].name, "accel_3d");
    assert_eq!(
        list[0].channels,
        [
            "in_accel_mount_matrix",
            "in_accel_scale",
            "in_accel_x_raw",
            "in_accel_y_raw",
            "in_accel_z_raw"
        ]
    );
    assert_eq!(
        list[1].channels,
        [
            "in_illuminance_offset",
            "in_illuminance_raw",
            "in_illuminance_scale"
        ]
    );
    assert_eq!(list[2].channels, Vec::<String>::new());
    let none = Roots::new(fixture("iio-none").join("sys"), "/nonexistent");
    assert_eq!(list_iio_devices(&none).unwrap(), []);
}

#[test]
fn the_accelerometer_applies_scale_and_the_mount_matrix() {
    let (roots, accel_dir) = iio_tree("iio-accel");
    let _event_loop = EventLoop::new().unwrap();
    let accel = Accelerometer::find(&roots)
        .unwrap()
        .expect("an accelerometer");
    assert_eq!(accel.name(), "accel_3d");
    assert_eq!(
        accel.mount_matrix(),
        [[0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]]
    );
    assert_eq!(accel.orientation(), None);

    // Raw (x, y, z) = (1000, 0, 5): scaled 9.80665, 0, 0.04903325; the
    // matrix swaps x and y (out_x = raw y, out_y = raw x).
    set_raw(&accel_dir, 1000, 0, 5);
    let reading = accel.read().unwrap();
    assert_close(reading.x, 0.0);
    assert_close(reading.y, 9.80665);
    assert_close(reading.z, 0.04903325);
    // The device stands upright (y up): device_angle gives 0, so Normal.
    assert_eq!(accel.orientation(), Some(Orientation::Normal));

    // No sensors of the other kinds are accelerometers.
    assert!(Accelerometer::open(&roots.iio_devices().join("iio:device1")).is_err());
    assert!(Accelerometer::open(&roots.iio_devices().join("nonexistent")).is_err());
    let none = Roots::new(fixture("iio-accel-none").join("sys"), "/nonexistent");
    assert!(Accelerometer::find(&none).unwrap().is_none());
}

#[test]
fn per_axis_scale_and_offset_win_over_the_shared_ones() {
    let root = fixture("iio-axes");
    let dir = root.join("accel");
    // x: (10 + 5) * 2 = 30 with its own scale and offset; y: shared scale
    // 0.5, no offset: -4 * 0.5 = -2; z: shared scale and shared offset:
    // (3 + 1) * 0.5 = 2.
    write(&dir.join("in_accel_x_raw"), "10\n");
    write(&dir.join("in_accel_x_scale"), "2\n");
    write(&dir.join("in_accel_x_offset"), "5\n");
    write(&dir.join("in_accel_y_raw"), "-4\n");
    write(&dir.join("in_accel_z_raw"), "3\n");
    write(&dir.join("in_accel_scale"), "0.5\n");
    write(&dir.join("in_accel_offset"), "1\n");
    let _event_loop = EventLoop::new().unwrap();
    let accel = Accelerometer::open(&dir).unwrap();
    assert_eq!(
        accel.mount_matrix(),
        [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
    );
    let reading = accel.read().unwrap();
    assert_close(reading.x, 30.0);
    // y has the shared offset too: (-4 + 1) * 0.5.
    assert_close(reading.y, -1.5);
    assert_close(reading.z, 2.0);

    // The same file, as `mount_matrix` without the prefix.
    write(&dir.join("mount_matrix"), "-1, 0, 0; 0, -1, 0; 0, 0, 1\n");
    let mounted = Accelerometer::open(&dir).unwrap();
    assert_eq!(mounted.mount_matrix()[0], [-1.0, 0.0, 0.0]);
    let reading = mounted.read().unwrap();
    assert_close(reading.x, -30.0);
    assert_close(reading.y, 1.5);
}

#[test]
fn the_orientation_follows_polling_while_subscribed() {
    let (roots, accel_dir) = iio_tree("iio-poll");
    let event_loop = EventLoop::new().unwrap();
    let accel = Accelerometer::find(&roots).unwrap().unwrap();
    // Upright: device y = +9.8.
    set_raw(&accel_dir, 1000, 0, 0);
    let (orientations, callback) = record::<Orientation>();
    let subscription = accel.subscribe(Duration::from_millis(20), callback);
    assert!(run_until(&event_loop, WAIT, || orientations.borrow().len() == 1));
    assert_eq!(orientations.borrow()[0], Orientation::Normal);

    // Left side up: device x = -9.8 (device_angle 90).
    set_raw(&accel_dir, 0, -1000, 0);
    assert!(run_until(&event_loop, WAIT, || orientations.borrow().len() == 2));
    assert_eq!(orientations.borrow()[1], Orientation::LeftUp);
    // Flat on the table: nothing changes.
    set_raw(&accel_dir, 0, 0, 1000);
    run_for(&event_loop, Duration::from_millis(100));
    assert_eq!(orientations.borrow().len(), 2);
    // Upside down: device y = -9.8 (angle 180).
    set_raw(&accel_dir, -1000, 0, 0);
    assert!(run_until(&event_loop, WAIT, || orientations.borrow().len() == 3));
    assert_eq!(orientations.borrow()[2], Orientation::BottomUp);
    assert_eq!(accel.orientation(), Some(Orientation::BottomUp));

    // Unsubscribed, nothing polls any more.
    drop(subscription);
    set_raw(&accel_dir, 0, 1000, 0);
    run_for(&event_loop, Duration::from_millis(100));
    assert_eq!(orientations.borrow().len(), 3);
    assert_eq!(accel.orientation(), Some(Orientation::BottomUp));
}

#[test]
fn the_shortest_interval_polls_and_the_longer_ones_ride_along() {
    let (roots, accel_dir) = iio_tree("iio-intervals");
    let event_loop = EventLoop::new().unwrap();
    let accel = Accelerometer::find(&roots).unwrap().unwrap();
    set_raw(&accel_dir, 1000, 0, 0);
    // A slow subscriber alone would wait a minute.
    let (slow, slow_callback) = record::<Orientation>();
    let _slow = accel.subscribe(Duration::from_secs(60), slow_callback);
    run_for(&event_loop, Duration::from_millis(60));
    assert!(slow.borrow().is_empty());
    let (fast, fast_callback) = record::<Orientation>();
    let fast_subscription = accel.subscribe(Duration::from_millis(20), fast_callback);
    assert!(run_until(&event_loop, WAIT, || !fast.borrow().is_empty()));
    assert_eq!(slow.borrow().len(), 1, "both hear every change");
    // Without the fast one, polling goes back to the slow interval.
    drop(fast_subscription);
    set_raw(&accel_dir, 0, -1000, 0);
    run_for(&event_loop, Duration::from_millis(100));
    assert_eq!(slow.borrow().len(), 1);
}

#[test]
fn the_light_sensor_reports_lux() {
    let (roots, _accel) = iio_tree("iio-light");
    let event_loop = EventLoop::new().unwrap();
    let light_dir = roots.iio_devices().join("iio:device1");
    let light = LightSensor::find(&roots).unwrap().expect("a light sensor");
    // (raw + offset) * scale = (500 + 10) * 0.5.
    assert_close(light.read().unwrap(), 255.0);
    assert!(LightSensor::open(&roots.iio_devices().join("iio:device0")).is_err());

    let (values, callback) = record::<f64>();
    let _subscription = light.subscribe(Duration::from_millis(20), callback);
    // The value read above was reported already (a reading is a reading).
    run_for(&event_loop, Duration::from_millis(60));
    assert_eq!(values.borrow().len(), 1);
    assert_close(values.borrow()[0], 255.0);
    // (502 + 10) * 0.5 = 256: 1 lx is less than 1 % of 255 (2.55): quiet.
    write(&light_dir.join("in_illuminance_raw"), "502\n");
    run_for(&event_loop, Duration::from_millis(80));
    assert_eq!(values.borrow().len(), 1);
    // (600 + 10) * 0.5 = 305.
    write(&light_dir.join("in_illuminance_raw"), "600\n");
    assert!(run_until(&event_loop, WAIT, || values.borrow().len() == 2));
    assert_close(values.borrow()[1], 305.0);

    // `in_illuminance_input` is lux already and wins over the raw value.
    write(&light_dir.join("in_illuminance_input"), "42.5\n");
    assert_close(light.read().unwrap(), 42.5);
    assert!(run_until(&event_loop, WAIT, || values.borrow().len() == 3));
    assert_close(values.borrow()[2], 42.5);
}

// ---------------------------------------------------------------------------
// Switches
// ---------------------------------------------------------------------------

/// A `struct input_event` as a 64-bit kernel writes it: a zero time stamp,
/// `type`, `code`, `value`.
fn input_event(kind: u16, code: u16, value: i32) -> Vec<u8> {
    let mut bytes = vec![0u8; 16];
    bytes.extend_from_slice(&kind.to_ne_bytes());
    bytes.extend_from_slice(&code.to_ne_bytes());
    bytes.extend_from_slice(&value.to_ne_bytes());
    bytes
}

const EV_SYN: u16 = 0;
const EV_SW: u16 = 5;
const SW_LID: u16 = 0;
const SW_TABLET_MODE: u16 = 1;

#[test]
fn a_switch_follows_ev_sw_events_at_the_sync() {
    if cfg!(not(target_pointer_width = "64")) {
        return;
    }
    let event_loop = EventLoop::new().unwrap();
    let (ours, kernel) = pair(SocketType::SEQPACKET);
    let switch = Switch::from_fd(ours, SwitchKind::TabletMode, "Test switch", false).unwrap();
    assert_eq!(switch.kind(), SwitchKind::TabletMode);
    assert_eq!(switch.name(), "Test switch");
    assert_eq!(switch.path(), PathBuf::new());
    assert!(!switch.state());
    let (states, callback) = record::<bool>();
    let _subscription = switch.subscribe(callback);

    // The event and its report, in one packet as the kernel writes them.
    let mut packet = input_event(EV_SW, SW_TABLET_MODE, 1);
    packet.extend(input_event(EV_SYN, 0, 0));
    send(&kernel, &packet);
    assert!(run_until(&event_loop, WAIT, || switch.state()));
    assert_eq!(*states.borrow(), [true]);

    // The lid is another switch: ignored by this one.
    let mut packet = input_event(EV_SW, SW_LID, 1);
    packet.extend(input_event(EV_SYN, 0, 0));
    send(&kernel, &packet);
    run_for(&event_loop, Duration::from_millis(40));
    assert!(switch.state());
    assert_eq!(states.borrow().len(), 1);

    // Nothing changes before the report.
    send(&kernel, &input_event(EV_SW, SW_TABLET_MODE, 0));
    run_for(&event_loop, Duration::from_millis(40));
    assert!(switch.state());
    send(&kernel, &input_event(EV_SYN, 0, 0));
    assert!(run_until(&event_loop, WAIT, || !switch.state()));
    assert_eq!(*states.borrow(), [true, false]);

    // The same state again: no callback.
    let mut packet = input_event(EV_SW, SW_TABLET_MODE, 0);
    packet.extend(input_event(EV_SYN, 0, 0));
    send(&kernel, &packet);
    run_for(&event_loop, Duration::from_millis(40));
    assert_eq!(states.borrow().len(), 2);

    // The device going away leaves the last state.
    drop(kernel);
    run_for(&event_loop, Duration::from_millis(40));
    assert!(!switch.state());
}

#[test]
fn a_switch_reads_records_a_stream_splits() {
    if cfg!(not(target_pointer_width = "64")) {
        return;
    }
    let event_loop = EventLoop::new().unwrap();
    let (ours, kernel) = pair(SocketType::STREAM);
    let switch = Switch::from_fd(ours, SwitchKind::Lid, "Lid Switch", false).unwrap();
    let mut bytes = input_event(EV_SW, SW_LID, 1);
    bytes.extend(input_event(EV_SYN, 0, 0));
    send(&kernel, &bytes[..10]);
    run_for(&event_loop, Duration::from_millis(30));
    assert!(!switch.state());
    send(&kernel, &bytes[10..30]);
    run_for(&event_loop, Duration::from_millis(30));
    send(&kernel, &bytes[30..]);
    assert!(run_until(&event_loop, WAIT, || switch.state()));
}

/// `event3` has the tablet-mode bit (`sw` bitmap "2" is bit 1), `event2` the
/// lid (bit 0), `event4` no switches; the nodes in `dev` are regular files.
fn switch_tree(tag: &str) -> Roots {
    let root = fixture(tag);
    for (node, sw) in [
        ("event2", Some("1")),
        ("event3", Some("2")),
        ("event4", None),
    ] {
        let device = root.join("sys/class/input").join(node).join("device");
        write(&device.join("name"), "fixture\n");
        if let Some(sw) = sw {
            write(&device.join("capabilities/sw"), &format!("{sw}\n"));
        }
        write(&root.join("dev/input").join(node), "");
    }
    write(
        &root.join("sys/class/input/mouse0/device/capabilities/sw"),
        "2\n",
    );
    Roots::new(root.join("sys"), root.join("dev"))
}

#[test]
fn finding_a_switch_picks_the_device_with_the_bit_and_survives_a_fake_node() {
    let roots = switch_tree("switch-find");
    let _event_loop = EventLoop::new().unwrap();
    // The bitmap says event3 has SW_TABLET_MODE; its node is a regular file,
    // which is no event device: nothing usable, and no error either (it is
    // not a permissions problem).
    assert!(
        Switch::find(&roots, SwitchKind::TabletMode)
            .unwrap()
            .is_none()
    );
    assert!(Switch::find(&roots, SwitchKind::Lid).unwrap().is_none());
    assert!(Switch::open(&roots.input_dir().join("event3"), SwitchKind::TabletMode).is_err());
    assert!(Switch::open(&roots.input_dir().join("event9"), SwitchKind::TabletMode).is_err());
    // No class directory: no switch.
    let none = Roots::new(fixture("switch-none").join("sys"), "/nonexistent");
    assert!(
        Switch::find(&none, SwitchKind::TabletMode)
            .unwrap()
            .is_none()
    );
}

#[test]
fn an_unreadable_switch_node_is_a_permissions_error() {
    if is_root() {
        return;
    }
    let roots = switch_tree("switch-denied");
    let _event_loop = EventLoop::new().unwrap();
    fs::set_permissions(
        roots.input_dir().join("event3"),
        fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let error = Switch::find(&roots, SwitchKind::TabletMode).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
}

// ---------------------------------------------------------------------------
// Gamepads
// ---------------------------------------------------------------------------

/// A sysfs twin of a gamepad: `EV_KEY | EV_ABS` and `BTN_SOUTH` (0x130).
fn gamepad_twin(roots: &Roots, node: &str) {
    let device = roots.class("input").join(node).join("device");
    write(&device.join("name"), "Fixture Pad\n");
    write(&device.join("capabilities/ev"), "b\n");
    // 0x130 = 304 is bit 48 of the fifth 64-bit word: eight words from the
    // left of twelve with the words below it.
    let mut words = ["0"; 12];
    words[7] = "1000000000000";
    write(&device.join("capabilities/key"), &words.join(" "));
}

#[test]
fn fake_nodes_are_probed_and_ignored() {
    let root = fixture("gamepads");
    let roots = Roots::new(root.join("sys"), root.join("dev"));
    let input = roots.input_dir();
    // Regular files cannot be event devices; js0 is no event node at all.
    write(&input.join("event7"), "");
    write(&input.join("js0"), "");
    let event_loop = EventLoop::new().unwrap();
    let gamepads = Gamepads::new(&roots).unwrap();
    assert!(gamepads.list().is_empty());
    let (changes, callback) = record::<GamepadsChange>();
    let _subscription = gamepads.subscribe(callback);

    // Hot-plug: created, changed and removed nodes that are no gamepads.
    write(&input.join("event8"), "");
    fs::set_permissions(input.join("event8"), fs::Permissions::from_mode(0o600)).unwrap();
    fs::remove_file(input.join("event7")).unwrap();
    write(&input.join("mouse0"), "");
    run_for(&event_loop, Duration::from_millis(250));
    assert!(gamepads.list().is_empty());
    assert!(changes.borrow().is_empty(), "{:?}", changes.borrow());
}

#[test]
fn an_unreadable_gamepad_is_reported_once() {
    if is_root() {
        return;
    }
    let root = fixture("gamepads-denied");
    let roots = Roots::new(root.join("sys"), root.join("dev"));
    let input = roots.input_dir();
    gamepad_twin(&roots, "event9");
    write(&input.join("event9"), "");
    fs::set_permissions(input.join("event9"), fs::Permissions::from_mode(0o000)).unwrap();
    // A keyboard that cannot be read is expected and not reported.
    let keyboard = roots.class("input").join("event10/device");
    write(&keyboard.join("name"), "Keyboard\n");
    write(&keyboard.join("capabilities/ev"), "120013\n");
    write(
        &keyboard.join("capabilities/key"),
        "402000000 3803078f800d001 feffffdfffefffff fffffffffffffffe\n",
    );
    write(&input.join("event10"), "");
    fs::set_permissions(input.join("event10"), fs::Permissions::from_mode(0o000)).unwrap();

    let event_loop = EventLoop::new().unwrap();
    let gamepads = Gamepads::new(&roots).unwrap();
    let (changes, callback) = record::<GamepadsChange>();
    let _subscription = gamepads.subscribe(callback);
    assert!(gamepads.list().is_empty());
    // The scan reported event9 (nobody could hear it yet). A permission
    // change on an unreadable node probes it again at once: still denied,
    // and not reported a second time; the keyboard never is.
    fs::set_permissions(input.join("event9"), fs::Permissions::from_mode(0o000)).unwrap();
    fs::set_permissions(input.join("event10"), fs::Permissions::from_mode(0o000)).unwrap();
    run_for(&event_loop, Duration::from_millis(150));
    assert!(changes.borrow().is_empty(), "{:?}", changes.borrow());
}

#[test]
fn a_node_that_stays_unreadable_is_denied_after_the_retries() {
    if is_root() {
        return;
    }
    let root = fixture("gamepads-late");
    let roots = Roots::new(root.join("sys"), root.join("dev"));
    gamepad_twin(&roots, "event12");
    fs::create_dir_all(&roots.dev).unwrap();
    let event_loop = EventLoop::new().unwrap();
    // `<dev>/input` does not exist yet: an empty list, watched from `<dev>`.
    let gamepads = Gamepads::new(&roots).unwrap();
    assert!(gamepads.list().is_empty());
    let (changes, callback) = record::<GamepadsChange>();
    let _subscription = gamepads.subscribe(callback);
    run_for(&event_loop, Duration::from_millis(50));

    // The directory appears, then a node that nobody may read (udev's ACL
    // never comes): retried after 0.1, 0.3, 1 and 2 s, then reported once.
    let input = roots.input_dir();
    fs::create_dir_all(&input).unwrap();
    run_for(&event_loop, Duration::from_millis(50));
    // Created with mode 000 at once: no attribute change that would make the
    // code look again before the retries are over.
    let started = Instant::now();
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o000)
        .open(input.join("event12"))
        .unwrap();
    assert!(run_until(&event_loop, Duration::from_secs(15), || !changes
        .borrow()
        .is_empty()));
    assert!(
        started.elapsed() >= Duration::from_millis(3300),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(
        *changes.borrow(),
        [GamepadsChange::Denied(input.join("event12"))]
    );
    // Once.
    fs::set_permissions(input.join("event12"), fs::Permissions::from_mode(0o000)).unwrap();
    run_for(&event_loop, Duration::from_millis(200));
    assert_eq!(changes.borrow().len(), 1);
}

#[test]
fn a_removed_and_recreated_input_directory_is_watched_again() {
    if is_root() {
        return;
    }
    let root = fixture("gamepads-recreated");
    let roots = Roots::new(root.join("sys"), root.join("dev"));
    let input = roots.input_dir();
    gamepad_twin(&roots, "event20");
    write(&input.join("event19"), "");
    let event_loop = EventLoop::new().unwrap();
    let gamepads = Gamepads::new(&roots).unwrap();
    let (changes, callback) = record::<GamepadsChange>();
    let _subscription = gamepads.subscribe(callback);

    // The directory goes away (the kernel drops the watch) and comes back.
    fs::remove_dir_all(&input).unwrap();
    run_for(&event_loop, Duration::from_millis(60));
    fs::create_dir_all(&input).unwrap();
    run_for(&event_loop, Duration::from_millis(60));
    // A node in the new directory: created readable (probed, no gamepad),
    // then made unreadable: the attribute change is seen, so the watch is
    // on the new directory, and the sysfs twin says it is a gamepad.
    write(&input.join("event20"), "");
    run_for(&event_loop, Duration::from_millis(60));
    fs::set_permissions(input.join("event20"), fs::Permissions::from_mode(0o000)).unwrap();
    assert!(run_until(&event_loop, WAIT, || !changes
        .borrow()
        .is_empty()));
    assert_eq!(
        *changes.borrow(),
        [GamepadsChange::Denied(input.join("event20"))]
    );
}

// ---------------------------------------------------------------------------
// Smoke tests on the machine's own trees (no assertions about hardware)
// ---------------------------------------------------------------------------

#[test]
fn the_real_trees_can_be_listed() {
    let roots = Roots::default();
    let backlights = list_backlights(&roots).expect("list_backlights");
    let leds = list_leds(&roots).expect("list_leds");
    let iio = list_iio_devices(&roots).expect("list_iio_devices");
    eprintln!(
        "smoke: {} backlights, {} leds, {} iio devices",
        backlights.len(),
        leds.len(),
        iio.len()
    );
}

#[test]
fn the_kernels_uevent_socket_opens_or_is_refused_cleanly() {
    let _event_loop = EventLoop::new().unwrap();
    match Uevents::open() {
        Ok(_) => eprintln!("smoke: the uevent socket is open"),
        Err(error) => {
            eprintln!("smoke: the uevent socket is refused: {error}");
            let refused = error.kind() == std::io::ErrorKind::PermissionDenied
                || error.raw_os_error() == Some(rustix::io::Errno::PROTONOSUPPORT.raw_os_error());
            assert!(refused, "{error}");
        }
    }
}
