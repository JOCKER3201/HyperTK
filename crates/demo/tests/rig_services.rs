// HyperTK integration test, no upstream counterpart.
//
// The batch-3 services end to end in the rig, through the gallery's services
// window (`hypertk-gallery --services`, `services.rs` documents its layout
// and log lines):
//
// - a running client (`hypertk-toplevel --animate`) appears in the toplevel
//   list and its live thumbnail (a `CaptureView` fed by `Capture::live`)
//   shows the client's colour, keeps receiving frames and changes on screen
//   as the client's square moves;
// - a notification sent on the rig's bus (`notify-send` when installed,
//   else a `Notify` call from this test) reaches the gallery's server;
// - a fake StatusNotifierItem registered with the gallery's watcher shows
//   in the tray;
// - a fake MPRIS player shows as the media player;
// - a fake UPower on the rig's bus (the gallery's `DBUS_SYSTEM_BUS_ADDRESS`)
//   shows as a discharging laptop battery;
// - text put on the clipboard with `wl-copy` (when installed) shows as the
//   clipboard;
// - the idle watch (2 s, honouring inhibitors) turns idle without input,
//   and stays active while the window holds an idle inhibitor.
//
// Run: `HYPERTK_RIG_HYPRLAND=<Hyprland> cargo xtask rig run -- cargo test
// -p hypertk-demo --test rig_services -- --ignored --test-threads=1`.
// Expected values are what the test serves and sends (the D-Bus interfaces'
// property names and types from their specifications: UPower's Device.xml,
// MPRIS 2.2, the KDE StatusNotifierItem specification, the Desktop
// Notifications Specification 1.2) and the client's colour (#336699).

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

/// The window's distance from the output's top-left corner.
const ORIGIN: (u32, u32) = (40, 40);
/// The thumbnail view inside the window (`services::THUMBNAIL`).
const THUMBNAIL: (u32, u32, u32, u32) = (32, 248, 424, 320);
/// `hypertk-toplevel`'s default colour.
const CLIENT: [u8; 3] = [0x33, 0x66, 0x99];
const CLIENT_APP_ID: &str = "org.example.RigAnimated";

fn out_dir() -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("rig-services");
    fs::create_dir_all(&dir).expect("output directory");
    dir
}

fn program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

fn bus_address() -> String {
    std::env::var("DBUS_SESSION_BUS_ADDRESS").expect(
        "DBUS_SESSION_BUS_ADDRESS: run inside the rig (cargo xtask rig run -- cargo test ...)",
    )
}

/// A child with only the rig's client variables, the rig's bus as its
/// system bus too.
fn rig_command(program: impl Into<OsString>) -> Command {
    let mut command = Command::new(program.into());
    command.env_clear();
    for (key, value) in std::env::vars_os() {
        let name = key.to_string_lossy();
        let wanted = matches!(
            name.as_ref(),
            "PATH"
                | "HOME"
                | "LANG"
                | "XDG_RUNTIME_DIR"
                | "XDG_CONFIG_HOME"
                | "XDG_CACHE_HOME"
                | "XDG_DATA_HOME"
                | "XDG_STATE_HOME"
                | "WAYLAND_DISPLAY"
                | "HYPRLAND_INSTANCE_SIGNATURE"
                | "DBUS_SESSION_BUS_ADDRESS"
        ) || name.starts_with("VK_");
        if wanted {
            command.env(key, value);
        }
    }
    command.env("DBUS_SYSTEM_BUS_ADDRESS", bus_address());
    command.stdin(Stdio::null());
    command
}

/// A program of the test, its output in a log file; killed on drop.
struct Running {
    child: Child,
    log: PathBuf,
}

impl Running {
    fn start(mut command: Command, name: &str) -> Running {
        let log = out_dir().join(format!("{name}.log"));
        let file = fs::File::create(&log).expect("log file");
        command
            .env("HYPERTK_LOG", "info")
            .stdout(file.try_clone().expect("log file"))
            .stderr(file);
        Running {
            child: command.spawn().expect("the program starts"),
            log,
        }
    }

    fn text(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// Waits until the log has a line containing `needle`.
    fn wait_for(&mut self, needle: &str, timeout: Duration) -> String {
        let deadline = Instant::now() + timeout;
        loop {
            let text = self.text();
            if let Some(line) = text.lines().find(|line| line.contains(needle)) {
                return line.to_owned();
            }
            if let Ok(Some(status)) = self.child.try_wait() {
                panic!("exited ({status}) before `{needle}`:\n{text}");
            }
            assert!(
                Instant::now() < deadline,
                "no `{needle}` within {timeout:?}:\n{text}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn gallery(extra: &[&str], name: &str) -> Running {
    let mut command = rig_command(env!("CARGO_BIN_EXE_hypertk-gallery"));
    command
        .args(["--services", "--output", "HTK-1"])
        .args(extra);
    let mut gallery = Running::start(command, name);
    gallery.wait_for("services window ready", Duration::from_secs(20));
    gallery
}

/// An RGB screenshot of HTK-1 (scale 1 in the rig).
struct Shot {
    width: u32,
    rgb: Vec<u8>,
}

impl Shot {
    fn take(tag: &str) -> Shot {
        let path = out_dir().join(format!("{tag}.png"));
        let status = rig_command(program("grim").expect("grim in PATH"))
            .args(["-o", "HTK-1"])
            .arg(&path)
            .status()
            .expect("grim");
        assert!(status.success(), "grim: {status}");
        let decoder = png::Decoder::new(io::BufReader::new(
            fs::File::open(&path).expect("screenshot file"),
        ));
        let mut reader = decoder.read_info().expect("png header");
        let mut buffer = vec![0; reader.output_buffer_size().expect("png size")];
        let info = reader.next_frame(&mut buffer).expect("png frame");
        let channels = match info.color_type {
            png::ColorType::Rgba => 4,
            png::ColorType::Rgb => 3,
            other => panic!("unexpected screenshot format {other:?}"),
        };
        Shot {
            width: info.width,
            rgb: buffer[..info.buffer_size()]
                .chunks(channels)
                .flat_map(|p| [p[0], p[1], p[2]])
                .collect(),
        }
    }

    fn pixel(&self, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * self.width + x) * 3) as usize;
        [self.rgb[i], self.rgb[i + 1], self.rgb[i + 2]]
    }

    /// The thumbnail view's pixels (window coordinates `THUMBNAIL`).
    fn thumbnail(&self) -> Vec<[u8; 3]> {
        let (x, y, w, h) = THUMBNAIL;
        let mut pixels = Vec::new();
        for py in ORIGIN.1 + y..ORIGIN.1 + y + h {
            for px in ORIGIN.0 + x..ORIGIN.0 + x + w {
                pixels.push(self.pixel(px, py));
            }
        }
        pixels
    }
}

fn close(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 3)
}

// ----------------------------------------------------------------------
// The fake services
// ----------------------------------------------------------------------

/// UPower's display device: a laptop battery at 57 %, discharging.
struct FakeDevice;

#[zbus::interface(name = "org.freedesktop.UPower.Device")]
impl FakeDevice {
    #[zbus(property, name = "Type")]
    fn kind(&self) -> u32 {
        2
    }
    #[zbus(property)]
    fn state(&self) -> u32 {
        2
    }
    #[zbus(property)]
    fn percentage(&self) -> f64 {
        57.0
    }
    #[zbus(property)]
    fn is_present(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn power_supply(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn native_path(&self) -> String {
        String::new()
    }
    #[zbus(property)]
    fn icon_name(&self) -> String {
        "battery-good-symbolic".into()
    }
}

struct FakeUPower;

#[zbus::interface(name = "org.freedesktop.UPower")]
impl FakeUPower {
    fn enumerate_devices(&self) -> Vec<OwnedObjectPath> {
        Vec::new()
    }
    fn get_display_device(&self) -> OwnedObjectPath {
        OwnedObjectPath::try_from("/org/freedesktop/UPower/devices/DisplayDevice").unwrap()
    }
    #[zbus(property)]
    fn on_battery(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn daemon_version(&self) -> String {
        "0.0.1".into()
    }
}

struct FakeRoot;

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl FakeRoot {
    fn raise(&self) {}
    fn quit(&self) {}
    #[zbus(property)]
    fn identity(&self) -> String {
        "Rig Player".into()
    }
    #[zbus(property)]
    fn can_quit(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn can_raise(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn desktop_entry(&self) -> String {
        String::new()
    }
    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        Vec::new()
    }
    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        Vec::new()
    }
}

struct FakePlayer;

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl FakePlayer {
    #[zbus(property)]
    fn playback_status(&self) -> String {
        "Playing".into()
    }
    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedValue> {
        let mut map = HashMap::new();
        map.insert(
            "mpris:trackid".to_owned(),
            OwnedValue::try_from(Value::from(
                zbus::zvariant::ObjectPath::try_from("/org/example/track/1").unwrap(),
            ))
            .unwrap(),
        );
        map.insert(
            "xesam:title".to_owned(),
            OwnedValue::try_from(Value::from("Rig Track")).unwrap(),
        );
        map.insert(
            "xesam:artist".to_owned(),
            OwnedValue::try_from(Value::from(vec!["Rig Artist".to_owned()])).unwrap(),
        );
        map
    }
    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn can_play(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_pause(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }
}

struct FakeItem;

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl FakeItem {
    fn activate(&self, _x: i32, _y: i32) {}
    #[zbus(property)]
    fn category(&self) -> String {
        "ApplicationStatus".into()
    }
    #[zbus(property)]
    fn id(&self) -> String {
        "rig-item".into()
    }
    #[zbus(property)]
    fn title(&self) -> String {
        "Rig Item".into()
    }
    #[zbus(property)]
    fn status(&self) -> String {
        "Active".into()
    }
    #[zbus(property)]
    fn icon_name(&self) -> String {
        String::new()
    }
    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }
}

fn connect() -> zbus::blocking::Connection {
    zbus::blocking::connection::Builder::address(bus_address().as_str())
        .expect("the rig's bus address")
        .build()
        .expect("a connection to the rig's bus")
}

/// UPower and the media player, served before the gallery starts.
fn serve_upower_and_player() -> (zbus::blocking::Connection, zbus::blocking::Connection) {
    let upower = connect();
    upower
        .object_server()
        .at("/org/freedesktop/UPower", FakeUPower)
        .expect("UPower");
    upower
        .object_server()
        .at("/org/freedesktop/UPower/devices/DisplayDevice", FakeDevice)
        .expect("the display device");
    upower
        .request_name("org.freedesktop.UPower")
        .expect("UPower's name");
    let player = connect();
    player
        .object_server()
        .at("/org/mpris/MediaPlayer2", FakeRoot)
        .expect("the player's root");
    player
        .object_server()
        .at("/org/mpris/MediaPlayer2", FakePlayer)
        .expect("the player");
    player
        .request_name("org.mpris.MediaPlayer2.rig")
        .expect("the player's name");
    (upower, player)
}

/// Serves a StatusNotifierItem and registers it with the watcher.
fn register_tray_item() -> zbus::blocking::Connection {
    let item = connect();
    item.object_server()
        .at("/StatusNotifierItem", FakeItem)
        .expect("the item");
    let service = item.unique_name().expect("a unique name").to_string();
    item.call_method(
        Some("org.kde.StatusNotifierWatcher"),
        "/StatusNotifierWatcher",
        Some("org.kde.StatusNotifierWatcher"),
        "RegisterStatusNotifierItem",
        &(service,),
    )
    .expect("the watcher registers the item");
    item
}

/// Sends a notification: `notify-send` when installed, else `Notify`.
fn send_notification() {
    if let Some(notify_send) = program("notify-send") {
        let status = rig_command(notify_send)
            .args(["-a", "rig", "Hello", "from the <b>rig</b>"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("notify-send");
        assert!(status.success(), "notify-send: {status}");
        return;
    }
    let connection = connect();
    let hints: HashMap<&str, Value<'_>> = HashMap::new();
    connection
        .call_method(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            Some("org.freedesktop.Notifications"),
            "Notify",
            &(
                "rig",
                0u32,
                "",
                "Hello",
                "from the <b>rig</b>",
                Vec::<&str>::new(),
                hints,
                -1i32,
            ),
        )
        .expect("Notify");
}

// ----------------------------------------------------------------------
// The tests
// ----------------------------------------------------------------------

#[test]
#[ignore = "needs the rig: HYPERTK_RIG_HYPRLAND=<Hyprland> cargo xtask rig run -- cargo test -p hypertk-demo --test rig_services -- --ignored --test-threads=1"]
fn every_service_shows_in_the_services_window() {
    let (_upower, _player) = serve_upower_and_player();
    let mut gallery = gallery(&[], "services");
    gallery.wait_for("notifications: server Active", Duration::from_secs(10));
    gallery.wait_for("tray: started (watcher true)", Duration::from_secs(10));
    gallery.wait_for(
        "battery: 57% discharging laptop=true",
        Duration::from_secs(10),
    );
    gallery.wait_for(
        "mpris: Rig Player: playing — Rig Track — Rig Artist",
        Duration::from_secs(10),
    );

    // A running client and its live thumbnail.
    let mut command = rig_command(env!("CARGO_BIN_EXE_hypertk-toplevel"));
    command.args([
        "--animate",
        "--app-id",
        CLIENT_APP_ID,
        "--title",
        "Rig Animated",
    ]);
    let _client = Running::start(command, "client");
    gallery.wait_for(
        &format!("toplevel added: {CLIENT_APP_ID} Rig Animated"),
        Duration::from_secs(10),
    );
    let first = gallery.wait_for("thumbnail: frame 1 ", Duration::from_secs(10));
    eprintln!("{first}");
    gallery.wait_for("thumbnail: view has content true", Duration::from_secs(10));
    // Frames keep coming (the client draws at 20 Hz).
    gallery.wait_for("thumbnail: frame 120 ", Duration::from_secs(20));
    let a = Shot::take("thumbnail-a");
    std::thread::sleep(Duration::from_millis(400));
    let b = Shot::take("thumbnail-b");
    let pixels = a.thumbnail();
    let client = pixels.iter().filter(|p| close(**p, CLIENT)).count();
    assert!(
        client * 3 > pixels.len(),
        "the thumbnail shows the client's colour in {client} of {} pixels",
        pixels.len()
    );
    let changed = pixels
        .iter()
        .zip(b.thumbnail())
        .filter(|(p, q)| !close(**p, *q))
        .count();
    assert!(
        changed > 50,
        "the thumbnail did not change ({changed} pixels)"
    );

    // A notification on the rig's bus.
    send_notification();
    gallery.wait_for(
        "notification 1: Hello — from the rig",
        Duration::from_secs(10),
    );

    // A tray item.
    let _item = register_tray_item();
    gallery.wait_for("tray: rig-item Rig Item", Duration::from_secs(10));

    // The clipboard.
    if let Some(wl_copy) = program("wl-copy") {
        let status = rig_command(wl_copy)
            .arg("rig clipboard")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("wl-copy");
        assert!(status.success(), "wl-copy: {status}");
        gallery.wait_for("clipboard: rig clipboard", Duration::from_secs(10));
    } else {
        eprintln!("wl-copy is not installed: the clipboard is not checked");
    }
    gallery.wait_for("backlights:", Duration::from_secs(1));
    Shot::take("services");
}

#[test]
#[ignore = "needs the rig: HYPERTK_RIG_HYPRLAND=<Hyprland> cargo xtask rig run -- cargo test -p hypertk-demo --test rig_services -- --ignored --test-threads=1"]
fn an_idle_inhibitor_keeps_the_session_active() {
    // Without an inhibitor the 2 s watch turns idle (no input in the rig).
    {
        let mut plain = gallery(&[], "idle-plain");
        plain.wait_for("idle: active", Duration::from_secs(5));
        plain.wait_for("idle: idle", Duration::from_secs(10));
    }
    // With one on the visible window it stays active.
    let mut inhibited = gallery(&["--inhibit-idle"], "idle-inhibited");
    inhibited.wait_for("idle inhibitor on", Duration::from_secs(5));
    inhibited.wait_for("idle: active", Duration::from_secs(5));
    std::thread::sleep(Duration::from_secs(5));
    let text = inhibited.text();
    assert!(
        !text.contains("idle: idle"),
        "the session idled under the inhibitor:\n{text}"
    );
}
