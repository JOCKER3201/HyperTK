// HyperTK integration test, no upstream counterpart.
//
// The demo end to end in the nested test rig: a private labwc (headless)
// with Hyprland nested in it, two headless outputs (1280×720 at scale 1,
// 1920×1080 at scale 1.5). On each output the demo's card is shown,
// screenshotted with grim and checked at known pixels: outside the rounded
// corner, the border, the gradient, the button, the indicator, the shader
// node's corners, ink of the title, no ink past the elided paragraph's
// width, and no seams in the gradient. On the first output a virtual
// pointer (`zwlr_virtual_pointer_v1`, the `hypertk-pointer` helper) hovers
// over the button and clicks it; the button and the indicator must change.
// Expected colours are the demo's design values (src/ui.rs), not read back
// from the code under test.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use hypertk_xtask::rig::{Rig, RigOptions, RigOutput};

/// The card's logical size.
const CARD: (f64, f64) = (640.0, 360.0);
const BACKGROUND_TOLERANCE: i32 = 6;
const TOLERANCE: i32 = 4;

/// The design colours (src/ui.rs).
const BORDER: [u8; 3] = [138, 180, 255];
const BUTTON_OFF: [u8; 3] = [61, 90, 254];
const BUTTON_ON_HOVERED: [u8; 3] = [53, 198, 129];
const INDICATOR_OFF: [u8; 3] = [85, 91, 102];
const INDICATOR_ON: [u8; 3] = [0, 230, 118];
/// The gradient at logical (600, 330): t = (600·640 + 330·360) / (640² +
/// 360²) = 0.9325 between #1b2440 and #3b1f4a.
const GRADIENT_AT_600_330: [u8; 3] = [57, 31, 73];

struct Screenshot {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
    /// The card's top-left corner in pixels, and the scale.
    origin: (f64, f64),
    scale: f64,
    name: String,
}

impl Screenshot {
    fn load(path: &Path, output: &RigOutput, name: &str) -> Screenshot {
        let decoder = png::Decoder::new(io::BufReader::new(
            fs::File::open(path).expect("screenshot file"),
        ));
        let mut reader = decoder.read_info().expect("png header");
        let mut buffer = vec![0; reader.output_buffer_size().expect("png size")];
        let info = reader.next_frame(&mut buffer).expect("png frame");
        let channels = match info.color_type {
            png::ColorType::Rgba => 4,
            png::ColorType::Rgb => 3,
            other => panic!("unexpected screenshot format {other:?}"),
        };
        assert_eq!(info.bit_depth, png::BitDepth::Eight);
        let rgb: Vec<u8> = buffer[..info.buffer_size()]
            .chunks(channels)
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect();
        assert_eq!((info.width, info.height), (output.width, output.height));
        let logical = (
            f64::from(output.width) / output.scale,
            f64::from(output.height) / output.scale,
        );
        Screenshot {
            width: info.width,
            height: info.height,
            rgb,
            origin: (
                (logical.0 - CARD.0) / 2.0 * output.scale,
                (logical.1 - CARD.1) / 2.0 * output.scale,
            ),
            scale: output.scale,
            name: name.to_owned(),
        }
    }

    /// The pixel at card-logical coordinates.
    fn at(&self, x: f64, y: f64) -> [u8; 3] {
        let px = (self.origin.0 + x * self.scale).floor() as u32;
        let py = (self.origin.1 + y * self.scale).floor() as u32;
        self.pixel(px, py)
    }

    fn pixel(&self, x: u32, y: u32) -> [u8; 3] {
        assert!(
            x < self.width && y < self.height,
            "({x}, {y}) outside the screenshot"
        );
        let i = ((y * self.width + x) * 3) as usize;
        [self.rgb[i], self.rgb[i + 1], self.rgb[i + 2]]
    }

    fn expect(&self, what: &str, x: f64, y: f64, expected: [u8; 3], tolerance: i32) {
        let got = self.at(x, y);
        let close = got
            .iter()
            .zip(expected)
            .all(|(a, b)| (i32::from(*a) - i32::from(b)).abs() <= tolerance);
        assert!(
            close,
            "{}: {what} at card ({x}, {y}): got {got:?}, expected {expected:?} ± {tolerance}",
            self.name
        );
    }

    /// Pixels in a card-logical box for which `test` holds.
    fn count(&self, x0: f64, y0: f64, x1: f64, y1: f64, test: impl Fn([u8; 3]) -> bool) -> usize {
        let to_px = |v: f64, o: f64| (o + v * self.scale).round() as u32;
        let mut n = 0;
        for y in to_px(y0, self.origin.1)..to_px(y1, self.origin.1) {
            for x in to_px(x0, self.origin.0)..to_px(x1, self.origin.0) {
                if test(self.pixel(x, y)) {
                    n += 1;
                }
            }
        }
        n
    }

    /// The largest difference of a channel between neighbouring pixels in a
    /// card-logical box.
    fn max_step(&self, x0: f64, y0: f64, x1: f64, y1: f64) -> i32 {
        let to_px = |v: f64, o: f64| (o + v * self.scale).round() as u32;
        let (px0, px1) = (to_px(x0, self.origin.0), to_px(x1, self.origin.0));
        let (py0, py1) = (to_px(y0, self.origin.1), to_px(y1, self.origin.1));
        let mut max = 0;
        for y in py0..py1 {
            for x in px0..px1 {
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
}

/// A running demo with its log file.
struct Demo {
    child: Child,
    log: PathBuf,
}

impl Demo {
    fn start(rig: &Rig, output: &str, log: PathBuf) -> Demo {
        let file = fs::File::create(&log).expect("demo log");
        let child = rig
            .command(env!("CARGO_BIN_EXE_hypertk-demo"))
            .args(["--output", output, "--seconds", "60"])
            .env("HYPERTK_LOG", "hypertk_demo=debug,info")
            .env("VK_LOADER_LAYERS_DISABLE", "~implicit~")
            .stdin(Stdio::null())
            .stdout(file.try_clone().expect("log"))
            .stderr(file)
            .spawn()
            .expect("starting hypertk-demo");
        Demo { child, log }
    }

    fn log_text(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn frames(&self) -> usize {
        self.log_text()
            .matches("DEBUG hypertk_demo: frame ")
            .count()
    }

    /// Waits until `ready(log)` holds; panics with the log after 20 s or
    /// when the demo exits.
    fn wait_for(&mut self, what: &str, ready: impl Fn(&Demo) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !ready(self) {
            if let Ok(Some(status)) = self.child.try_wait() {
                panic!(
                    "the demo exited ({status}) before {what}:\n{}",
                    self.log_text()
                );
            }
            assert!(
                Instant::now() < deadline,
                "no {what} within 20 s:\n{}",
                self.log_text()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Demo {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn check_card(shot: &Screenshot) {
    // Outside the rounded corner: the compositor's background, the same as
    // far outside the card.
    let outside = shot.pixel(4, 4);
    shot.expect(
        "outside the rounded corner",
        2.0,
        2.0,
        outside,
        BACKGROUND_TOLERANCE,
    );
    shot.expect(
        "outside the rounded corner",
        637.0,
        357.0,
        outside,
        BACKGROUND_TOLERANCE,
    );
    // The border (2 logical pixels) along the straight edges.
    shot.expect("top border", 320.0, 0.75, BORDER, TOLERANCE);
    shot.expect("left border", 0.75, 180.0, BORDER, TOLERANCE);
    shot.expect("bottom border", 320.0, 359.25, BORDER, TOLERANCE);
    // The gradient.
    shot.expect("gradient", 600.0, 330.0, GRADIENT_AT_600_330, TOLERANCE);
    // The button (left of its label) and the indicator, both off.
    shot.expect("button", 44.0, 272.0, BUTTON_OFF, TOLERANCE);
    shot.expect("indicator", 344.0, 272.0, INDICATOR_OFF, TOLERANCE);
    // The shader node: the wallpaper glows blue from its bottom-left
    // corner and red from its top-right one.
    let bottom_left = shot.at(28.0, 200.0);
    let top_right = shot.at(292.0, 28.0);
    assert!(
        bottom_left[2] > bottom_left[0] && top_right[0] > top_right[2],
        "{}: shader corners {bottom_left:?} {top_right:?}",
        shot.name
    );
    // Text: white ink in the title's box; grey ink of the elided paragraph,
    // and none of it past its 296-pixel width (the border starts at 638).
    let ink = |p: [u8; 3]| p.iter().all(|c| *c > 200);
    let title_ink = shot.count(320.0, 22.0, 600.0, 60.0, ink);
    assert!(
        title_ink > 100,
        "{}: {title_ink} ink pixels in the title",
        shot.name
    );
    let elided_ink = shot.count(320.0, 168.0, 616.0, 190.0, |p| p[0] > 150);
    let past_elided = shot.count(618.0, 168.0, 634.0, 190.0, |p| p[0] > 150);
    assert!(
        elided_ink > 50,
        "{}: {elided_ink} ink pixels in the elided paragraph",
        shot.name
    );
    assert_eq!(
        past_elided, 0,
        "{}: ink past the elided paragraph",
        shot.name
    );
    // No seams: the gradient below the button changes by at most one level
    // per pixel (an unpainted row or column at a fractional scale would
    // show as a jump to the background).
    let step = shot.max_step(32.0, 312.0, 608.0, 350.0);
    assert!(step <= 2, "{}: a step of {step} in the gradient", shot.name);
}

/// Runs the demo on `outputs[index]`, waits for its first frame and
/// returns its screenshot.
fn show(rig: &Rig, outputs: &[RigOutput], index: usize, dir: &Path) -> (Demo, Screenshot) {
    let name = &rig.outputs()[index];
    let mut demo = Demo::start(rig, name, dir.join(format!("demo-{name}.log")));
    demo.wait_for("a first frame", |d| d.frames() >= 1);
    // The frame is committed after on_frame; give the compositor a moment
    // to show it.
    std::thread::sleep(Duration::from_millis(300));
    let shot = screenshot(rig, outputs, index, dir, "card");
    (demo, shot)
}

fn screenshot(rig: &Rig, outputs: &[RigOutput], index: usize, dir: &Path, tag: &str) -> Screenshot {
    let name = &rig.outputs()[index];
    let path = dir.join(format!("{tag}-{name}.png"));
    rig.screenshot(Some(name), &path).expect("grim");
    Screenshot::load(&path, &outputs[index], &format!("{tag} on {name}"))
}

/// Starts the rig, shows the demo on both outputs and checks the
/// screenshots' pixels; drives the pointer over the button and clicks it.
///
/// Needs labwc, Hyprland 0.57 (Lua configuration), hyprctl, grim and
/// dbus-daemon, and a Vulkan device. Run it with:
///
/// ```text
/// HYPERTK_RIG_HYPRLAND=/path/to/Hyprland \
///   cargo test --offline -p hypertk-demo --test rig_e2e -- --ignored
/// ```
///
/// Screenshots and logs stay in `CARGO_TARGET_TMPDIR/rig-e2e/`. The demo
/// uses the compositor's device (dmabuf on the GPU); the caller's `VK_*`
/// variables reach it, so `VK_DRIVER_FILES=<lavapipe's ICD>` runs it on
/// Mesa's software device instead. A glibc-only driver loaded into a musl
/// process through a compatibility layer has been seen to overwrite client
/// memory while it initialises; the demo then fails before its first
/// frame, and this test reports the demo's log.
#[test]
#[ignore = "needs the rig (labwc, Hyprland, grim): HYPERTK_RIG_HYPRLAND=<Hyprland> cargo test -p hypertk-demo --test rig_e2e -- --ignored"]
fn demo_in_the_rig() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("rig-e2e");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("output directory");

    let mut options = RigOptions::new(&workspace);
    options.instance = "e2e".into();
    options.outputs = vec![
        RigOutput {
            width: 1280,
            height: 720,
            scale: 1.0,
        },
        RigOutput {
            width: 1920,
            height: 1080,
            scale: 1.5,
        },
    ];
    let outputs = options.outputs.clone();
    let rig = Rig::start(&options).expect("starting the rig");

    // Scale 1.5 first, then scale 1 with the pointer.
    {
        let (demo, shot) = show(&rig, &outputs, 1, &dir);
        check_card(&shot);
        assert!(
            demo.log_text().contains("at scale 1.5"),
            "{}",
            demo.log_text()
        );
    }
    let (mut demo, shot) = show(&rig, &outputs, 0, &dir);
    check_card(&shot);
    let log = demo.log_text();
    let path = log
        .lines()
        .find_map(|l| {
            l.split_once("surface presents with ")
                .map(|(_, mode)| mode.trim().to_owned())
        })
        .expect("the demo logs its presentation path");
    println!("presentation path: {path}");
    let frames_before = demo.frames();

    // Hover, then click, with a virtual pointer that stays alive meanwhile
    // (the seat's pointer goes away with it). The card is centred: the
    // button's middle is at card (160, 272), output (480, 452).
    let mut pointer = rig
        .command(env!("CARGO_BIN_EXE_hypertk-pointer"))
        .args(["--output", &rig.outputs()[0], "--extent", "1280", "720"])
        .args([
            "wait", "300", "move", "470", "450", "move", "480", "452", "wait", "1500",
        ])
        .args(["click", "wait", "3000"])
        .stdin(Stdio::null())
        .spawn()
        .expect("starting hypertk-pointer");
    demo.wait_for("hover", |d| d.log_text().contains("hovered true, on false"));
    demo.wait_for("the hover frame", |d| d.frames() > frames_before);
    std::thread::sleep(Duration::from_millis(300));
    let hovered = screenshot(&rig, &outputs, 0, &dir, "hover");
    hovered.expect("hovered button", 44.0, 272.0, [111, 134, 255], TOLERANCE);
    let frames_hovered = demo.frames();
    demo.wait_for("the click", |d| d.log_text().contains("on true"));
    demo.wait_for("the click frame", |d| d.frames() > frames_hovered);
    std::thread::sleep(Duration::from_millis(300));
    let clicked = screenshot(&rig, &outputs, 0, &dir, "clicked");
    clicked.expect(
        "button on and hovered",
        44.0,
        272.0,
        BUTTON_ON_HOVERED,
        TOLERANCE,
    );
    clicked.expect("indicator on", 344.0, 272.0, INDICATOR_ON, TOLERANCE);
    let status = pointer.wait().expect("hypertk-pointer");
    assert!(status.success(), "hypertk-pointer failed: {status}");

    // Frames only on damage: nothing changes now, so nothing is drawn.
    std::thread::sleep(Duration::from_millis(200));
    let settled = demo.frames();
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(
        demo.frames(),
        settled,
        "frames without damage:\n{}",
        demo.log_text()
    );

    drop(demo);
    rig.stop().expect("stopping the rig");
    assert!(
        !options.runtime_dir().exists(),
        "the runtime directory is gone"
    );
}

/// The demo quits by itself after `--seconds` with exit code 0 (in the
/// rig, on one output). Run it with:
///
/// ```text
/// HYPERTK_RIG_HYPRLAND=/path/to/Hyprland \
///   cargo test --offline -p hypertk-demo --test rig_e2e -- --ignored
/// ```
#[test]
#[ignore = "needs the rig (labwc, Hyprland, grim): HYPERTK_RIG_HYPRLAND=<Hyprland> cargo test -p hypertk-demo --test rig_e2e -- --ignored"]
fn demo_quits_after_its_seconds() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut options = RigOptions::new(&workspace);
    options.instance = "e2e-quit".into();
    options.outputs = vec![RigOutput {
        width: 1280,
        height: 720,
        scale: 1.0,
    }];
    let rig = Rig::start(&options).expect("starting the rig");
    let start = Instant::now();
    let status = rig
        .command(env!("CARGO_BIN_EXE_hypertk-demo"))
        .args(["--seconds", "3"])
        .env("VK_LOADER_LAYERS_DISABLE", "~implicit~")
        .stdin(Stdio::null())
        .status()
        .expect("running hypertk-demo");
    let elapsed = start.elapsed();
    rig.stop().expect("stopping the rig");
    assert!(status.success(), "hypertk-demo: {status}");
    assert!(
        elapsed >= Duration::from_secs(3) && elapsed < Duration::from_secs(15),
        "{elapsed:?}"
    );
}
