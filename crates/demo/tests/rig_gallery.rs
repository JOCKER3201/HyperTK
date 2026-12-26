// HyperTK integration test, no upstream counterpart.
//
// The gallery (`hypertk-gallery`) end to end in the test rig: labwc
// headless with Hyprland nested in it, a private bus, runtime directory
// and HOME, two outputs (by default HTK-1 at 1280×720, scale 1, and HTK-2
// at 1920×1080, scale 1.5). The tests run inside the rig:
//
// ```text
// HYPERTK_RIG_HYPRLAND=/path/to/Hyprland cargo xtask rig run -- \
//   cargo test --offline -p hypertk-demo --test rig_gallery -- --ignored
// ```
//
// (add `VK_DRIVER_FILES=<lavapipe's ICD>` in front to run the gallery on
// Mesa's software device). Each test starts the gallery with only the
// rig's variables, drives it with the rig's virtual pointer
// (`hypertk-pointer`) and keyboard (`hypertk-keyboard`) and `hyprctl`,
// and checks screenshots (`grim`) at known places against the design's
// colours, plus the gallery's log. Expected values: the gallery's layout
// constants (its design, `src/bin/hypertk-gallery/gallery.rs`), Material
// 3's baseline scheme for the seed `#6750A4` (the dark values the QML
// shell's `Core/js/baseline.js` lists), Android's constants and formulas
// (64 dp per wheel notch, the spline fling distance), the step response
// of a damped spring, and the fixture icons' colours the tests write.
//
// Screenshots and logs stay in `CARGO_TARGET_TMPDIR/rig-gallery/`.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The tests share the compositor: one at a time.
static RIG: Mutex<()> = Mutex::new(());

fn rig_lock() -> MutexGuard<'static, ()> {
    RIG.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

// The gallery's design (gallery.rs).
/// The window's top-left corner on its output (logical px).
const ORIGIN: (f64, f64) = (40.0, 40.0);
const ROW_HEIGHT: f64 = 48.0;
/// The window-y of row 0's icon centre at content_y 0: panel (96) + list
/// (8) + icon offset (8) + half the icon (16).
const ICON_CENTER_Y0: f64 = 128.0;
/// The window-x of the icons' centres: panel (24) + list (8) + icon (8) +
/// half the icon (16).
const ICON_CENTER_X: f64 = 56.0;
/// The list viewport's window-y range.
const LIST_TOP: f64 = 104.0;
const LIST_BOTTOM: f64 = 568.0;
const BALL_FROM: f64 = 8.0;
const BALL_TO: f64 = 400.0;
const BALL_STIFFNESS: f64 = 50.0;
const BALL_DAMPING: f64 = 0.5;
const BAR_FROM: f64 = 16.0;
const BAR_TO: f64 = 528.0;
const BAR_DURATION_MS: f64 = 2000.0;

// Material 3's baseline scheme, dark (seed #6750A4).
const BACKGROUND: [u8; 3] = [0x14, 0x12, 0x18];
const SURFACE_CONTAINER: [u8; 3] = [0x21, 0x1f, 0x24];
const SURFACE_CONTAINER_LOW: [u8; 3] = [0x1d, 0x1b, 0x20];
const SURFACE_CONTAINER_HIGH: [u8; 3] = [0x2b, 0x29, 0x2f];
const SURFACE_CONTAINER_HIGHEST: [u8; 3] = [0x36, 0x34, 0x3a];
const PRIMARY: [u8; 3] = [0xcf, 0xbd, 0xfe];
const SECONDARY: [u8; 3] = [0xcb, 0xc2, 0xdb];
const TERTIARY: [u8; 3] = [0xef, 0xb8, 0xc8];
const PRIMARY_CONTAINER: [u8; 3] = [0x4d, 0x3d, 0x75];
const SECONDARY_CONTAINER: [u8; 3] = [0x4a, 0x44, 0x58];
/// The seed image's colours.
const SEED: [u8; 3] = [0x67, 0x50, 0xa4];
const SEED_FRAME: [u8; 3] = [0x7f, 0x7f, 0x7f];

// The fixture applications the tests install in the rig's HOME.
const FIXTURES: usize = 60;
const ICON_PNG: [u8; 3] = [0xff, 0x88, 0x00];
const ICON_SVG: [u8; 3] = [0x00, 0xa0, 0xf0];

const TOLERANCE: i32 = 4;

/// Where screenshots and logs go.
fn out_dir() -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("rig-gallery");
    fs::create_dir_all(&dir).expect("output directory");
    dir
}

/// A program from `var` or `PATH`.
fn program(name: &str, var: &str) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(var).filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(path));
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// A child with only the rig's client variables.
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
    command.stdin(Stdio::null());
    command
}

fn require_rig() {
    for key in [
        "WAYLAND_DISPLAY",
        "XDG_RUNTIME_DIR",
        "HYPRLAND_INSTANCE_SIGNATURE",
    ] {
        assert!(
            std::env::var_os(key).is_some(),
            "{key} is not set: run inside the rig (cargo xtask rig run -- cargo test ...)"
        );
    }
}

fn hyprctl(args: &[&str]) -> String {
    let hyprctl = program("hyprctl", "HYPERTK_RIG_HYPRCTL").expect("hyprctl in PATH");
    let output = rig_command(hyprctl).args(args).output().expect("hyprctl");
    assert!(
        output.status.success(),
        "hyprctl {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("utf-8")
}

/// An output of the compositor.
#[derive(Clone, Debug)]
struct Output {
    name: String,
    width: u32,
    height: u32,
    scale: f64,
    focused: bool,
    active_workspace: u32,
}

impl Output {
    fn logical(&self) -> (f64, f64) {
        (
            f64::from(self.width) / self.scale,
            f64::from(self.height) / self.scale,
        )
    }
}

fn outputs() -> Vec<Output> {
    let value: serde_json::Value =
        serde_json::from_str(&hyprctl(&["monitors", "-j"])).expect("monitors JSON");
    let mut outputs: Vec<Output> = value
        .as_array()
        .expect("an array")
        .iter()
        .map(|m| Output {
            name: m["name"].as_str().expect("name").to_owned(),
            width: m["width"].as_u64().expect("width") as u32,
            height: m["height"].as_u64().expect("height") as u32,
            scale: m["scale"].as_f64().expect("scale"),
            focused: m["focused"].as_bool().unwrap_or(false),
            active_workspace: m["activeWorkspace"]["id"].as_u64().unwrap_or(0) as u32,
        })
        .collect();
    outputs.sort_by(|a, b| a.name.cmp(&b.name));
    outputs
}

/// The output at scale 1 and the one with a fractional scale.
fn output_with_scale(fractional: bool) -> Output {
    outputs()
        .into_iter()
        .find(|o| (o.scale.fract() != 0.0) == fractional)
        .unwrap_or_else(|| panic!("the rig has no output with fractional scale {fractional}"))
}

/// An RGB screenshot of one output.
struct Shot {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
    scale: f64,
    tag: String,
}

impl Shot {
    /// `grim -o NAME FILE`, kept under `rig-gallery/TAG.png`.
    fn take(output: &Output, tag: &str) -> Shot {
        let path = out_dir().join(format!("{tag}.png"));
        let grim = program("grim", "HYPERTK_RIG_GRIM").expect("grim in PATH");
        let status = rig_command(grim)
            .args(["-o", &output.name])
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
        let rgb = buffer[..info.buffer_size()]
            .chunks(channels)
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect();
        assert_eq!((info.width, info.height), (output.width, output.height));
        Shot {
            width: info.width,
            height: info.height,
            rgb,
            scale: output.scale,
            tag: tag.to_owned(),
        }
    }

    fn pixel(&self, x: u32, y: u32) -> [u8; 3] {
        let x = x.min(self.width - 1);
        let y = y.min(self.height - 1);
        let i = ((y * self.width + x) * 3) as usize;
        [self.rgb[i], self.rgb[i + 1], self.rgb[i + 2]]
    }

    /// The pixel at window-logical coordinates of the gallery.
    fn at(&self, x: f64, y: f64) -> [u8; 3] {
        let px = ((ORIGIN.0 + x) * self.scale).floor() as u32;
        let py = ((ORIGIN.1 + y) * self.scale).floor() as u32;
        self.pixel(px, py)
    }

    /// The pixel at output-logical coordinates.
    fn at_output(&self, x: f64, y: f64) -> [u8; 3] {
        self.pixel(
            (x * self.scale).floor() as u32,
            (y * self.scale).floor() as u32,
        )
    }

    fn expect(&self, what: &str, x: f64, y: f64, expected: [u8; 3]) {
        let got = self.at(x, y);
        assert!(
            close(got, expected, TOLERANCE),
            "{}: {what} at window ({x}, {y}): got {got:?}, expected {expected:?} ± {TOLERANCE}",
            self.tag
        );
    }

    /// Device pixels in a window-logical box for which `test` holds.
    fn count(&self, x0: f64, y0: f64, x1: f64, y1: f64, test: impl Fn([u8; 3]) -> bool) -> usize {
        let px = |v: f64, o: f64| ((o + v) * self.scale).round() as u32;
        let mut n = 0;
        for y in px(y0, ORIGIN.1)..px(y1, ORIGIN.1) {
            for x in px(x0, ORIGIN.0)..px(x1, ORIGIN.0) {
                if test(self.pixel(x, y)) {
                    n += 1;
                }
            }
        }
        n
    }

    /// The largest difference of a channel between neighbouring device
    /// pixels in a window-logical box.
    fn max_step(&self, x0: f64, y0: f64, x1: f64, y1: f64) -> i32 {
        let px = |v: f64, o: f64| ((o + v) * self.scale).round() as u32;
        let mut max = 0;
        for y in px(y0, ORIGIN.1)..px(y1, ORIGIN.1) {
            for x in px(x0, ORIGIN.0)..px(x1, ORIGIN.0) {
                let p = self.pixel(x, y);
                for q in [self.pixel(x + 1, y), self.pixel(x, y + 1)] {
                    for c in 0..3 {
                        max = max.max((i32::from(p[c]) - i32::from(q[c])).abs());
                    }
                }
            }
        }
        max
    }

    /// The window-logical length of the run of `color` pixels along the
    /// row at window-y `y`, from window-x `x0` rightwards.
    fn run_length(&self, x0: f64, y: f64, color: [u8; 3]) -> f64 {
        let py = ((ORIGIN.1 + y) * self.scale).floor() as u32;
        let start = ((ORIGIN.0 + x0) * self.scale).round() as u32;
        let mut x = start;
        while x < self.width && close(self.pixel(x, py), color, 24) {
            x += 1;
        }
        f64::from(x - start) / self.scale
    }
}

fn close(a: [u8; 3], b: [u8; 3], tolerance: i32) -> bool {
    a.iter()
        .zip(b)
        .all(|(x, y)| (i32::from(*x) - i32::from(y)).abs() <= tolerance)
}

/// Writes the fixture applications and their icons into the rig's HOME:
/// `FIXTURES` entries "000 HyperTK Fixture NN", even ones with a 48×48
/// PNG icon (orange), odd ones with an SVG icon (blue), both in hicolor.
fn install_fixtures() {
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .expect("XDG_DATA_HOME or HOME");
    let applications = data_home.join("applications");
    let png_dir = data_home.join("icons/hicolor/48x48/apps");
    let svg_dir = data_home.join("icons/hicolor/scalable/apps");
    for dir in [&applications, &png_dir, &svg_dir] {
        fs::create_dir_all(dir).expect("fixture directory");
    }
    let file = fs::File::create(png_dir.join("hypertk-fixture-png.png")).expect("icon file");
    let mut encoder = png::Encoder::new(io::BufWriter::new(file), 48, 48);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("png header");
    let pixels: Vec<u8> = (0..48 * 48)
        .flat_map(|_| [ICON_PNG[0], ICON_PNG[1], ICON_PNG[2], 255])
        .collect();
    writer.write_image_data(&pixels).expect("png data");
    writer.finish().expect("png end");
    fs::write(
        svg_dir.join("hypertk-fixture-svg.svg"),
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"48\" height=\"48\" \
             viewBox=\"0 0 48 48\"><rect width=\"48\" height=\"48\" \
             fill=\"#{:02x}{:02x}{:02x}\"/></svg>\n",
            ICON_SVG[0], ICON_SVG[1], ICON_SVG[2]
        ),
    )
    .expect("svg icon");
    for n in 0..FIXTURES {
        let icon = if n.is_multiple_of(2) {
            "hypertk-fixture-png"
        } else {
            "hypertk-fixture-svg"
        };
        fs::write(
            applications.join(format!("org.hypertk.Fixture{n:02}.desktop")),
            format!(
                "[Desktop Entry]\nType=Application\nName=000 HyperTK Fixture {n:02}\n\
                 Exec=true\nIcon={icon}\n"
            ),
        )
        .expect("desktop entry");
    }
}

/// A running gallery with its log file.
struct Gallery {
    child: Child,
    log: PathBuf,
}

impl Gallery {
    fn start(name: &str, args: &[&str]) -> Gallery {
        let log = out_dir().join(format!("{name}.log"));
        let file = fs::File::create(&log).expect("gallery log");
        let child = rig_command(env!("CARGO_BIN_EXE_hypertk-gallery"))
            .args(args)
            .env("HYPERTK_LOG", "hypertk_gallery=debug,info")
            .stdout(file.try_clone().expect("log"))
            .stderr(file)
            .spawn()
            .expect("starting hypertk-gallery");
        Gallery { child, log }
    }

    /// The gallery on `output`, waited for until its list is filled and
    /// the compositor has its first frames.
    fn show(name: &str, output: &Output, extra: &[&str]) -> Gallery {
        let mut args = vec!["--output", output.name.as_str(), "--seconds", "90"];
        args.extend_from_slice(extra);
        let mut gallery = Gallery::start(name, &args);
        gallery.wait_for("the first frame", |log| log.contains("configured: "));
        gallery.wait_for("the application list", |log| {
            log.contains("first Some(\"000 HyperTK Fixture 00\")")
        });
        gallery.wait_for("the workspace indicator", |log| {
            log.contains("workspace: active ")
        });
        // Icons load asynchronously; let the frames reach the screen.
        std::thread::sleep(Duration::from_millis(800));
        gallery
    }

    fn log_text(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// Waits until `ready(log)` holds; panics with the log after 20 s or
    /// when the gallery exits.
    fn wait_for(&mut self, what: &str, ready: impl Fn(&str) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let log = self.log_text();
            if ready(&log) {
                return;
            }
            if let Ok(Some(status)) = self.child.try_wait() {
                panic!("the gallery exited ({status}) before {what}:\n{log}");
            }
            assert!(Instant::now() < deadline, "no {what} within 20 s:\n{log}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Waits for the process to end (within 20 s).
    fn wait_exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(status) = self.child.try_wait().expect("gallery status") {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "the gallery did not exit:\n{}",
                self.log_text()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The values of `key=` in the log lines containing `marker`.
    fn values(&self, marker: &str, key: &str) -> Vec<f64> {
        self.log_text()
            .lines()
            .filter(|l| l.contains(marker))
            .filter_map(|l| value_of(l, key))
            .collect()
    }
}

impl Drop for Gallery {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The number after `key=` in `line`.
fn value_of(line: &str, key: &str) -> Option<f64> {
    let rest = &line[line.find(&format!("{key}="))? + key.len() + 1..];
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// Runs a helper to its end (within 30 s) and checks its status.
fn run_helper(mut command: Command, what: &str) {
    let mut child = command.spawn().unwrap_or_else(|e| panic!("{what}: {e}"));
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(status) = child.try_wait().expect("helper status") {
            assert!(status.success(), "{what}: {status}");
            return;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{what} did not finish");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `hypertk-pointer` on `output` with `steps` (output-logical positions).
/// The pointer enters first (Hyprland sends the enter on a motion), so
/// every script starts with a wait and a move.
fn pointer(output: &Output, steps: &[String]) {
    let (w, h) = output.logical();
    let mut command = rig_command(env!("CARGO_BIN_EXE_hypertk-pointer"));
    command
        .args(["--output", &output.name])
        .args(["--extent", &w.round().to_string(), &h.round().to_string()])
        .args(steps);
    run_helper(command, "hypertk-pointer");
}

/// A pointer script: `wait 300`, a move next to the first position, then
/// `steps`.
fn script(first: (f64, f64), steps: &[&str]) -> Vec<String> {
    let mut all = vec![
        "wait".to_owned(),
        "300".to_owned(),
        "move".to_owned(),
        (first.0 + 6.0).round().to_string(),
        (first.1 + 4.0).round().to_string(),
        "move".to_owned(),
        first.0.round().to_string(),
        first.1.round().to_string(),
        "wait".to_owned(),
        "150".to_owned(),
    ];
    all.extend(steps.iter().map(|s| (*s).to_owned()));
    all
}

/// Clicks at window-logical `(x, y)` of the gallery, then parks the
/// pointer at `park` (output-logical) so the cursor stays out of the
/// screenshots.
fn click_window(output: &Output, x: f64, y: f64, park: (f64, f64)) {
    let at = (ORIGIN.0 + x, ORIGIN.1 + y);
    let (px, py) = (park.0.round().to_string(), park.1.round().to_string());
    pointer(
        output,
        &script(
            at,
            &["click", "wait", "200", "move", &px, &py, "wait", "100"],
        ),
    );
}

/// Somewhere outside the gallery's window on the output.
fn park(output: &Output) -> (f64, f64) {
    let (w, h) = output.logical();
    (w - 30.0, h - 20.0)
}

/// `hypertk-keyboard` with `args`.
fn keyboard(args: &[&str]) {
    let mut command = rig_command(env!("CARGO_BIN_EXE_hypertk-keyboard"));
    command.args(args);
    run_helper(command, "hypertk-keyboard");
}

/// Moves the pointer off the gallery (the compositor draws the cursor).
fn park_pointer(output: &Output) {
    let at = park(output);
    pointer(output, &script(at, &["wait", "100"]));
}

/// The colour of row `index`'s fixture icon.
fn fixture_icon(index: usize) -> [u8; 3] {
    if index.is_multiple_of(2) {
        ICON_PNG
    } else {
        ICON_SVG
    }
}

/// Checks the icons of the fully visible fixture rows at `content_y`.
fn check_icons(shot: &Shot, content_y: f64) -> usize {
    let mut checked = 0;
    for index in 0..FIXTURES {
        let y = ICON_CENTER_Y0 + ROW_HEIGHT * index as f64 - content_y;
        if y - 16.0 < LIST_TOP || y + 16.0 > LIST_BOTTOM {
            continue;
        }
        shot.expect(
            &format!("the icon of fixture row {index}"),
            ICON_CENTER_X,
            y,
            fixture_icon(index),
        );
        checked += 1;
    }
    checked
}

/// The scheme's colours at their places in the gallery (both scales).
fn check_scheme(shot: &Shot) {
    shot.expect("the window background", 920.0, 580.0, BACKGROUND);
    shot.expect("the list panel", 380.0, 300.0, SURFACE_CONTAINER);
    shot.expect("the text field", 926.0, 120.0, SURFACE_CONTAINER_HIGH);
    shot.expect("the spring track", 900.0, 344.0, SURFACE_CONTAINER_LOW);
    shot.expect("the seed image", 440.0, 196.0, SEED);
    shot.expect("the seed image's frame", 411.0, 167.0, SEED_FRAME);
    for (i, (name, color)) in [
        ("primary", PRIMARY),
        ("secondary", SECONDARY),
        ("tertiary", TERTIARY),
        ("primaryContainer", PRIMARY_CONTAINER),
        ("secondaryContainer", SECONDARY_CONTAINER),
    ]
    .into_iter()
    .enumerate()
    {
        shot.expect(
            &format!("the {name} swatch"),
            512.0 + 56.0 * i as f64,
            196.0,
            color,
        );
    }
    shot.expect("the Open popup button", 420.0, 270.0, PRIMARY);
    shot.expect("the Animate button", 596.0, 270.0, SECONDARY_CONTAINER);
    // Title ink (onSurface #e6e0e9 on the background).
    let ink = shot.count(24.0, 14.0, 384.0, 44.0, |p| p.iter().all(|c| *c > 150));
    assert!(ink > 80, "{}: {ink} ink pixels in the title", shot.tag);
}

/// The workspace cell `n`'s colour place (left of its number).
fn workspace_cell(n: u32) -> (f64, f64) {
    (24.0 + f64::from(n - 1) * 36.0 + 4.0, 66.0)
}

#[test]
#[ignore = "needs the rig: HYPERTK_RIG_HYPRLAND=<Hyprland> cargo xtask rig run -- cargo test -p hypertk-demo --test rig_gallery -- --ignored"]
fn colour_scheme_from_the_seed_image() {
    let _rig = rig_lock();
    require_rig();
    install_fixtures();
    let output = output_with_scale(false);
    let gallery = Gallery::show("scheme", &output, &[]);
    park_pointer(&output);
    let log = gallery.log_text();
    assert!(
        log.contains("scheme: source #6750a4, background #141218, surfaceContainer #211f24, primary #cfbdfe, primaryContainer #4d3d75"),
        "{log}"
    );
    let shot = Shot::take(&output, "scheme");
    check_scheme(&shot);
}

#[test]
#[ignore = "needs the rig: HYPERTK_RIG_HYPRLAND=<Hyprland> cargo xtask rig run -- cargo test -p hypertk-demo --test rig_gallery -- --ignored"]
fn application_list_with_icons_scrolls_and_flings() {
    let _rig = rig_lock();
    require_rig();
    install_fixtures();
    let output = output_with_scale(false);
    let mut gallery = Gallery::show("list", &output, &[]);
    park_pointer(&output);
    let rows = gallery
        .log_text()
        .lines()
        .rev()
        .filter_map(|l| {
            let rest = &l[l.find("apps: ")? + 6..];
            rest.split_whitespace().next()?.parse::<usize>().ok()
        })
        .next()
        .expect("the application count");
    assert!(rows >= FIXTURES, "{rows} rows");
    let shot = Shot::take(&output, "list-top");
    assert_eq!(check_icons(&shot, 0.0), 9, "fully visible rows at the top");
    // The first row's name.
    let ink = shot.count(84.0, 104.0, 370.0, 152.0, |p| p.iter().all(|c| *c > 150));
    assert!(ink > 60, "{ink} ink pixels in the first row's name");

    // One wheel notch: Android's 64 dp (dp = 1 logical px here), smoothly.
    let list_at = (ORIGIN.0 + 200.0, ORIGIN.1 + 300.0);
    let (px, py) = park(&output);
    let (px, py) = (px.round().to_string(), py.round().to_string());
    pointer(
        &output,
        &script(list_at, &["scroll", "1", "wait", "600", "move", &px, &py]),
    );
    gallery.wait_for("the end of the wheel scroll", |log| {
        log.contains("list: settled at content_y=64.0")
    });
    let steps = gallery.values("list: content_y=", "content_y");
    assert!(
        steps.iter().filter(|y| **y > 0.5 && **y < 63.5).count() >= 3,
        "the wheel scroll is animated: {steps:?}"
    );
    std::thread::sleep(Duration::from_millis(300));
    let shot = Shot::take(&output, "list-wheel");
    assert!(check_icons(&shot, 64.0) >= 8);

    // A fling: 200 px upwards in 64 ms (3125 px/s).
    let before = gallery.log_text().len();
    let (x, y0, y1) = (ORIGIN.0 + 200.0, ORIGIN.1 + 500.0, ORIGIN.1 + 300.0);
    let drag = [
        "drag".to_owned(),
        x.to_string(),
        y0.to_string(),
        x.to_string(),
        y1.to_string(),
        "64".to_owned(),
        "wait".to_owned(),
        "100".to_owned(),
        "move".to_owned(),
        px.clone(),
        py.clone(),
    ];
    let mut steps = script((x, y0), &[]);
    steps.extend(drag);
    pointer(&output, &steps);
    gallery.wait_for("the fling's end", |log| {
        log[before.min(log.len())..].contains("list: settled at content_y=")
    });
    let tail = gallery.log_text()[before..].to_owned();
    let started = tail
        .lines()
        .find(|l| l.contains("list: flick started"))
        .and_then(|l| value_of(l, "content_y"))
        .expect("a fling started");
    let settled = tail
        .lines()
        .find(|l| l.contains("list: settled at"))
        .and_then(|l| value_of(l, "content_y"))
        .expect("the fling settled");
    // Android's spline fling (OverScroller.getSplineFlingDistance) for
    // 3125 px/s at 160 dpi: friction 0.015 (ViewConfiguration's
    // SCROLL_FRICTION), physical coefficient 9.80665 · 39.37 · 160 · 0.84,
    // inflexion 0.35, deceleration rate ln 0.78 / ln 0.9.
    let velocity: f64 = 200.0 / 0.064;
    let coefficient: f64 = 0.015 * 9.80665 * 39.37 * 160.0 * 0.84;
    let rate = 0.78f64.ln() / 0.9f64.ln();
    let l = (0.35 * velocity / coefficient).ln();
    let expected = coefficient * (rate / (rate - 1.0) * l).exp();
    let distance = settled - started;
    println!("fling: from {started} to {settled} ({distance} px, Android: {expected:.0} px)");
    assert!(
        (distance - expected).abs() < expected * 0.25,
        "fling distance {distance}, Android's spline gives {expected:.0} for {velocity} px/s"
    );
    // Settled: no movement afterwards.
    let count = gallery.values("list: content_y=", "content_y").len();
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(
        gallery.values("list: content_y=", "content_y").len(),
        count,
        "the list keeps moving after it settled"
    );
    let shot = Shot::take(&output, "list-fling");
    assert!(check_icons(&shot, settled) >= 8, "icons after the fling");
}

#[test]
#[ignore = "needs the rig: HYPERTK_RIG_HYPRLAND=<Hyprland> cargo xtask rig run -- cargo test -p hypertk-demo --test rig_gallery -- --ignored"]
fn text_input_typing_selection_copy_and_paste() {
    let _rig = rig_lock();
    require_rig();
    install_fixtures();
    let output = output_with_scale(false);
    let mut gallery = Gallery::show("text", &output, &[]);
    // A click in the field: keyboard focus (on demand) and active focus.
    // The rig has no keyboard until the virtual one exists, so the window
    // becomes active when `hypertk-keyboard` starts.
    click_window(&output, 672.0, 120.0, park(&output));
    keyboard(&["wait", "300", "type", "Hello "]);
    gallery.wait_for("the field's focus", |log| {
        log.contains("text field focus true (window active true)")
    });
    gallery.wait_for("us text", |log| log.contains("text: \"Hello \""));
    keyboard(&["--layout", "pl", "type", "zażółć gęślą"]);
    let typed = "Hello zażółć gęślą";
    gallery.wait_for("pl text", |log| log.contains(&format!("text: \"{typed}\"")));
    std::thread::sleep(Duration::from_millis(300));
    let plain = Shot::take(&output, "text-typed");
    let selection_pixels =
        |shot: &Shot| shot.count(420.0, 104.0, 924.0, 136.0, |p| close(p, PRIMARY, 6));
    assert_eq!(selection_pixels(&plain), 0, "no selection yet");
    let ink = plain.count(420.0, 104.0, 924.0, 136.0, |p| p.iter().all(|c| *c > 150));
    assert!(ink > 100, "{ink} ink pixels of the typed text");

    // Select to the start: the selection is drawn in primary.
    keyboard(&["key", "shift+Home"]);
    gallery.wait_for("the selection", |log| {
        log.contains(&format!("selection: \"{typed}\""))
    });
    std::thread::sleep(Duration::from_millis(300));
    let selected = Shot::take(&output, "text-selected");
    let highlighted = selection_pixels(&selected);
    assert!(
        highlighted > 1500,
        "{highlighted} selection pixels behind the text"
    );

    // Copy, go to the end, paste: through Hyprland's data device.
    keyboard(&["key", "ctrl+c", "key", "End", "key", "ctrl+v"]);
    gallery.wait_for("the pasted text", |log| {
        log.contains(&format!("text: \"{typed}{typed}\""))
    });
    std::thread::sleep(Duration::from_millis(300));
    let pasted = Shot::take(&output, "text-pasted");
    assert_eq!(selection_pixels(&pasted), 0, "the paste ends the selection");
    let more_ink = pasted.count(420.0, 104.0, 924.0, 136.0, |p| p.iter().all(|c| *c > 150));
    assert!(
        more_ink > ink * 3 / 2,
        "{more_ink} ink pixels after the paste, {ink} before"
    );
}

#[test]
#[ignore = "needs the rig: HYPERTK_RIG_HYPRLAND=<Hyprland> cargo xtask rig run -- cargo test -p hypertk-demo --test rig_gallery -- --ignored"]
fn workspace_indicator_follows_hyprctl_dispatch() {
    let _rig = rig_lock();
    require_rig();
    install_fixtures();
    let output = output_with_scale(false);
    // The gallery's output gets the focus, so the dispatch acts on it.
    hyprctl(&[
        "dispatch",
        &format!("hl.dsp.focus({{ monitor = \"{}\" }})", output.name),
    ]);
    let original = outputs()
        .into_iter()
        .find(|o| o.name == output.name)
        .expect("the output")
        .active_workspace;
    assert!(
        outputs().iter().any(|o| o.name == output.name && o.focused),
        "{} is focused",
        output.name
    );
    let mut gallery = Gallery::show("workspace", &output, &[]);
    park_pointer(&output);
    gallery.wait_for("the initial workspace", |log| {
        log.contains(&format!("workspace: active {original}"))
    });
    let target = if original == 3 { 4 } else { 3 };
    let shot = Shot::take(&output, "workspace-before");
    if (1..=5).contains(&original) {
        let (x, y) = workspace_cell(original);
        shot.expect("the active workspace cell", x, y, PRIMARY);
    }
    let (x, y) = workspace_cell(target);
    shot.expect(
        "an inactive workspace cell",
        x,
        y,
        SURFACE_CONTAINER_HIGHEST,
    );

    // `hyprctl dispatch workspace N` in Hyprland 0.57's Lua syntax.
    hyprctl(&[
        "dispatch",
        &format!("hl.dsp.focus({{ workspace = {target} }})"),
    ]);
    gallery.wait_for("the new workspace", |log| {
        log.contains(&format!("workspace: active {target}"))
    });
    std::thread::sleep(Duration::from_millis(300));
    let shot = Shot::take(&output, "workspace-after");
    shot.expect("the new active cell", x, y, PRIMARY);
    if (1..=5).contains(&original) {
        let (x, y) = workspace_cell(original);
        shot.expect("the old cell", x, y, SURFACE_CONTAINER_HIGHEST);
    }
    hyprctl(&[
        "dispatch",
        &format!("hl.dsp.focus({{ workspace = {original} }})"),
    ]);
    gallery.wait_for("the way back", |log| {
        log.matches(&format!("workspace: active {original}"))
            .count()
            >= 2
    });
}

#[test]
#[ignore = "needs the rig: HYPERTK_RIG_HYPRLAND=<Hyprland> cargo xtask rig run -- cargo test -p hypertk-demo --test rig_gallery -- --ignored"]
fn popup_opens_on_click_and_closes_on_click_outside() {
    let _rig = rig_lock();
    require_rig();
    install_fixtures();
    let output = output_with_scale(false);
    let mut gallery = Gallery::show("popup", &output, &[]);
    // The popup's place before it opens: the bar's track.
    let probe = (608.0, 400.0);
    click_window(&output, 488.0, 270.0, (ORIGIN.0 + 200.0, ORIGIN.1 + 30.0));
    gallery.wait_for("the popup", |log| log.contains("popup: mapped"));
    std::thread::sleep(Duration::from_millis(400));
    let shot = Shot::take(&output, "popup-open");
    shot.expect("the popup", probe.0, probe.1, PRIMARY_CONTAINER);
    // Its top-left corner: 8 px below the button's bottom-left one.
    shot.expect("the popup's top-left", 410.0, 302.0, PRIMARY_CONTAINER);
    shot.expect("above the popup", 410.0, 296.0, BACKGROUND);
    // Popup text ink (onPrimaryContainer).
    let ink = shot.count(424.0, 316.0, 600.0, 344.0, |p| p.iter().all(|c| *c > 180));
    assert!(ink > 40, "{ink} ink pixels of the popup's text");

    // A click outside the gallery dismisses it (xdg_popup grab).
    let outside = park(&output);
    pointer(&output, &script(outside, &["click", "wait", "200"]));
    gallery.wait_for("the dismissal", |log| log.contains("popup: dismissed"));
    std::thread::sleep(Duration::from_millis(400));
    let shot = Shot::take(&output, "popup-closed");
    shot.expect(
        "the bar track again",
        probe.0,
        probe.1,
        SURFACE_CONTAINER_HIGHEST,
    );
}

/// One `motion:` line: (time in ms, ball x, bar width).
fn motion_samples(log: &str) -> Vec<(f64, f64, f64)> {
    log.lines()
        .filter(|l| l.contains("motion: t="))
        .filter_map(|l| {
            Some((
                value_of(l, "t")?,
                value_of(l, "ball_x")?,
                value_of(l, "bar_width")?,
            ))
        })
        .collect()
}

#[test]
#[ignore = "needs the rig: HYPERTK_RIG_HYPRLAND=<Hyprland> cargo xtask rig run -- cargo test -p hypertk-demo --test rig_gallery -- --ignored"]
fn behaviors_and_a_spring_across_frames() {
    let _rig = rig_lock();
    require_rig();
    install_fixtures();
    let output = output_with_scale(false);
    let mut gallery = Gallery::show("motion", &output, &[]);
    let before = gallery.log_text().len();
    click_window(&output, 664.0, 270.0, park(&output));
    gallery.wait_for("the animation", |log| log.contains("motion: animate out"));
    // Screenshots while it moves.
    let mut shots = Vec::new();
    for i in 0..4 {
        std::thread::sleep(Duration::from_millis(250));
        shots.push(Shot::take(&output, &format!("motion-{i}")));
    }
    gallery.wait_for("the end of the tween", |log| {
        log.contains("motion: tween animating false")
    });
    gallery.wait_for("the end of the spring", |log| {
        log.contains("motion: spring animating false")
    });
    let samples = motion_samples(&gallery.log_text()[before..]);
    assert!(samples.len() >= 30, "{} frames of motion", samples.len());
    let t0 = samples[0].0;
    let last = samples.last().expect("samples");
    assert_eq!((last.1, last.2), (BALL_TO, BAR_TO), "the end values");

    // The spring: a damped oscillator x'' = −k (x − target) − 2ζ√k x'
    // overshoots by exp(−πζ/√(1−ζ²)) of the travel at t = π/ω_d.
    let travel = BALL_TO - BALL_FROM;
    let (peak_t, peak_x) = samples
        .iter()
        .map(|s| (s.0, s.1))
        .fold((0.0, f64::MIN), |a, b| if b.1 > a.1 { b } else { a });
    let zeta = BALL_DAMPING;
    let omega = BALL_STIFFNESS.sqrt();
    let overshoot = (-std::f64::consts::PI * zeta / (1.0 - zeta * zeta).sqrt()).exp();
    let peak_time = std::f64::consts::PI / (omega * (1.0 - zeta * zeta).sqrt()) * 1000.0;
    println!(
        "spring: peak {peak_x:.1} at {:.0} ms (theory {:.1} at {peak_time:.0} ms)",
        peak_t - t0,
        BALL_TO + overshoot * travel
    );
    assert!(
        (peak_x - BALL_TO - overshoot * travel).abs() < 0.2 * overshoot * travel,
        "overshoot to {peak_x}, a damped spring gives {}",
        BALL_TO + overshoot * travel
    );
    assert!(
        ((peak_t - t0) - peak_time).abs() < 0.2 * peak_time,
        "peak at {} ms, theory {peak_time:.0} ms",
        peak_t - t0
    );
    let between = samples
        .iter()
        .filter(|s| s.1 > BALL_FROM + 1.0 && s.1 < BALL_TO - 1.0)
        .count();
    assert!(between >= 10, "{between} frames with the ball on its way");

    // The tween: linear over 2 s, monotonic, at each frame's time.
    let mut previous = BAR_FROM;
    for &(t, _, width) in &samples {
        assert!(
            width >= previous,
            "the bar shrank: {width} after {previous}"
        );
        previous = width;
        let progress = ((t - t0) / BAR_DURATION_MS).clamp(0.0, 1.0);
        let expected = BAR_FROM + (BAR_TO - BAR_FROM) * progress;
        assert!(
            (width - expected).abs() <= 3.0 * (BAR_TO - BAR_FROM) * 16.7 / BAR_DURATION_MS + 1.0,
            "bar width {width} at {} ms, linear gives {expected:.1}",
            t - t0
        );
    }

    // The screenshots show the motion: the bar grows from shot to shot.
    let widths: Vec<f64> = shots
        .iter()
        .map(|s| s.run_length(408.0, 400.0, PRIMARY))
        .collect();
    println!("bar widths in the screenshots: {widths:?}");
    assert!(
        widths.windows(2).all(|w| w[1] > w[0] + 20.0),
        "the bar grows between screenshots: {widths:?}"
    );
    assert!(
        widths[0] > BAR_FROM + 20.0 && widths[3] < BAR_TO - 20.0,
        "{widths:?}"
    );
    let ball_left = |s: &Shot| {
        (0..520)
            .map(f64::from)
            .find(|x| close(s.at(408.0 + x, 344.0), TERTIARY, 8))
    };
    let positions: Vec<Option<f64>> = shots.iter().map(ball_left).collect();
    println!("ball positions in the screenshots: {positions:?}");
    assert!(
        positions.iter().all(Option::is_some),
        "the ball is visible: {positions:?}"
    );
    assert!(
        positions.windows(2).any(|w| w[0] != w[1]),
        "the ball moves between screenshots: {positions:?}"
    );
    let shot = Shot::take(&output, "motion-end");
    shot.expect(
        "the ball at its end",
        408.0 + BALL_TO + 20.0,
        344.0,
        TERTIARY,
    );
    let bar = shot.run_length(408.0, 400.0, PRIMARY);
    assert!((bar - BAR_TO).abs() <= 2.0, "the full bar: {bar}");
}

#[test]
#[ignore = "needs the rig: HYPERTK_RIG_HYPRLAND=<Hyprland> cargo xtask rig run -- cargo test -p hypertk-demo --test rig_gallery -- --ignored"]
fn fractional_scale_output() {
    let _rig = rig_lock();
    require_rig();
    install_fixtures();
    let output = output_with_scale(true);
    assert!((output.scale - 1.5).abs() < 1e-6, "{output:?}");
    let gallery = Gallery::show("fractional", &output, &[]);
    park_pointer(&output);
    assert!(
        gallery.log_text().contains(&format!(
            "configured: 960x600 at scale 1.5 on {}",
            output.name
        )),
        "{}",
        gallery.log_text()
    );
    let shot = Shot::take(&output, "fractional");
    check_scheme(&shot);
    assert_eq!(check_icons(&shot, 0.0), 9, "icons at scale 1.5");
    // No seams: flat areas stay flat at 1.5 (an unpainted row or column
    // would show the compositor's background).
    for (x0, y0, x1, y1) in [
        (500.0, 440.0 + 100.0, 940.0, 590.0),
        (480.0, 324.0, 880.0, 364.0),
    ] {
        let step = shot.max_step(x0, y0, x1, y1);
        assert!(step <= 1, "a step of {step} in ({x0}, {y0})–({x1}, {y1})");
    }
    // The window's edge falls on device pixel 60 (40 × 1.5).
    let inside = shot.pixel(60, 300);
    let outside = shot.pixel(59, 300);
    assert!(close(inside, BACKGROUND, TOLERANCE), "inside {inside:?}");
    assert!(!close(outside, BACKGROUND, 1), "outside {outside:?}");
}

#[test]
#[ignore = "needs the rig: HYPERTK_RIG_HYPRLAND=<Hyprland> cargo xtask rig run -- cargo test -p hypertk-demo --test rig_gallery -- --ignored"]
fn session_lock_and_unlock() {
    let _rig = rig_lock();
    require_rig();
    let screens = outputs();
    let mut gallery = Gallery::start("lock", &["--lock", "--seconds", "60"]);
    gallery.wait_for("the lock", |log| log.contains("lock: locked"));
    gallery.wait_for("a lock window per output", |log| {
        log.matches("lock: window on ").count() >= screens.len()
    });
    std::thread::sleep(Duration::from_millis(600));
    for screen in &screens {
        let shot = Shot::take(screen, &format!("locked-{}", screen.name));
        let (w, h) = screen.logical();
        let fill = shot.at_output(w * 0.8, h * 0.85);
        assert!(
            close(fill, PRIMARY_CONTAINER, TOLERANCE),
            "{}: lock colour {fill:?}",
            screen.name
        );
        let field = shot.at_output(w / 2.0 + 180.0, h / 2.0 + 40.0);
        assert!(
            close(field, SURFACE_CONTAINER_HIGH, TOLERANCE),
            "{}: lock field {field:?}",
            screen.name
        );
    }
    // A wrong word clears the field; the right one unlocks.
    keyboard(&["wait", "400", "type", "wrong", "key", "Return"]);
    gallery.wait_for("the wrong word", |log| log.contains("lock: 5 characters"));
    assert!(!gallery.log_text().contains("lock: unlocked"));
    keyboard(&["type", "unlock", "key", "Return"]);
    gallery.wait_for("the unlock", |log| log.contains("lock: unlocked"));
    let status = gallery.wait_exit();
    assert!(status.success(), "the gallery: {status}");
    std::thread::sleep(Duration::from_millis(500));
    for screen in &screens {
        let shot = Shot::take(screen, &format!("unlocked-{}", screen.name));
        let (w, h) = screen.logical();
        let fill = shot.at_output(w * 0.8, h * 0.85);
        assert!(
            !close(fill, PRIMARY_CONTAINER, TOLERANCE),
            "{}: still locked {fill:?}",
            screen.name
        );
    }
}

// ---------------------------------------------------------------------
// Accessibility: the gallery's tree on the rig's AT-SPI bus.
// ---------------------------------------------------------------------

/// The first of `candidates` that exists, else `name` in `PATH`.
fn find_daemon(name: &str, candidates: &[&str]) -> Option<PathBuf> {
    candidates
        .iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
        .or_else(|| program(name, "HYPERTK_UNSET_VARIABLE"))
}

/// A child killed on drop.
struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// (bus name, object path) of an accessible.
type Object = (String, zbus::zvariant::OwnedObjectPath);

fn accessible<'a>(
    bus: &'a zbus::blocking::Connection,
    object: &Object,
) -> zbus::blocking::Proxy<'a> {
    zbus::blocking::Proxy::new(
        bus,
        object.0.clone(),
        object.1.clone(),
        "org.a11y.atspi.Accessible",
    )
    .expect("Accessible proxy")
}

fn children(bus: &zbus::blocking::Connection, object: &Object) -> Vec<Object> {
    accessible(bus, object)
        .call::<_, _, Vec<Object>>("GetChildren", &())
        .unwrap_or_default()
}

fn name(bus: &zbus::blocking::Connection, object: &Object) -> String {
    accessible(bus, object)
        .get_property::<String>("Name")
        .unwrap_or_default()
}

// AT-SPI role numbers (the specification's `AtspiRole`).
const ROLE_LABEL: u32 = 29;
const ROLE_LIST: u32 = 31;
const ROLE_LIST_ITEM: u32 = 32;
const ROLE_PUSH_BUTTON: u32 = 43;
const ROLE_ENTRY: u32 = 79;

fn role(bus: &zbus::blocking::Connection, object: &Object) -> u32 {
    accessible(bus, object)
        .call::<_, _, u32>("GetRole", &())
        .unwrap_or(0)
}

/// Every accessible under `root` (depth-first, bounded) as (name, role,
/// object).
fn describe(bus: &zbus::blocking::Connection, root: &Object) -> Vec<(String, u32, Object)> {
    let mut out = Vec::new();
    let mut stack = vec![(root.clone(), 0)];
    while let Some((object, depth)) = stack.pop() {
        if depth > 12 || out.len() > 500 {
            break;
        }
        out.push((name(bus, &object), role(bus, &object), object.clone()));
        for child in children(bus, &object) {
            stack.push((child, depth + 1));
        }
    }
    out
}

#[test]
#[ignore = "needs the rig: HYPERTK_RIG_HYPRLAND=<Hyprland> cargo xtask rig run -- cargo test -p hypertk-demo --test rig_gallery -- --ignored"]
fn accessibility_tree_on_the_rig_bus() {
    let _rig = rig_lock();
    require_rig();
    install_fixtures();
    let launcher = find_daemon(
        "at-spi-bus-launcher",
        &[
            "/usr/libexec/at-spi-bus-launcher",
            "/usr/lib/at-spi-bus-launcher",
            "/usr/libexec/at-spi2-core/at-spi-bus-launcher",
            "/usr/lib/at-spi2-core/at-spi-bus-launcher",
        ],
    );
    let registry = find_daemon(
        "at-spi2-registryd",
        &[
            "/usr/libexec/at-spi2-registryd",
            "/usr/lib/at-spi2-registryd",
            "/usr/libexec/at-spi2-core/at-spi2-registryd",
            "/usr/lib/at-spi2-core/at-spi2-registryd",
        ],
    );
    let (Some(launcher), Some(registry)) = (launcher, registry) else {
        println!("skipped: at-spi-bus-launcher and at-spi2-registryd are not installed");
        return;
    };
    let Some(session_address) = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok() else {
        println!("skipped: the rig runs without a bus");
        return;
    };
    // The launcher owns org.a11y.Bus on the rig's bus and starts the AT-SPI
    // bus; the registry daemon joins that bus.
    let _launcher = Daemon(
        rig_command(launcher.clone())
            .arg("--launch-immediately")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("at-spi-bus-launcher"),
    );
    let session = zbus::blocking::connection::Builder::address(session_address.as_str())
        .expect("session address")
        .build()
        .expect("the rig's bus");
    let a11y_bus =
        zbus::blocking::Proxy::new(&session, "org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus")
            .expect("org.a11y.Bus proxy");
    let deadline = Instant::now() + Duration::from_secs(15);
    let address = loop {
        if let Ok(address) = a11y_bus.call::<_, _, String>("GetAddress", &()) {
            break address;
        }
        assert!(Instant::now() < deadline, "no AT-SPI bus");
        std::thread::sleep(Duration::from_millis(100));
    };
    let _registry = Daemon(
        rig_command(registry.clone())
            .env("AT_SPI_BUS_ADDRESS", &address)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("at-spi2-registryd"),
    );
    // Accessibility on, as a desktop with a screen reader does.
    let status =
        zbus::blocking::Proxy::new(&session, "org.a11y.Bus", "/org/a11y/bus", "org.a11y.Status")
            .expect("org.a11y.Status proxy");
    status.set_property("IsEnabled", true).expect("IsEnabled");
    let bus = zbus::blocking::connection::Builder::address(address.as_str())
        .expect("AT-SPI address")
        .build()
        .expect("the AT-SPI bus");

    let output = output_with_scale(false);
    let mut gallery = Gallery::show("a11y", &output, &[]);
    let root: Object = (
        "org.a11y.atspi.Registry".to_owned(),
        "/org/a11y/atspi/accessible/root".try_into().expect("path"),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    let nodes = loop {
        let app = children(&bus, &root)
            .into_iter()
            .find(|app| name(&bus, app) == "hypertk-gallery");
        if let Some(app) = app {
            let nodes = describe(&bus, &app);
            if nodes.iter().any(|n| n.0 == "Open popup") {
                break nodes;
            }
        }
        assert!(
            Instant::now() < deadline,
            "the gallery's tree did not appear on the AT-SPI bus:\n{}",
            gallery.log_text()
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    let summary: Vec<(String, u32)> = nodes.iter().map(|n| (n.0.clone(), n.1)).collect();
    println!("accessible nodes: {summary:?}");
    let find = |wanted: &str, role: u32| {
        nodes
            .iter()
            .find(|n| n.0 == wanted && n.1 == role)
            .unwrap_or_else(|| panic!("no node named {wanted} with role {role}: {summary:?}"))
    };
    find("Open popup", ROLE_PUSH_BUTTON);
    find("Animate", ROLE_PUSH_BUTTON);
    find("Text field", ROLE_ENTRY);
    find("Applications", ROLE_LIST);
    find("000 HyperTK Fixture 00", ROLE_LIST_ITEM);
    find("HyperTK gallery", ROLE_LABEL);

    // An assistive technology presses the button: the popup opens.
    let button = &find("Open popup", ROLE_PUSH_BUTTON).2;
    let action = zbus::blocking::Proxy::new(
        &bus,
        button.0.clone(),
        button.1.clone(),
        "org.a11y.atspi.Action",
    )
    .expect("Action proxy");
    let done: bool = action.call("DoAction", &(0i32,)).expect("DoAction");
    assert!(done, "DoAction refused");
    gallery.wait_for("the popup opened by AT-SPI", |log| {
        log.contains("popup: mapped")
    });
}
