// HyperTK integration test, no upstream counterpart.
//
// Group C's windows against a real compositor, in the test rig (labwc
// headless with HyperWM nested in it, a private bus and runtime
// directory; `cargo xtask rig run -- cargo test -p hypertk -- --ignored`):
//
// - a layer window with an item tree (a rectangle and a text), checked in
//   a screenshot, with a run-time change of an item and of a layer prop;
// - a popup of it, opened by a click of the rig's virtual pointer
//   (`hypertk-pointer`, `zwlr_virtual_pointer_v1`) and dismissed by a click
//   outside (`popup_done`);
// - a session lock with a lock window on each of the rig's outputs, then
//   unlock;
// - the screens list against `hyperctl monitors -j`, and outputs added and
//   removed with `hyperctl output create/remove`;
// - a toplevel window, an activation token, an IPC call from a client.
//
// Programs: `grim` (`$HYPERTK_RIG_GRIM` or `PATH`), `hyperctl` (`PATH`, the
// rig puts it there), `hypertk-pointer` (`$HYPERTK_POINTER`, else next to
// the test binary's target directory: build it first with `cargo build -p
// hypertk-demo --bin hypertk-pointer`). Expected colours are the values the
// tests set; geometry follows the layer-shell and xdg-positioner rules.

use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use hypertk::core::geom::{Color, Insets, Rect, Size};
use hypertk::input::{InputEvent, MotionAction};
use hypertk::ipc::{self, IpcHandler, IpcServer, IpcType, IpcValue};
use hypertk::{
    ActivationRequest, Anchors, App, AppOptions, KeyboardInteractivity, Layer, LayerWindow,
    LayerWindowOptions, PopupEdge, PopupOptions, PopupWindow, Rectangle, Screen, SessionLock, Text,
    ToplevelOptions, ToplevelWindow, untracked,
};

/// The rig tests share the compositor (a lock covers every output).
static RIG: Mutex<()> = Mutex::new(());

fn rig_lock() -> std::sync::MutexGuard<'static, ()> {
    RIG.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn app(id: &str) -> App {
    hypertk::core::log::init_for_tests();
    App::new(AppOptions {
        app_id: id.into(),
        disable_accessibility: true,
        ..AppOptions::default()
    })
    .expect("app (inside the rig?)")
}

/// Dispatches the app's loop until `done` holds; false after `timeout`.
fn run_until(app: &App, timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    let event_loop = app.event_loop();
    while !done() {
        if Instant::now() >= deadline {
            return false;
        }
        event_loop
            .dispatch(Some(Duration::from_millis(10)))
            .expect("dispatch");
    }
    true
}

/// Dispatches for `duration` (lets the compositor show a frame).
fn settle(app: &App, duration: Duration) {
    run_until(app, duration, || false);
}

/// A program from `var` or `PATH`.
fn program(name: &str, var: &str) -> PathBuf {
    if let Some(path) = std::env::var_os(var).filter(|p| !p.is_empty()) {
        return PathBuf::from(path);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| panic!("{name} not found (set {var} or PATH)"))
}

/// A child with only the rig's client variables.
fn rig_command(program: impl Into<OsString>) -> Command {
    let mut command = Command::new(program.into());
    command.env_clear();
    for key in [
        "PATH",
        "HOME",
        "XDG_RUNTIME_DIR",
        "WAYLAND_DISPLAY",
        "HYPERWM_INSTANCE_SIGNATURE",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command.stdin(Stdio::null());
    command
}

fn hyperctl(args: &[&str]) -> String {
    let output = rig_command(program("hyperctl", "HYPERTK_RIG_HYPERCTL"))
        .args(args)
        .output()
        .expect("hyperctl");
    assert!(
        output.status.success(),
        "hyperctl {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("utf-8")
}

/// An RGB screenshot of one output.
struct Shot {
    width: usize,
    height: usize,
    rgb: Vec<u8>,
}

impl Shot {
    /// `grim -t ppm -o NAME -`.
    fn take(output: &str) -> Shot {
        let out = rig_command(program("grim", "HYPERTK_RIG_GRIM"))
            .args(["-t", "ppm", "-o", output, "-"])
            .output()
            .expect("grim");
        assert!(
            out.status.success(),
            "grim: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Shot::parse_ppm(&out.stdout)
    }

    /// `take`, keeping the file under `CARGO_TARGET_TMPDIR/rig-windows/`.
    fn take_saved(output: &str, tag: &str) -> Shot {
        let out = rig_command(program("grim", "HYPERTK_RIG_GRIM"))
            .args(["-t", "ppm", "-o", output, "-"])
            .output()
            .expect("grim");
        assert!(
            out.status.success(),
            "grim: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("rig-windows");
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join(format!("{tag}-{output}.ppm")), &out.stdout);
        Shot::parse_ppm(&out.stdout)
    }

    /// A binary PPM (`P6`, maxval 255).
    fn parse_ppm(data: &[u8]) -> Shot {
        let mut fields = Vec::new();
        let mut i = 0;
        while fields.len() < 4 {
            while data[i].is_ascii_whitespace() {
                i += 1;
            }
            if data[i] == b'#' {
                while data[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            let start = i;
            while !data[i].is_ascii_whitespace() {
                i += 1;
            }
            fields.push(String::from_utf8_lossy(&data[start..i]).into_owned());
        }
        i += 1;
        assert_eq!(fields[0], "P6", "not a binary PPM");
        assert_eq!(fields[3], "255");
        let width: usize = fields[1].parse().expect("width");
        let height: usize = fields[2].parse().expect("height");
        let rgb = data[i..i + width * height * 3].to_vec();
        Shot { width, height, rgb }
    }

    /// The pixel at output-logical coordinates.
    fn at(&self, scale: f64, x: f64, y: f64) -> [u8; 3] {
        let px = ((x * scale).floor() as usize).min(self.width - 1);
        let py = ((y * scale).floor() as usize).min(self.height - 1);
        let i = (py * self.width + px) * 3;
        [self.rgb[i], self.rgb[i + 1], self.rgb[i + 2]]
    }

    /// Pixels in an output-logical box for which `test` holds.
    fn count(&self, scale: f64, area: Rect, test: impl Fn([u8; 3]) -> bool) -> usize {
        let px = |v: f32| ((f64::from(v) * scale).round() as usize).min(self.width);
        let py = |v: f32| ((f64::from(v) * scale).round() as usize).min(self.height);
        let mut n = 0;
        for y in py(area.y)..py(area.bottom()) {
            for x in px(area.x)..px(area.right()) {
                let i = (y * self.width + x) * 3;
                if test([self.rgb[i], self.rgb[i + 1], self.rgb[i + 2]]) {
                    n += 1;
                }
            }
        }
        n
    }
}

fn close(a: [u8; 3], b: [u8; 3], tolerance: i32) -> bool {
    a.iter()
        .zip(b)
        .all(|(x, y)| (i32::from(*x) - i32::from(y)).abs() <= tolerance)
}

fn rgb(color: [u8; 3]) -> Color {
    Color::from_rgba8(color[0], color[1], color[2], 255)
}

const BACKGROUND: [u8; 3] = [24, 28, 36];
const RED: [u8; 3] = [230, 40, 40];
const GREEN: [u8; 3] = [40, 200, 90];
const POPUP: [u8; 3] = [250, 210, 60];
const LOCK: [u8; 3] = [90, 20, 140];

fn first_screen(app: &App) -> Screen {
    untracked(|| app.screens().list().first().cloned()).expect("a screen")
}

/// A top-left layer window at (100, 50) of `screen`'s output.
fn panel(app: &App, screen: &Screen, namespace: &str) -> LayerWindow {
    LayerWindow::new(
        app,
        LayerWindowOptions {
            layer: Layer::Overlay,
            anchors: Anchors::TOP | Anchors::LEFT,
            size: Size::new(300.0, 200.0),
            margins: Insets {
                left: 100.0,
                top: 50.0,
                right: 0.0,
                bottom: 0.0,
            },
            keyboard: KeyboardInteractivity::OnDemand,
            namespace: namespace.into(),
            output: Some(screen.name()),
            ..LayerWindowOptions::default()
        },
    )
    .expect("layer window")
}

/// Counts drawn frames of a window.
fn count_frames(window: &hypertk::Window) -> Rc<Cell<u32>> {
    let frames = Rc::new(Cell::new(0));
    let counter = frames.clone();
    window
        .on_frame(move |_, _| counter.set(counter.get() + 1))
        .detach();
    frames
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk -- --ignored"]
fn layer_window_with_an_item_tree() {
    let _rig = rig_lock();
    let app = app("hypertk-rig-items");
    let screen = first_screen(&app);
    let scale = screen.scale();
    let window = panel(&app, &screen, "hypertk-rig-items");
    window.color().set(rgb(BACKGROUND));
    let rect = Rectangle::new();
    rect.x.set(20.0);
    rect.y.set(20.0);
    rect.width.set(100.0);
    rect.height.set(60.0);
    rect.color.set(rgb(RED));
    window.add(&rect);
    let text = Text::new();
    text.x.set(20.0);
    text.y.set(110.0);
    text.width.set(260.0);
    text.text.set("HyperTK".into());
    text.color.set(Color::WHITE);
    text.font_size.set(40.0);
    window.add(&text);
    let frames = count_frames(&window);
    assert!(
        run_until(&app, Duration::from_secs(10), || window.mapped()
            && frames.get() > 0),
        "no frame"
    );
    assert_eq!(window.size(), Size::new(300.0, 200.0));
    assert_eq!(window.screen().as_ref(), Some(&screen));
    settle(&app, Duration::from_millis(400));

    let shot = Shot::take(&screen.name());
    let (ox, oy) = (100.0, 50.0);
    let center = shot.at(scale, ox + 70.0, oy + 50.0);
    assert!(close(center, RED, 4), "the rectangle: {center:?}");
    let background = shot.at(scale, ox + 250.0, oy + 40.0);
    assert!(
        close(background, BACKGROUND, 4),
        "the background: {background:?}"
    );
    let ink = shot.count(
        scale,
        Rect::new(ox as f32 + 20.0, oy as f32 + 110.0, 260.0, 60.0),
        |p| p.iter().all(|c| *c > 180),
    );
    assert!(ink > 100, "{ink} ink pixels of the text");

    // A run-time change of an item, then of a layer prop.
    let before = frames.get();
    rect.color.set(rgb(GREEN));
    assert!(run_until(&app, Duration::from_secs(5), || frames.get() > before));
    settle(&app, Duration::from_millis(400));
    let shot = Shot::take(&screen.name());
    let center = shot.at(scale, ox + 70.0, oy + 50.0);
    assert!(close(center, GREEN, 4), "the changed rectangle: {center:?}");

    window.props().size.set(Size::new(320.0, 220.0));
    assert!(
        run_until(&app, Duration::from_secs(5), || window.size()
            == Size::new(320.0, 220.0)),
        "no configure for the new size"
    );
    assert_eq!(window.content_item().width.get(), 320.0);

    // An activation token for the window.
    let token = Rc::new(RefCell::new(None));
    {
        let token = token.clone();
        app.request_activation_token(
            ActivationRequest {
                app_id: Some("org.example.test".into()),
                window: Some((*window).clone()),
                with_serial: false,
            },
            move |value| *token.borrow_mut() = Some(value),
        );
    }
    assert!(run_until(&app, Duration::from_secs(5), || token
        .borrow()
        .is_some()));
    println!("activation token: {:?}", token.borrow());

    let closed = Rc::new(Cell::new(false));
    let _closed = {
        let closed = closed.clone();
        window.closed().connect(move |_| closed.set(true))
    };
    window.close();
    assert!(closed.get());
    assert!(app.windows().is_empty());
}

/// `hypertk-pointer` from `$HYPERTK_POINTER` or the target directory.
fn pointer_program() -> PathBuf {
    if let Some(path) = std::env::var_os("HYPERTK_POINTER").filter(|p| !p.is_empty()) {
        return PathBuf::from(path);
    }
    // CARGO_TARGET_TMPDIR is <target>/tmp; binaries are in <target>/<profile>.
    let target = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .parent()
        .expect("the target directory");
    let candidates = [
        target.join("debug").join("hypertk-pointer"),
        target.join("release").join("hypertk-pointer"),
    ];
    candidates
        .iter()
        .find(|c| c.is_file())
        .cloned()
        .unwrap_or_else(|| {
            panic!(
                "{} missing: cargo build -p hypertk-demo --bin hypertk-pointer (or set HYPERTK_POINTER)",
                candidates[0].display()
            )
        })
}

/// Runs `hypertk-pointer` on `screen` with `steps`.
fn pointer(screen: &Screen, steps: &[&str]) -> Child {
    let width = screen.width().round().to_string();
    let height = screen.height().round().to_string();
    rig_command(pointer_program())
        .args(["--output", &screen.name(), "--extent", &width, &height])
        .args(steps)
        .spawn()
        .expect("hypertk-pointer")
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk -- --ignored"]
fn popup_opened_and_dismissed_by_clicks() {
    let _rig = rig_lock();
    let app = app("hypertk-rig-popup");
    let screen = first_screen(&app);
    let scale = screen.scale();
    let window = panel(&app, &screen, "hypertk-rig-popup");
    window.color().set(rgb(BACKGROUND));
    let frames = count_frames(&window);
    assert!(run_until(&app, Duration::from_secs(10), || window.mapped()
        && frames.get() > 0));

    let popup: Rc<RefCell<Option<PopupWindow>>> = Rc::default();
    let dismissed = Rc::new(Cell::new(false));
    {
        let popup = popup.clone();
        let dismissed = dismissed.clone();
        window
            .on_input(move |window, event| {
                let InputEvent::Motion(motion) = event else {
                    return;
                };
                if motion.action != MotionAction::Down || popup.borrow().is_some() {
                    return;
                }
                let opened = PopupWindow::new(
                    window,
                    PopupOptions {
                        anchor_rect: Rect::new(10.0, 10.0, 50.0, 20.0),
                        anchor: PopupEdge::BottomLeft,
                        gravity: PopupEdge::BottomRight,
                        size: Size::new(160.0, 90.0),
                        grab: true,
                        ..PopupOptions::default()
                    },
                )
                .expect("popup");
                opened.color().set(rgb(POPUP));
                let dismissed = dismissed.clone();
                opened
                    .dismissed()
                    .connect(move |_| dismissed.set(true))
                    .detach();
                *popup.borrow_mut() = Some(opened);
            })
            .detach();
    }

    // Click inside the panel, wait, click far outside.
    let mut child = pointer(
        &screen,
        &[
            "wait", "300", "move", "140", "90", "wait", "200", "click", "wait", "2500", "move",
            "900", "600", "wait", "200", "click", "wait", "1500",
        ],
    );
    assert!(
        run_until(&app, Duration::from_secs(10), || popup
            .borrow()
            .as_ref()
            .is_some_and(|p| p.mapped())),
        "the popup did not map"
    );
    let opened = popup.borrow().clone().expect("popup");
    // Anchor (10, 30), extending right and down.
    assert_eq!(opened.geometry(), Rect::new(10.0, 30.0, 160.0, 90.0));
    assert_eq!(opened.size(), Size::new(160.0, 90.0));
    assert_eq!(opened.parent().as_ref(), Some(window.window()));
    settle(&app, Duration::from_millis(400));
    let shot = Shot::take(&screen.name());
    let inside = shot.at(scale, 100.0 + 10.0 + 80.0, 50.0 + 30.0 + 45.0);
    assert!(close(inside, POPUP, 4), "the popup: {inside:?}");

    assert!(
        run_until(&app, Duration::from_secs(10), || dismissed.get()),
        "no popup_done after the click outside"
    );
    assert!(opened.is_closed());
    assert!(!window.is_closed());
    let status = child.wait().expect("hypertk-pointer");
    assert!(status.success(), "hypertk-pointer: {status}");
    window.close();
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk -- --ignored"]
fn session_lock_on_every_output() {
    let _rig = rig_lock();
    let app = app("hypertk-rig-lock");
    let screens = untracked(|| app.screens().list());
    assert!(screens.len() >= 2, "the rig has two outputs");
    let lock = SessionLock::lock(&app).expect("lock");
    let filled = Rc::new(Cell::new(0));
    {
        let filled = filled.clone();
        lock.per_screen(move |window| {
            window.color().set(rgb(LOCK));
            let rect = Rectangle::new();
            rect.width.set(40.0);
            rect.height.set(40.0);
            rect.color.set(rgb(RED));
            window.add(&rect);
            filled.set(filled.get() + 1);
        });
    }
    assert_eq!(filled.get(), screens.len());
    assert!(
        run_until(&app, Duration::from_secs(10), || lock.is_locked().get()
            && lock.windows().iter().all(|w| w.mapped())),
        "not locked"
    );
    assert_eq!(lock.windows().len(), screens.len());
    for window in lock.windows() {
        let screen = window.lock_screen();
        let geometry = screen.logical_geometry();
        assert_eq!(window.size(), geometry.size(), "{}", screen.name());
    }
    settle(&app, Duration::from_millis(500));
    for screen in &screens {
        let shot = Shot::take_saved(&screen.name(), "lock");
        let scale = screen.scale();
        // Away from the middle, where the compositor draws the cursor.
        let inside = shot.at(
            scale,
            f64::from(screen.width()) * 0.75,
            f64::from(screen.height()) * 0.75,
        );
        assert!(close(inside, LOCK, 4), "{}: {inside:?}", screen.name());
        let corner = shot.at(scale, 20.0, 20.0);
        assert!(close(corner, RED, 4), "{}: {corner:?}", screen.name());
    }

    lock.unlock();
    app.connection().roundtrip().expect("roundtrip");
    assert!(!lock.is_locked().get());
    assert!(lock.windows().is_empty());
    assert!(app.windows().is_empty());
    settle(&app, Duration::from_millis(500));
    let shot = Shot::take(&screens[0].name());
    let inside = shot.at(
        screens[0].scale(),
        f64::from(screens[0].width()) * 0.75,
        f64::from(screens[0].height()) * 0.75,
    );
    assert!(!close(inside, LOCK, 4), "still locked: {inside:?}");
}

/// The monitors of `hyperctl monitors -j`: (name, logical width, logical
/// height, scale).
fn hyperwm_monitors() -> Vec<(String, f64, f64, f64)> {
    let text = hyperctl(&["monitors", "-j"]);
    let value: serde_json::Value = serde_json::from_str(&text).expect("monitors JSON");
    value
        .as_array()
        .expect("an array")
        .iter()
        .map(|m| {
            let scale = m["scale"].as_f64().expect("scale");
            let transform = m["transform"].as_i64().unwrap_or(0);
            let (mut w, mut h) = (
                m["width"].as_f64().expect("width"),
                m["height"].as_f64().expect("height"),
            );
            if transform % 2 == 1 {
                std::mem::swap(&mut w, &mut h);
            }
            (
                m["name"].as_str().expect("name").to_owned(),
                (w / scale).round(),
                (h / scale).round(),
                scale,
            )
        })
        .collect()
}

fn our_screens(app: &App) -> Vec<(String, f64, f64, f64)> {
    untracked(|| {
        app.screens()
            .list()
            .iter()
            .map(|s| {
                (
                    s.name(),
                    f64::from(s.width()),
                    f64::from(s.height()),
                    s.scale(),
                )
            })
            .collect()
    })
}

fn same_screens(ours: &[(String, f64, f64, f64)], theirs: &[(String, f64, f64, f64)]) -> bool {
    let mut ours = ours.to_vec();
    let mut theirs = theirs.to_vec();
    ours.sort_by(|a, b| a.0.cmp(&b.0));
    theirs.sort_by(|a, b| a.0.cmp(&b.0));
    ours.len() == theirs.len()
        && ours.iter().zip(&theirs).all(|(a, b)| {
            a.0 == b.0
                && (a.1 - b.1).abs() <= 1.0
                && (a.2 - b.2).abs() <= 1.0
                && (a.3 - b.3).abs() < 1.0 / 120.0 + 1e-9
        })
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk -- --ignored"]
fn screens_follow_hyperwm() {
    let _rig = rig_lock();
    let app = app("hypertk-rig-screens");
    let theirs = hyperwm_monitors();
    let ours = our_screens(&app);
    assert!(
        same_screens(&ours, &theirs),
        "ours {ours:?}, HyperWM's {theirs:?}"
    );

    let added = Rc::new(RefCell::new(Vec::new()));
    let removed = Rc::new(RefCell::new(Vec::new()));
    let screens = app.screens();
    let _added = {
        let added = added.clone();
        screens
            .added
            .connect(move |s: &Screen| added.borrow_mut().push(s.name()))
    };
    let _removed = {
        let removed = removed.clone();
        screens
            .removed
            .connect(move |s: &Screen| removed.borrow_mut().push(s.name()))
    };
    let name = "HTK-HOTPLUG";
    hyperctl(&["output", "create", "headless", name]);
    assert!(
        run_until(&app, Duration::from_secs(10), || added
            .borrow()
            .iter()
            .any(|n| n == name)),
        "no screen {name}"
    );
    // HyperWM may still apply the new monitor's mode: compare once both
    // agree, within a bound.
    let agreed = run_until(&app, Duration::from_secs(5), || {
        same_screens(&our_screens(&app), &hyperwm_monitors())
    });
    assert!(
        agreed,
        "ours {:?}, HyperWM's {:?}",
        our_screens(&app),
        hyperwm_monitors()
    );
    let model = screens.model();
    assert_eq!(model.len(), our_screens(&app).len());

    hyperctl(&["output", "remove", name]);
    assert!(
        run_until(&app, Duration::from_secs(10), || removed
            .borrow()
            .iter()
            .any(|n| n == name)),
        "{name} not removed"
    );
    assert!(screens.by_name(name).is_none());
    assert!(same_screens(&our_screens(&app), &hyperwm_monitors()));
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk -- --ignored"]
fn toplevel_window_maps() {
    let _rig = rig_lock();
    let app = app("hypertk-rig-toplevel");
    let window = ToplevelWindow::new(
        &app,
        ToplevelOptions {
            title: "HyperTK test".into(),
            app_id: "org.example.hypertk-test".into(),
            size: Size::new(400.0, 300.0),
            ..ToplevelOptions::default()
        },
    )
    .expect("toplevel");
    window.color().set(rgb(GREEN));
    let frames = count_frames(&window);
    assert!(
        run_until(&app, Duration::from_secs(10), || window.mapped()
            && frames.get() > 0),
        "the toplevel did not map"
    );
    let size = window.size();
    assert!(size.width > 0.0 && size.height > 0.0, "{size:?}");
    let clients = hyperctl(&["clients", "-j"]);
    assert!(
        clients.contains("org.example.hypertk-test"),
        "HyperWM's clients: {clients}"
    );
    window.close();
    app.connection().roundtrip().expect("roundtrip");
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk -- --ignored"]
fn ipc_call_from_a_client() {
    let _rig = rig_lock();
    let app = app("hypertk-rig-ipc");
    let name = format!("hypertk-rig-ipc-{}", std::process::id());
    let server = IpcServer::bind(&name).expect("bind under XDG_RUNTIME_DIR");
    let handler = IpcHandler::new(&server, "test");
    let calls = Rc::new(Cell::new(0));
    {
        let calls = calls.clone();
        handler.function(
            "echo",
            &[("text", IpcType::String)],
            IpcType::String,
            move |args| {
                calls.set(calls.get() + 1);
                args.first().cloned().unwrap_or(IpcValue::Void)
            },
        );
    }
    let client = {
        let name = name.clone();
        std::thread::spawn(move || {
            let echoed = ipc::call(&name, "test", "echo", &["hello rig".to_owned()]);
            let shown = ipc::show(&name);
            (echoed, shown)
        })
    };
    assert!(run_until(&app, Duration::from_secs(10), || client.is_finished()));
    let (echoed, shown) = client.join().expect("client");
    assert_eq!(
        echoed.expect("io"),
        Ok(IpcValue::String("hello rig".into()))
    );
    assert_eq!(shown.expect("show"), server.targets());
    assert_eq!(calls.get(), 1);
    let path = server.path();
    assert!(path.exists());
    drop(handler);
    drop(server);
    assert!(!path.exists());
}
