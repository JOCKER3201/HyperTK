// HyperTK integration test, no upstream counterpart.
//
// The capture services against the rig's nested HyperWM (labwc headless
// with HyperWM in it, a private bus and runtime directory:
// `cargo xtask rig run --instance svc-wayland-capture -- cargo test -p
// hypertk-svc-wayland -- --ignored --test-threads=1`):
//
// - an `App` with a `ToplevelWindow` titled `capture-test` (a known
//   colour, a marker rectangle in its top-left quarter) appears in
//   `Toplevels` with the App's app id; it is activated through the service;
//   its identifier equals the `stableId` of its `hyperctl -j clients` entry;
// - a live capture of it (ext-image-copy-capture; dmabuf when the App's
//   device is the GPU, `wl_shm` on lavapipe) publishes frames of the
//   window's buffer size, shown by a `CaptureView` in a layer window and
//   checked by pixels in a grim screenshot; the same by HyperWM address
//   (hyperwm-toplevel-export);
// - a screenshot of the output equals grim's; the colour picker reads the
//   window's known colours;
// - the outputs' colour descriptions are present (sRGB, not HDR, on the
//   headless parent);
// - the window is closed through the service and leaves the list.
//
// Programs: `grim` (`$HYPERTK_RIG_GRIM` or `PATH`), `hyperctl`
// (`$HYPERTK_RIG_HYPERCTL` or `PATH`, the rig puts it there). Expected
// colours are the values the test sets.

use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

use hypertk::core::geom::{Color, Insets, Size};
use hypertk::scene::FillMode;
use hypertk::{
    Anchors, App, AppOptions, CaptureView, KeyboardInteractivity, Layer, LayerWindow,
    LayerWindowOptions, Rectangle, Screen, ToplevelOptions, ToplevelWindow, untracked,
};
use hypertk_svc_wayland::{
    Capture, CaptureBackend, CaptureEvent, CaptureSource, CaptureState, LiveOptions,
    NamedPrimaries, OutputColors, ScreenshotOptions, Toplevel, Toplevels, ToplevelsChange,
};

const APP_ID: &str = "org.example.svc-wayland-capture";
const TITLE: &str = "capture-test";
const KNOWN: [u8; 3] = [200, 60, 120];
const MARK: [u8; 3] = [30, 180, 220];
const LAYER: [u8; 3] = [10, 10, 10];

fn rgb(c: [u8; 3]) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], 255)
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

fn hyperctl_json(args: &[&str]) -> Json {
    let output = rig_command(program("hyperctl", "HYPERTK_RIG_HYPERCTL"))
        .args(args)
        .output()
        .expect("hyperctl");
    assert!(output.status.success(), "hyperctl {args:?} failed");
    let text = String::from_utf8(output.stdout).expect("utf-8");
    Json::parse(&text).unwrap_or_else(|| panic!("hyperctl {args:?}: not JSON: {text}"))
}

/// A minimal JSON value (hyperctl's output).
#[derive(Clone, Debug, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    fn parse(text: &str) -> Option<Json> {
        let bytes = text.as_bytes();
        let mut at = 0;
        let value = Json::value(bytes, &mut at)?;
        Some(value)
    }

    fn skip(b: &[u8], at: &mut usize) {
        while *at < b.len() && b[*at].is_ascii_whitespace() {
            *at += 1;
        }
    }

    fn value(b: &[u8], at: &mut usize) -> Option<Json> {
        Json::skip(b, at);
        match *b.get(*at)? {
            b'{' => {
                *at += 1;
                let mut fields = Vec::new();
                loop {
                    Json::skip(b, at);
                    if b.get(*at) == Some(&b'}') {
                        *at += 1;
                        return Some(Json::Object(fields));
                    }
                    let Json::String(key) = Json::value(b, at)? else {
                        return None;
                    };
                    Json::skip(b, at);
                    (b.get(*at) == Some(&b':')).then_some(())?;
                    *at += 1;
                    fields.push((key, Json::value(b, at)?));
                    Json::skip(b, at);
                    if b.get(*at) == Some(&b',') {
                        *at += 1;
                    }
                }
            }
            b'[' => {
                *at += 1;
                let mut items = Vec::new();
                loop {
                    Json::skip(b, at);
                    if b.get(*at) == Some(&b']') {
                        *at += 1;
                        return Some(Json::Array(items));
                    }
                    items.push(Json::value(b, at)?);
                    Json::skip(b, at);
                    if b.get(*at) == Some(&b',') {
                        *at += 1;
                    }
                }
            }
            b'"' => {
                *at += 1;
                let mut out = String::new();
                loop {
                    let c = *b.get(*at)?;
                    *at += 1;
                    match c {
                        b'"' => return Some(Json::String(out)),
                        b'\\' => {
                            let e = *b.get(*at)?;
                            *at += 1;
                            match e {
                                b'n' => out.push('\n'),
                                b't' => out.push('\t'),
                                b'u' => {
                                    let hex = std::str::from_utf8(b.get(*at..*at + 4)?).ok()?;
                                    *at += 4;
                                    out.push(char::from_u32(u32::from_str_radix(hex, 16).ok()?)?);
                                }
                                other => out.push(other as char),
                            }
                        }
                        _ => {
                            // Copy a UTF-8 sequence whole.
                            let start = *at - 1;
                            let mut end = *at;
                            while end < b.len() && (b[end] & 0xc0) == 0x80 {
                                end += 1;
                            }
                            out.push_str(std::str::from_utf8(&b[start..end]).ok()?);
                            *at = end;
                        }
                    }
                }
            }
            b't' => {
                *at += 4;
                Some(Json::Bool(true))
            }
            b'f' => {
                *at += 5;
                Some(Json::Bool(false))
            }
            b'n' => {
                *at += 4;
                Some(Json::Null)
            }
            _ => {
                let start = *at;
                while *at < b.len()
                    && matches!(b[*at], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
                {
                    *at += 1;
                }
                std::str::from_utf8(&b[start..*at])
                    .ok()?
                    .parse()
                    .ok()
                    .map(Json::Number)
            }
        }
    }

    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn str(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            Json::String(s) => Some(s),
            _ => None,
        }
    }

    fn num(&self, key: &str) -> Option<f64> {
        match self.get(key)? {
            Json::Number(n) => Some(*n),
            _ => None,
        }
    }

    fn pair(&self, key: &str) -> Option<(f64, f64)> {
        match self.get(key)? {
            Json::Array(items) => match items.as_slice() {
                [Json::Number(a), Json::Number(b)] => Some((*a, *b)),
                _ => None,
            },
            _ => None,
        }
    }

    fn items(&self) -> &[Json] {
        match self {
            Json::Array(items) => items,
            _ => &[],
        }
    }
}

/// An RGB screenshot of one output (`grim -t ppm -o NAME -`), kept under
/// `CARGO_TARGET_TMPDIR`.
struct Shot {
    width: usize,
    height: usize,
    rgb: Vec<u8>,
}

impl Shot {
    fn take(output: &str, tag: &str) -> Shot {
        let out = rig_command(program("grim", "HYPERTK_RIG_GRIM"))
            .args(["-t", "ppm", "-o", output, "-"])
            .output()
            .expect("grim");
        assert!(
            out.status.success(),
            "grim: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("svc-wayland-capture-rig");
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join(format!("{tag}-{output}.ppm")), &out.stdout);
        Shot::parse_ppm(&out.stdout)
    }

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
        assert_eq!(fields[0], "P6");
        assert_eq!(fields[3], "255");
        let width: usize = fields[1].parse().expect("width");
        let height: usize = fields[2].parse().expect("height");
        Shot {
            width,
            height,
            rgb: data[i..i + width * height * 3].to_vec(),
        }
    }

    /// The pixel at output-logical coordinates.
    fn at(&self, scale: f64, x: f64, y: f64) -> [u8; 3] {
        let px = ((x * scale).floor() as usize).min(self.width - 1);
        let py = ((y * scale).floor() as usize).min(self.height - 1);
        let i = (py * self.width + px) * 3;
        [self.rgb[i], self.rgb[i + 1], self.rgb[i + 2]]
    }
}

fn close_to(a: [u8; 3], b: [u8; 3], tolerance: i32) -> bool {
    a.iter()
        .zip(b)
        .all(|(x, y)| (i32::from(*x) - i32::from(y)).abs() <= tolerance)
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk-svc-wayland -- --ignored"]
fn capture_services_in_the_rig() {
    hypertk::core::log::init_for_tests();
    let app = App::new(AppOptions {
        app_id: APP_ID.into(),
        disable_accessibility: true,
        ..AppOptions::default()
    })
    .expect("app (inside the rig?)");
    let conn = app.connection();
    let globals = app.globals();
    let gpu =
        app.vulkan().info().render_node.is_some() || app.vulkan().info().primary_node.is_some();
    println!(
        "device: {} (dmabuf capture expected: {gpu})",
        app.vulkan().info().name
    );

    // The window to capture: KNOWN with MARK in its top-left quarter.
    let window = ToplevelWindow::new(
        &app,
        ToplevelOptions {
            title: TITLE.into(),
            app_id: APP_ID.into(),
            size: Size::new(400.0, 300.0),
            ..ToplevelOptions::default()
        },
    )
    .expect("toplevel");
    window.color().set(rgb(KNOWN));
    let mark = Rectangle::new();
    mark.color.set(rgb(MARK));
    {
        let content = window.content_item();
        let c = content.clone();
        mark.width.bind(move || c.width.get() / 2.0);
        let c = content.clone();
        mark.height.bind(move || c.height.get() / 2.0);
    }
    window.add(&mark);
    let close_requested = Rc::new(Cell::new(false));
    let flag = close_requested.clone();
    let _close = window.close_requested().connect(move |_| flag.set(true));
    assert!(
        run_until(&app, Duration::from_secs(10), || window.mapped()),
        "the toplevel did not map"
    );
    settle(&app, Duration::from_millis(500));

    // It appears in Toplevels.
    let toplevels = Toplevels::new(&conn, &globals).expect("toplevels");
    assert!(
        toplevels.has_ext_list(),
        "HyperWM offers ext-foreign-toplevel-list"
    );
    let changes: Rc<RefCell<Vec<ToplevelsChange>>> = Rc::default();
    let sink = changes.clone();
    let _changes = toplevels.subscribe(move |c| sink.borrow_mut().push(c.clone()));
    let find = || -> Option<Toplevel> { toplevels.list().into_iter().find(|t| t.title() == TITLE) };
    assert!(
        run_until(&app, Duration::from_secs(10), || find()
            .is_some_and(|t| t.identifier().is_some())),
        "the window did not appear with an identifier: {:?}",
        toplevels.list()
    );
    let toplevel = find().expect("found");
    assert_eq!(toplevel.app_id(), APP_ID);
    let seat = app.seat().wl_seat().expect("a seat");
    toplevel.activate(&seat);
    assert!(
        run_until(&app, Duration::from_secs(10), || toplevel.state().activated),
        "not activated: {:?}",
        toplevel.state()
    );
    assert_eq!(toplevels.active(), Some(toplevel.clone()));

    // The identifier is HyperWM's stableId.
    let clients = hyperctl_json(&["clients", "-j"]);
    let client = clients
        .items()
        .iter()
        .find(|c| c.str("title") == Some(TITLE))
        .expect("the window in hyperctl clients");
    assert_eq!(toplevel.identifier().as_deref(), client.str("stableId"));
    let address = u64::from_str_radix(
        client
            .str("address")
            .expect("address")
            .trim_start_matches("0x"),
        16,
    )
    .expect("hex address");
    let (at, size) = (
        client.pair("at").expect("at"),
        client.pair("size").expect("size"),
    );
    let monitor_id = client.num("monitor").expect("monitor");
    let monitors = hyperctl_json(&["monitors", "-j"]);
    let monitor = monitors
        .items()
        .iter()
        .find(|m| m.num("id") == Some(monitor_id))
        .expect("the window's monitor");
    let monitor_name = monitor.str("name").expect("name").to_owned();
    let scale = monitor.num("scale").expect("scale");
    let (mx, my) = (monitor.num("x").expect("x"), monitor.num("y").expect("y"));
    let screen: Screen = untracked(|| app.screens().by_name(&monitor_name)).expect("the screen");
    let output = screen
        .wl_output()
        .and_then(|o| o.proxy())
        .expect("wl_output");
    assert!(
        toplevel.outputs().contains(&output),
        "the toplevel is on {monitor_name}"
    );

    // A live capture shown by a CaptureView in a layer window.
    let capture = Capture::new(&conn, &globals, app.renderer(), &app.vulkan()).expect("capture");
    println!("capture backends: {:?}", capture.backends());
    let live = capture
        .live(
            CaptureSource::Toplevel(toplevel.clone()),
            LiveOptions {
                paint_cursor: false,
                live: true,
            },
        )
        .expect("live capture");
    let frames: Rc<RefCell<Vec<(u32, u32)>>> = Rc::default();
    let sink = frames.clone();
    let _frames = live.subscribe(move |e| {
        if let CaptureEvent::Frame { width, height } = e {
            sink.borrow_mut().push((*width, *height));
        }
    });
    let layer = LayerWindow::new(
        &app,
        LayerWindowOptions {
            layer: Layer::Overlay,
            anchors: Anchors::TOP | Anchors::LEFT,
            size: Size::new(160.0, 100.0),
            margins: Insets {
                left: 10.0,
                top: 10.0,
                right: 0.0,
                bottom: 0.0,
            },
            keyboard: KeyboardInteractivity::None,
            namespace: "svc-wayland-capture".into(),
            output: Some(monitor_name.clone()),
            ..LayerWindowOptions::default()
        },
    )
    .expect("layer window");
    layer.color().set(rgb(LAYER));
    let view = CaptureView::new();
    view.width.set(160.0);
    view.height.set(100.0);
    view.fill_mode.set(FillMode::Stretch);
    view.source.set(Some(live.texture()));
    layer.add(&view);
    assert!(
        run_until(&app, Duration::from_secs(15), || frames.borrow().len() >= 3),
        "frames: {:?}, state {:?}",
        frames.borrow(),
        live.state()
    );
    assert_eq!(live.backend(), Some(CaptureBackend::ExtImageCopyCapture));
    assert_eq!(live.state(), CaptureState::Running);
    let buffer = {
        let s = window.size();
        let ws = window.scale();
        (
            (f64::from(s.width) * ws).round() as u32,
            (f64::from(s.height) * ws).round() as u32,
        )
    };
    assert_eq!(
        *frames.borrow().last().expect("a frame"),
        buffer,
        "the window's buffer size"
    );
    assert_eq!(live.source_size(), Some(buffer));
    assert!(view.has_content.get());
    settle(&app, Duration::from_millis(500));

    // The thumbnail in a screenshot: MARK top-left, KNOWN bottom-right
    // (the window under the layer is MARK there).
    let shot = Shot::take(&monitor_name, "thumbnail");
    let top_left = shot.at(scale, 10.0 + 40.0, 10.0 + 25.0);
    let bottom_right = shot.at(scale, 10.0 + 120.0, 10.0 + 75.0);
    assert!(
        close_to(top_left, MARK, 3),
        "thumbnail top-left {top_left:?}"
    );
    assert!(
        close_to(bottom_right, KNOWN, 3),
        "thumbnail bottom-right {bottom_right:?}"
    );

    // By HyperWM address (hyperwm-toplevel-export).
    let by_address = capture
        .live(
            CaptureSource::HyperwmWindow(address),
            LiveOptions::default(),
        )
        .expect("capture by address");
    let texture = by_address.texture();
    let demand = texture.demand();
    assert!(
        run_until(&app, Duration::from_secs(10), || texture.frame().is_some()),
        "no frame by address: {:?}",
        by_address.state()
    );
    assert_eq!(
        by_address.backend(),
        Some(CaptureBackend::HyperwmToplevelExport)
    );
    assert_eq!(texture.frame().expect("frame").size, buffer);
    drop(demand);
    drop(by_address);

    // A screenshot of the output equals grim's.
    let ours = app
        .event_loop()
        .block_on(capture.screenshot(
            CaptureSource::Output(output.clone()),
            None,
            ScreenshotOptions::default(),
        ))
        .expect("loop")
        .expect("screenshot");
    let grim = Shot::take(&monitor_name, "output");
    assert_eq!(
        (ours.pixmap.width as usize, ours.pixmap.height as usize),
        (grim.width, grim.height)
    );
    let mut differing = 0usize;
    for (a, b) in ours
        .pixmap
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .zip(grim.rgb.as_chunks::<3>().0)
    {
        if !close_to([a[0], a[1], a[2]], *b, 1) {
            differing += 1;
        }
    }
    assert_eq!(differing, 0, "pixels differing from grim's screenshot");
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("svc-wayland-capture-rig");
    ours.save_png(&dir.join("output.png")).expect("save");

    // The colour picker reads the window's colours (output-local logical).
    let local = |fx: f64, fy: f64| {
        (
            (at.0 + size.0 * fx - mx).round() as i32,
            (at.1 + size.1 * fy - my).round() as i32,
        )
    };
    for (point, expected) in [(local(0.75, 0.75), KNOWN), (local(0.3, 0.3), MARK)] {
        let color = app
            .event_loop()
            .block_on(capture.pick_color(&output, point.0, point.1))
            .expect("loop")
            .expect("pick");
        let got = [
            (color.r * 255.0).round() as u8,
            (color.g * 255.0).round() as u8,
            (color.b * 255.0).round() as u8,
        ];
        assert!(
            close_to(got, expected, 1),
            "picked {got:?} at {point:?}, expected {expected:?}"
        );
        assert_eq!(color.a, 1.0);
    }

    // The outputs' colour descriptions.
    let colors = OutputColors::new(&conn, &globals).expect("color manager");
    let watches: Vec<_> = untracked(|| app.screens().list())
        .iter()
        .filter_map(|s| s.wl_output().and_then(|o| o.proxy()))
        .map(|o| colors.watch(&o).expect("watch"))
        .collect();
    assert!(!watches.is_empty());
    assert!(
        run_until(&app, Duration::from_secs(10), || watches
            .iter()
            .all(|w| w.description().is_some())),
        "descriptions: {watches:?}"
    );
    for watch in &watches {
        let description = watch.description().expect("description");
        println!("{:?}: {description:?}", watch.output());
        assert!(!description.is_hdr());
        assert!(matches!(
            description.named_primaries,
            None | Some(NamedPrimaries::Srgb)
        ));
        let primaries = description.primaries.expect("primaries");
        assert!((primaries.red.0 - 0.64).abs() < 0.001 && (primaries.red.1 - 0.33).abs() < 0.001);
        assert!((primaries.white.0 - 0.3127).abs() < 0.001);
    }

    // Closed through the service.
    drop(view);
    drop(layer);
    drop(live);
    toplevel.close();
    assert!(
        run_until(&app, Duration::from_secs(10), || close_requested.get()),
        "no close request"
    );
    window.close();
    assert!(
        run_until(&app, Duration::from_secs(10), || toplevel.is_closed()),
        "the toplevel did not close"
    );
    assert!(
        changes
            .borrow()
            .contains(&ToplevelsChange::Removed(toplevel.clone()))
    );
    assert!(find().is_none());
}
