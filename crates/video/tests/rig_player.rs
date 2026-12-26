// HyperTK integration test, no upstream counterpart.
//
// The player's surface output against the rig's nested Hyprland (labwc
// headless with Hyprland in it, private buses and runtime directory; the
// rig's GPU):
//
//   HYPERTK_RIG_HYPRLAND=<Hyprland> cargo xtask rig run --instance
//   video-player -- cargo test --offline -p hypertk-video --test
//   rig_player -- --ignored --test-threads=1
//
// - an SDR test video (two known colours side by side, made with the
//   system's ffmpeg) plays on a subsurface of a full-screen layer window:
//   frames advance, the loop restarts, a grim screenshot shows both colours
//   where they belong (expected: ffmpeg's decoding of the file converted
//   with the H.273 / BT.601 equations of tests/player_support);
// - an HDR10 video on an output declared HDR: a child process of this test
//   plays it with `WAYLAND_DEBUG=1`, and its protocol trace shows the image
//   description reaching the compositor (the parametric creator's PQ,
//   BT.2020 and `set_luminances(50, peak, 203)`, the description's `ready`,
//   the surface's `set_image_description`) when the compositor supports
//   it, else the SDR description and tone mapping;
// - what hyper-shell's P5 calls (hypertk-video.md section 8): a hidden
//   output below the window's content (`above_parent: false`, `visible:
//   false`) that presents nothing until `set_visible(true)` and then shows
//   under the window's opaque content; `set_fill` (fit, crop, stretch, on a
//   video whose colour boundary sits at a quarter of its width);
//   `restart` and `reload`; two outputs of one player and dropping one;
// - `set_display` and `Player::set_hdr` on a running HDR output switch
//   between passthrough and tone mapping, each switch's description in a
//   child's protocol trace.
//
// Programs: `grim` (`$HYPERTK_RIG_GRIM` or `PATH`). Without decoding
// support for a stream the case prints `skipped: <reason>`.

mod player_support;
mod support;

use std::cell::RefCell;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

use hypertk::core::geom::{Color, Size};
use hypertk::{
    Anchors, App, AppOptions, KeyboardInteractivity, Layer, LayerWindow, LayerWindowOptions,
    Rectangle,
};
use hypertk_video::Codec;
use hypertk_video::player::{
    DisplayColor, FillMode, HdrMode, HdrSettings, OutputPath, Player, PlayerEvent, PlayerOptions,
    PlayerState, SurfaceOutput, SurfaceOutputOptions, VideoContext, WaylandOutputs,
};
use player_support::{BT601, normalise, to_rgb};
use support::{Container, Encoder, Hdr, Spec};

/// The variable that marks the child process of the HDR case.
const CHILD: &str = "HYPERTK_VIDEO_RIG_CHILD";

/// The variable that marks the child process of the HDR switch case.
const SWITCH_CHILD: &str = "HYPERTK_VIDEO_RIG_SWITCH";

/// The rig's first output (xtask's `output_name(0)`).
const OUTPUT: &str = "HTK-1";

const LEFT: &str = "0xC83C78";
const RIGHT: &str = "0x1EB4DC";

fn dispatch_until(app: &App, timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    let event_loop = app.event_loop();
    while !done() {
        if Instant::now() >= deadline {
            return false;
        }
        event_loop
            .dispatch(Some(Duration::from_millis(5)))
            .expect("dispatch");
    }
    true
}

fn settle(app: &App, duration: Duration) {
    dispatch_until(app, duration, || false);
}

/// A program from `var` or `PATH`.
fn program(name: &str, var: &str) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(var).filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(path));
    }
    support::find_tool(name)
}

/// A child with only the rig's client variables (and `extra`).
fn rig_command(program: impl Into<OsString>, extra: &[(&str, &str)]) -> Command {
    let mut command = Command::new(program.into());
    command.env_clear();
    for (key, value) in std::env::vars_os() {
        let name = key.to_string_lossy();
        let keep = matches!(
            name.as_ref(),
            "PATH"
                | "HOME"
                | "XDG_RUNTIME_DIR"
                | "WAYLAND_DISPLAY"
                | "HYPRLAND_INSTANCE_SIGNATURE"
                | "DBUS_SESSION_BUS_ADDRESS"
                | "DBUS_SYSTEM_BUS_ADDRESS"
                | "XDG_CONFIG_HOME"
                | "XDG_CACHE_HOME"
                | "XDG_DATA_HOME"
                | "XDG_STATE_HOME"
        ) || name.starts_with("VK_")
            || name.starts_with("HYPERTK_");
        if keep {
            command.env(key, value);
        }
    }
    for (key, value) in extra {
        command.env(key, value);
    }
    command.stdin(Stdio::null());
    command
}

/// The SDR test video: two colours side by side, 25 frames at 25 fps.
fn two_colour_video() -> Option<PathBuf> {
    support::require_tools()?;
    let path = support::media_dir().join("two-colours-256x144-25f.mp4");
    if path.is_file() {
        return Some(path);
    }
    std::fs::create_dir_all(support::media_dir()).ok()?;
    let ffmpeg = support::find_tool("ffmpeg")?;
    let mut command = Command::new(ffmpeg);
    command.args(["-hide_banner", "-y", "-f", "lavfi", "-i"]);
    command.arg(format!(
        "color=c={LEFT}:s=128x144:r=25[a];color=c={RIGHT}:s=128x144:r=25[b];[a][b]hstack"
    ));
    command.args([
        "-frames:v",
        "25",
        "-pix_fmt",
        "yuv420p",
        "-c:v",
        "libx264",
        "-g",
        "12",
        "-f",
        "mp4",
    ]);
    let temp = support::media_dir().join(format!("two-colours.{}.tmp", std::process::id()));
    command.arg(&temp);
    if let Err(e) = support::run(command) {
        support::skip(&format!("cannot make the test video: {e}"));
        return None;
    }
    std::fs::rename(&temp, &path).ok()?;
    Some(path)
}

/// A binary PPM (`P6`) image.
struct Ppm {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

impl Ppm {
    fn parse(bytes: &[u8]) -> Option<Ppm> {
        let mut fields = Vec::new();
        let mut at = 0;
        while fields.len() < 4 {
            while at < bytes.len() && bytes[at].is_ascii_whitespace() {
                at += 1;
            }
            if bytes.get(at) == Some(&b'#') {
                while at < bytes.len() && bytes[at] != b'\n' {
                    at += 1;
                }
                continue;
            }
            let start = at;
            while at < bytes.len() && !bytes[at].is_ascii_whitespace() {
                at += 1;
            }
            fields.push(std::str::from_utf8(&bytes[start..at]).ok()?.to_owned());
        }
        if fields[0] != "P6" || fields[3] != "255" {
            return None;
        }
        let width: usize = fields[1].parse().ok()?;
        let height: usize = fields[2].parse().ok()?;
        let pixels = bytes.get(at + 1..at + 1 + width * height * 3)?.to_vec();
        Some(Ppm {
            width,
            height,
            pixels,
        })
    }

    fn at(&self, x: usize, y: usize) -> [u8; 3] {
        let i = (y * self.width + x) * 3;
        [self.pixels[i], self.pixels[i + 1], self.pixels[i + 2]]
    }
}

fn screenshot(name: &str) -> Ppm {
    let grim = program("grim", "HYPERTK_RIG_GRIM").expect("grim");
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("hypertk-video-rig");
    std::fs::create_dir_all(&dir).expect("screenshot directory");
    let file = dir.join(format!("{name}.ppm"));
    let status = rig_command(&grim, &[])
        .args(["-t", "ppm", "-o", OUTPUT])
        .arg(&file)
        .status()
        .expect("grim");
    assert!(status.success(), "grim failed");
    Ppm::parse(&std::fs::read(&file).expect("screenshot")).expect("a PPM screenshot")
}

/// The colour ffmpeg's decoding of the video has at (x, y), converted with
/// BT.601 (no matrix in the stream, a small picture) and limited range.
fn expected_colour(path: &Path, x: u32, y: u32) -> [u8; 3] {
    let frames = support::decode_raw(path, 8).expect("ffmpeg decoding");
    let frame = &frames[0];
    let (width, height) = (256usize, 144usize);
    let luma = frame[y as usize * width + x as usize];
    let chroma = width * height + (y as usize / 2) * width + (x as usize / 2) * 2;
    let ycc = (
        u16::from(luma),
        u16::from(frame[chroma]),
        u16::from(frame[chroma + 1]),
    );
    to_rgb(normalise(ycc, 8, false, false), BT601.0, BT601.1)
        .map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// A full-screen overlay layer window with a player's surface output.
struct Scene {
    app: App,
    window: LayerWindow,
    player: Player,
    output: Rc<RefCell<Option<SurfaceOutput>>>,
    events: Rc<RefCell<Vec<(Instant, PlayerEvent)>>>,
    outputs: Rc<WaylandOutputs>,
    display: DisplayColor,
    size: Rc<RefCell<Option<Size>>>,
}

fn scene(options: PlayerOptions, display: DisplayColor) -> Scene {
    let app = App::new(AppOptions {
        app_id: "org.example.hypertk-video-rig".into(),
        ..AppOptions::default()
    })
    .expect("app");
    let window = LayerWindow::new(
        &app,
        LayerWindowOptions {
            layer: Layer::Overlay,
            anchors: Anchors::TOP | Anchors::BOTTOM | Anchors::LEFT | Anchors::RIGHT,
            size: Size::ZERO,
            exclusive_zone: -1,
            keyboard: KeyboardInteractivity::None,
            namespace: "hypertk-video-test".into(),
            output: Some(OUTPUT.into()),
            ..LayerWindowOptions::default()
        },
    )
    .expect("layer window");
    let video = VideoContext::new(&app.vulkan(), app.renderer(), &app.event_loop());
    let player = Player::new(&video, options);
    let events = Rc::new(RefCell::new(Vec::new()));
    let e = events.clone();
    player
        .subscribe(move |event| e.borrow_mut().push((Instant::now(), event.clone())))
        .detach();
    let outputs = Rc::new(
        WaylandOutputs::new(&app.connection(), &app.globals(), &app.event_loop())
            .expect("Wayland outputs"),
    );
    let output: Rc<RefCell<Option<SurfaceOutput>>> = Rc::new(RefCell::new(None));
    let size: Rc<RefCell<Option<Size>>> = Rc::new(RefCell::new(None));
    {
        let output = output.clone();
        let size = size.clone();
        window.on_configure(move |window, configured| {
            *size.borrow_mut() = Some(configured);
            if let Some(output) = output.borrow().as_ref() {
                output.set_geometry(0, 0, configured.width as u32, configured.height as u32);
            }
            window.request_frame();
        });
    }
    Scene {
        app,
        window,
        player,
        output,
        events,
        outputs,
        display,
        size,
    }
}

impl Scene {
    /// Creates the surface output once the window is mapped; whether it
    /// exists.
    fn ensure_output(&self) -> bool {
        if self.output.borrow().is_some() {
            return true;
        }
        // The configure may have arrived during an earlier round trip,
        // before the handler existed: the window knows its size then.
        let known = self.window.size();
        let size = self
            .size
            .borrow()
            .or((known.width > 0.0 && known.height > 0.0).then_some(known));
        let (Some(surface), Some(size)) = (self.window.surface(), size) else {
            return false;
        };
        let output = self
            .player
            .add_surface_output(
                &self.outputs,
                &surface,
                SurfaceOutputOptions {
                    display: self.display,
                    fill: FillMode::Fit,
                    above_parent: true,
                    visible: true,
                },
            )
            .expect("surface output");
        output.set_geometry(0, 0, size.width as u32, size.height as u32);
        *self.output.borrow_mut() = Some(output);
        self.window.request_frame();
        true
    }
}

#[test]
#[ignore = "needs the rig and its GPU: cargo xtask rig run -- cargo test -p hypertk-video --test rig_player -- --ignored"]
fn surface_output_shows_the_video() {
    if std::env::var_os(CHILD).is_some() || std::env::var_os(SWITCH_CHILD).is_some() {
        return;
    }
    hypertk::core::log::init_for_tests();
    let Some(path) = two_colour_video() else {
        return;
    };
    let s = scene(
        PlayerOptions {
            hdr: HdrSettings::default(),
            ..PlayerOptions::default()
        },
        DisplayColor { hdr: false },
    );
    if VideoContext::new(&s.app.vulkan(), s.app.renderer(), &s.app.event_loop())
        .capabilities()
        .find(Codec::H264, 100, 8)
        .is_none()
    {
        support::skip("the rig's GPU has no Vulkan video decoding for H.264 High");
        return;
    }
    assert!(
        dispatch_until(&s.app, Duration::from_secs(10), || s.ensure_output()),
        "the layer window was not mapped"
    );
    s.player.set_source(Some(&path));
    let first = |events: &Vec<(Instant, PlayerEvent)>| {
        events
            .iter()
            .find(|(_, e)| *e == PlayerEvent::FirstFrame)
            .map(|(t, _)| *t)
    };
    assert!(
        dispatch_until(&s.app, Duration::from_secs(15), || first(
            &s.events.borrow()
        )
        .is_some()),
        "no first frame: {:?}, notice {:?}",
        s.events.borrow(),
        s.player.notice()
    );
    assert_eq!(s.player.state(), PlayerState::Playing);
    // The loop restarts after one second.
    assert!(
        dispatch_until(&s.app, Duration::from_secs(5), || s
            .events
            .borrow()
            .iter()
            .any(|(_, e)| *e == PlayerEvent::Looped(2))),
        "no second loop: {:?}",
        s.events.borrow()
    );
    {
        let events = s.events.borrow();
        let start = first(&events).expect("first frame");
        for n in 1..=2u64 {
            let at = events
                .iter()
                .find(|(_, e)| *e == PlayerEvent::Looped(n))
                .map(|(t, _)| *t)
                .expect("loop event");
            let error = at.duration_since(start).abs_diff(Duration::from_secs(n));
            // One refresh of the nested output plus the timer's slack.
            assert!(
                error <= Duration::from_millis(40),
                "loop {n} off by {error:?}"
            );
        }
    }
    let position = s.player.position();
    settle(&s.app, Duration::from_millis(200));
    assert_ne!(
        s.player.position(),
        position,
        "the position does not advance"
    );
    assert_eq!(
        s.output.borrow().as_ref().and_then(SurfaceOutput::path),
        Some(OutputPath::Sdr)
    );

    s.player.set_paused(true);
    settle(&s.app, Duration::from_millis(300));
    let shot = screenshot("surface-output");
    let left = expected_colour(&path, 64, 72);
    let right = expected_colour(&path, 192, 72);
    let size = s.window.size();
    // The 16:9 video fits the output; sample the middle of each half.
    let (w, h) = (shot.width, shot.height);
    assert!(w as f32 >= size.width && h as f32 >= size.height, "{w}×{h}");
    for (x, want) in [(w / 4, left), (3 * w / 4, right)] {
        let got = shot.at(x, h / 2);
        // The surface is described as gamma 2.2 with sRGB primaries; a
        // compositor may show the values as they are or map them to its
        // output's sRGB curve (IEC 61966-2-1): either within 2 codes.
        let mapped = want.map(|v| {
            let linear = (f64::from(v) / 255.0).powf(2.2);
            let srgb = if linear <= 0.003_130_8 {
                12.92 * linear
            } else {
                1.055 * linear.powf(1.0 / 2.4) - 0.055
            };
            (srgb * 255.0).round() as u8
        });
        let near = |a: [u8; 3], b: [u8; 3]| (0..3).all(|c| a[c].abs_diff(b[c]) <= 2);
        assert!(
            near(got, want) || near(got, mapped),
            "pixel ({x}, {}) is {got:?}, want {want:?} (or {mapped:?} on an sRGB output)",
            h / 2
        );
    }
    drop(s.output.borrow_mut().take());
    settle(&s.app, Duration::from_millis(100));
}

/// The HDR case's child process (runs only with `HYPERTK_VIDEO_RIG_CHILD`
/// set by `hdr_description_reaches_the_compositor`).
#[test]
#[ignore = "the child of hdr_description_reaches_the_compositor"]
fn hdr_child_process() {
    let Some(video) = std::env::var_os(CHILD) else {
        return;
    };
    let path = PathBuf::from(video);
    let s = scene(PlayerOptions::default(), DisplayColor { hdr: true });
    assert!(dispatch_until(&s.app, Duration::from_secs(10), || s.ensure_output()));
    s.player.set_source(Some(&path));
    let shown = dispatch_until(&s.app, Duration::from_secs(15), || {
        s.events
            .borrow()
            .iter()
            .any(|(_, e)| *e == PlayerEvent::FirstFrame)
    });
    assert!(shown, "no first frame: {:?}", s.player.notice());
    settle(&s.app, Duration::from_millis(500));
    let path = s.output.borrow().as_ref().and_then(SurfaceOutput::path);
    println!("VIDEO-PATH {path:?}");
    drop(s.output.borrow_mut().take());
    settle(&s.app, Duration::from_millis(100));
}

#[test]
#[ignore = "needs the rig and its GPU: cargo xtask rig run -- cargo test -p hypertk-video --test rig_player -- --ignored"]
fn hdr_description_reaches_the_compositor() {
    if std::env::var_os(CHILD).is_some() || std::env::var_os(SWITCH_CHILD).is_some() {
        return;
    }
    if support::require_tools().is_none() {
        return;
    }
    // What the compositor supports, and whether the GPU decodes the stream.
    let app = App::new(AppOptions {
        app_id: "org.example.hypertk-video-rig".into(),
        ..AppOptions::default()
    })
    .expect("app");
    let support_flags = WaylandOutputs::new(&app.connection(), &app.globals(), &app.event_loop())
        .expect("Wayland outputs")
        .color_support();
    let caps = VideoContext::new(&app.vulkan(), app.renderer(), &app.event_loop()).capabilities();
    drop(app);
    if caps.find(Codec::H265, 2, 10).is_none() {
        support::skip("the rig's GPU has no Vulkan video decoding for H.265 Main 10");
        return;
    }
    let video = match support::encode(
        &Spec::new(Encoder::X265, Container::Matroska)
            .hdr(Hdr::Pq)
            .frames(24)
            .rate(24),
    ) {
        Ok(path) => path,
        Err(e) => {
            support::skip(&format!("cannot make the HDR10 video: {e}"));
            return;
        }
    };
    let exe = std::env::current_exe().expect("test executable");
    let output = rig_command(
        &exe,
        &[
            (CHILD, video.to_str().expect("UTF-8 path")),
            ("WAYLAND_DEBUG", "1"),
            ("NO_COLOR", "1"),
        ],
    )
    .args([
        "--ignored",
        "--exact",
        "hdr_child_process",
        "--nocapture",
        "--test-threads=1",
    ])
    .output()
    .expect("child process");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let trace = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "child failed:\n{stdout}\n{}",
        tail(&trace)
    );
    if let Some(line) = stdout.lines().find(|l| l.contains("VIDEO-PATH")) {
        println!("child: {line}; colour support {support_flags:?}");
    }
    let passthrough = support_flags.available
        && support_flags.parametric
        && support_flags.set_luminances
        && support_flags.pq
        && support_flags.bt2020;
    let has = |needle: &str| trace.lines().any(|line| line.contains(needle));
    if passthrough {
        assert!(stdout.contains("VIDEO-PATH Some(Passthrough)"), "{stdout}");
        // ST 2084 PQ is 11, BT.2020 is 6 (color-management-v1).
        assert!(has(".set_tf_named(11)"), "no PQ transfer in the trace");
        assert!(
            has(".set_primaries_named(6)"),
            "no BT.2020 primaries in the trace"
        );
        assert!(
            has(".set_luminances(50, 1000, 203)"),
            "no set_luminances(50, 1000, 203) in the trace"
        );
    } else {
        // Tone mapped to SDR: the gamma 2.2 (2) / sRGB description, if any.
        assert!(stdout.contains("VIDEO-PATH Some(ToneMapped)"), "{stdout}");
        assert!(
            !has(".set_tf_named(11)"),
            "a PQ description without support"
        );
    }
    if support_flags.available && support_flags.parametric {
        assert!(
            trace
                .lines()
                .any(|l| l.contains("wp_image_description_v1#") && l.contains(".ready")),
            "the compositor never made the description ready"
        );
        assert!(
            has("wp_color_management_surface_v1#") && has(".set_image_description("),
            "no set_image_description in the trace"
        );
    }
}

/// The test video of the shell cases: the left colour in the first quarter
/// of the picture (64 of 256 columns), the right colour in the rest, so
/// that fit, crop and stretch put the boundary at different places.
fn quarter_colour_video() -> Option<PathBuf> {
    support::require_tools()?;
    let path = support::media_dir().join("quarter-colours-256x144-25f.mp4");
    if path.is_file() {
        return Some(path);
    }
    std::fs::create_dir_all(support::media_dir()).ok()?;
    let ffmpeg = support::find_tool("ffmpeg")?;
    let mut command = Command::new(ffmpeg);
    command.args(["-hide_banner", "-y", "-f", "lavfi", "-i"]);
    command.arg(format!(
        "color=c={LEFT}:s=64x144:r=25[a];color=c={RIGHT}:s=192x144:r=25[b];[a][b]hstack"
    ));
    command.args([
        "-frames:v",
        "25",
        "-pix_fmt",
        "yuv420p",
        "-c:v",
        "libx264",
        "-g",
        "12",
        "-f",
        "mp4",
    ]);
    let temp = support::media_dir().join(format!("quarter-colours.{}.tmp", std::process::id()));
    command.arg(&temp);
    if let Err(e) = support::run(command) {
        support::skip(&format!("cannot make the test video: {e}"));
        return None;
    }
    std::fs::rename(&temp, &path).ok()?;
    Some(path)
}

/// Whether `got` is `want` within 2 codes, as the compositor shows it or
/// mapped from the surface's gamma 2.2 description to an sRGB output
/// (IEC 61966-2-1).
fn shows(got: [u8; 3], want: [u8; 3]) -> bool {
    let mapped = want.map(|v| {
        let linear = (f64::from(v) / 255.0).powf(2.2);
        let srgb = if linear <= 0.003_130_8 {
            12.92 * linear
        } else {
            1.055 * linear.powf(1.0 / 2.4) - 0.055
        };
        (srgb * 255.0).round() as u8
    });
    let near = |a: [u8; 3], b: [u8; 3]| (0..3).all(|c| a[c].abs_diff(b[c]) <= 2);
    near(got, want) || near(got, mapped)
}

/// Checks the pixels of a screenshot: `(x, y, want, what)`.
fn assert_pixels(name: &str, checks: &[(usize, usize, [u8; 3], &str)]) {
    let shot = screenshot(name);
    for &(x, y, want, what) in checks {
        let got = shot.at(x, y);
        assert!(
            shows(got, want),
            "{name}: pixel ({x}, {y}) is {got:?}, want {what} {want:?}"
        );
    }
}

fn first_frames(events: &[(Instant, PlayerEvent)]) -> usize {
    events
        .iter()
        .filter(|(_, e)| *e == PlayerEvent::FirstFrame)
        .count()
}

/// What hyper-shell's P5 does with a player (hypertk-video.md section 8,
/// SHELL-P5.md sections 7 and 8): a surface output below the window's own
/// content (`above_parent: false`) that starts hidden, `set_visible`,
/// `set_fill` (fit, crop, stretch), `restart` and `reload` on a surface
/// output, two surface outputs of one player, and dropping one of them.
/// Expected pixels: ffmpeg's decoding of the test video converted with
/// BT.601 (tests/player_support), placed as the module docs of
/// `player::convert` say (fit: scaled to fit with black bars; crop:
/// scaled to cover, centred; stretch: the whole output).
#[test]
#[ignore = "needs the rig and its GPU: cargo xtask rig run -- cargo test -p hypertk-video --test rig_player -- --ignored"]
fn surface_outputs_as_the_shell_uses_them() {
    if std::env::var_os(CHILD).is_some() || std::env::var_os(SWITCH_CHILD).is_some() {
        return;
    }
    hypertk::core::log::init_for_tests();
    let Some(path) = quarter_colour_video() else {
        return;
    };
    let s = scene(PlayerOptions::default(), DisplayColor { hdr: false });
    if VideoContext::new(&s.app.vulkan(), s.app.renderer(), &s.app.event_loop())
        .capabilities()
        .find(Codec::H264, 100, 8)
        .is_none()
    {
        support::skip("the rig's GPU has no Vulkan video decoding for H.264 High");
        return;
    }
    // The window's own content: an opaque green rectangle over its left
    // half, the rest transparent.
    let rectangle = Rectangle::new();
    rectangle.color.set(Color::new(0.0, 1.0, 0.0, 1.0));
    s.window.add(&rectangle);
    let mut size = None;
    assert!(
        dispatch_until(&s.app, Duration::from_secs(10), || {
            let known = s.window.size();
            if s.window.surface().is_some() && known.width > 0.0 && known.height > 0.0 {
                size = Some(known);
            }
            size.is_some()
        }),
        "the layer window was not mapped"
    );
    let size = size.expect("mapped");
    let (w, h) = (size.width as u32, size.height as u32);
    rectangle.width.set(size.width / 2.0);
    rectangle.height.set(size.height);
    s.window.request_frame();
    settle(&s.app, Duration::from_millis(300));
    // What shows where nothing of this test is drawn.
    let background = screenshot("shell-background").at(3 * w as usize / 4, h as usize / 2);

    let parent = s.window.surface().expect("the window's surface");
    let below = s
        .player
        .add_surface_output(
            &s.outputs,
            &parent,
            SurfaceOutputOptions {
                display: DisplayColor { hdr: false },
                fill: FillMode::Stretch,
                above_parent: false,
                visible: false,
            },
        )
        .expect("surface output");
    below.set_geometry(0, 0, w, h);
    s.window.request_frame();
    s.player.set_source(Some(&path));
    // Hidden and nothing else shows the video: no frame is presented.
    settle(&s.app, Duration::from_millis(1500));
    assert_eq!(
        first_frames(&s.events.borrow()),
        0,
        "presented while hidden"
    );
    assert!(s.player.notice().is_none(), "{:?}", s.player.notice());
    let (cx, cy) = (w as usize, h as usize);
    assert_pixels(
        "shell-hidden",
        &[(3 * cx / 4, cy / 2, background, "the background")],
    );

    // Visible: the video under the window's content (stretched over the
    // whole output: the left colour in its first quarter).
    below.set_visible(true);
    assert!(
        dispatch_until(&s.app, Duration::from_secs(10), || first_frames(
            &s.events.borrow()
        ) == 1),
        "no first frame once visible: {:?}",
        s.player.notice()
    );
    settle(&s.app, Duration::from_millis(300));
    let left = expected_colour(&path, 32, 72);
    let right = expected_colour(&path, 160, 72);
    let green = [0, 255, 0];
    assert_pixels(
        "shell-below",
        &[
            // The parent's opaque content covers the video ...
            (cx / 8, cy / 2, green, "the parent's rectangle"),
            (3 * cx / 8, cy / 2, green, "the parent's rectangle"),
            // ... and its transparent part shows the video under it.
            (5 * cx / 8, cy / 2, right, "the video's right colour"),
            (7 * cx / 8, cy / 2, right, "the video's right colour"),
        ],
    );
    // Hidden again: the parent's content and the background.
    below.set_visible(false);
    settle(&s.app, Duration::from_millis(300));
    assert_pixels(
        "shell-hidden-again",
        &[
            (cx / 8, cy / 2, green, "the parent's rectangle"),
            (3 * cx / 4, cy / 2, background, "the background"),
        ],
    );
    below.set_visible(true);
    rectangle.color.set(Color::TRANSPARENT);
    s.window.request_frame();

    // Fill modes on a square output of side `q` at the window's origin:
    // the 16:9 picture with its boundary at a quarter of its width.
    let q = w.min(h) / 2;
    below.set_geometry(0, 0, q, q);
    s.window.request_frame();
    let qs = q as usize;
    let (x, top, middle) = (qs * 15 / 100, qs / 10, qs / 2);
    below.set_fill(FillMode::Fit);
    settle(&s.app, Duration::from_millis(400));
    // Fit: the picture is q × 0.5625 q in the middle, black above and
    // below; the boundary at q / 4.
    assert_pixels(
        "shell-fit",
        &[
            (x, top, [0, 0, 0], "a black bar"),
            (x, middle, left, "the left colour"),
            (qs * 35 / 100, middle, right, "the right colour"),
        ],
    );
    below.set_fill(FillMode::Crop);
    settle(&s.app, Duration::from_millis(400));
    // Crop: scaled to the height, 1.78 q wide, centred: the boundary at
    // q (64 / 144 − 0.389) = 0.056 q.
    assert_pixels(
        "shell-crop",
        &[
            (x, top, right, "the right colour"),
            (x, middle, right, "the right colour"),
            (qs / 50, middle, left, "the left colour"),
        ],
    );
    below.set_fill(FillMode::Stretch);
    settle(&s.app, Duration::from_millis(400));
    assert_pixels(
        "shell-stretch",
        &[
            (x, top, left, "the left colour"),
            (x, middle, left, "the left colour"),
            (qs * 35 / 100, middle, right, "the right colour"),
        ],
    );

    // Restart: back to the first frame (from the middle of the one-second
    // loop).
    assert!(
        dispatch_until(&s.app, Duration::from_secs(3), || {
            let position = s.player.position();
            position > Duration::from_millis(500) && position < Duration::from_millis(800)
        }),
        "the position does not advance"
    );
    s.player.restart();
    settle(&s.app, Duration::from_millis(100));
    assert!(
        s.player.position() < Duration::from_millis(250),
        "{:?} after a restart",
        s.player.position()
    );
    // Reload: the file is opened again and shown from its first frame.
    s.player.reload();
    assert_eq!(s.player.state(), PlayerState::Opening);
    assert!(
        dispatch_until(&s.app, Duration::from_secs(10), || first_frames(
            &s.events.borrow()
        ) == 2),
        "no first frame after the reload: {:?}",
        s.player.notice()
    );
    assert_eq!(s.player.state(), PlayerState::Playing);

    // Two outputs of one player: the left and the right half, stretched.
    below.set_geometry(0, 0, w / 2, h);
    let second = s
        .player
        .add_surface_output(
            &s.outputs,
            &parent,
            SurfaceOutputOptions {
                display: DisplayColor { hdr: false },
                fill: FillMode::Stretch,
                above_parent: true,
                visible: true,
            },
        )
        .expect("a second surface output");
    second.set_geometry((w / 2) as i32, 0, w - w / 2, h);
    s.window.request_frame();
    settle(&s.app, Duration::from_millis(500));
    let half = cx / 2;
    assert_pixels(
        "shell-two-outputs",
        &[
            (half / 8, cy / 2, left, "the first output's left colour"),
            (half / 2, cy / 2, right, "the first output's right colour"),
            (
                half + half / 8,
                cy / 2,
                left,
                "the second output's left colour",
            ),
            (
                half + half / 2,
                cy / 2,
                right,
                "the second output's right colour",
            ),
        ],
    );
    // Dropping the second one: its place shows the background, the first
    // one plays on.
    drop(second);
    s.window.request_frame();
    settle(&s.app, Duration::from_millis(300));
    let position = s.player.position();
    settle(&s.app, Duration::from_millis(300));
    assert_ne!(s.player.position(), position, "the player stopped");
    assert_eq!(s.player.state(), PlayerState::Playing);
    assert_pixels(
        "shell-one-output",
        &[
            (half / 8, cy / 2, left, "the first output's left colour"),
            (half + half / 2, cy / 2, background, "the background"),
        ],
    );
    drop(below);
    settle(&s.app, Duration::from_millis(100));
}

/// The child of `hdr_switches_at_run_time` (runs only with
/// `HYPERTK_VIDEO_RIG_SWITCH` set to the video).
#[test]
#[ignore = "the child of hdr_switches_at_run_time"]
fn hdr_switch_child_process() {
    let Some(video) = std::env::var_os(SWITCH_CHILD) else {
        return;
    };
    let path = PathBuf::from(video);
    let s = scene(PlayerOptions::default(), DisplayColor { hdr: true });
    assert!(dispatch_until(&s.app, Duration::from_secs(10), || s.ensure_output()));
    s.player.set_source(Some(&path));
    let shown = dispatch_until(&s.app, Duration::from_secs(15), || {
        s.events
            .borrow()
            .iter()
            .any(|(_, e)| *e == PlayerEvent::FirstFrame)
    });
    assert!(shown, "no first frame: {:?}", s.player.notice());
    let path_now = |s: &Scene| {
        settle(&s.app, Duration::from_millis(400));
        s.output.borrow().as_ref().and_then(SurfaceOutput::path)
    };
    let mut paths = vec![path_now(&s)];
    let output = |s: &Scene, f: &dyn Fn(&SurfaceOutput)| {
        if let Some(output) = s.output.borrow().as_ref() {
            f(output);
        }
    };
    // The output's colour mode changes: SDR, then HDR again.
    output(&s, &|o| o.set_display(DisplayColor { hdr: false }));
    paths.push(path_now(&s));
    output(&s, &|o| o.set_display(DisplayColor { hdr: true }));
    paths.push(path_now(&s));
    // The settings change on the running player: tone mapping, then
    // passthrough again.
    s.player.set_hdr(HdrSettings {
        mode: HdrMode::ToneMap,
        ..HdrSettings::default()
    });
    paths.push(path_now(&s));
    s.player.set_hdr(HdrSettings::default());
    paths.push(path_now(&s));
    println!("VIDEO-PATHS {paths:?}");
    drop(s.output.borrow_mut().take());
    settle(&s.app, Duration::from_millis(100));
}

/// `SurfaceOutput::set_display` and `Player::set_hdr` switch a running
/// output between passthrough and tone mapping (hypertk-video.md section
/// 8: `set_display` from the output's colour, `set_hdr` on settings
/// changes); the protocol trace of a child process shows each switch's
/// image description (PQ = 11, gamma 2.2 = 2 in color-management-v1).
#[test]
#[ignore = "needs the rig and its GPU: cargo xtask rig run -- cargo test -p hypertk-video --test rig_player -- --ignored"]
fn hdr_switches_at_run_time() {
    if std::env::var_os(CHILD).is_some() || std::env::var_os(SWITCH_CHILD).is_some() {
        return;
    }
    if support::require_tools().is_none() {
        return;
    }
    let app = App::new(AppOptions {
        app_id: "org.example.hypertk-video-rig".into(),
        ..AppOptions::default()
    })
    .expect("app");
    let support_flags = WaylandOutputs::new(&app.connection(), &app.globals(), &app.event_loop())
        .expect("Wayland outputs")
        .color_support();
    let caps = VideoContext::new(&app.vulkan(), app.renderer(), &app.event_loop()).capabilities();
    drop(app);
    if caps.find(Codec::H265, 2, 10).is_none() {
        support::skip("the rig's GPU has no Vulkan video decoding for H.265 Main 10");
        return;
    }
    let video = match support::encode(
        &Spec::new(Encoder::X265, Container::Matroska)
            .hdr(Hdr::Pq)
            .frames(24)
            .rate(24),
    ) {
        Ok(path) => path,
        Err(e) => {
            support::skip(&format!("cannot make the HDR10 video: {e}"));
            return;
        }
    };
    let exe = std::env::current_exe().expect("test executable");
    let output = rig_command(
        &exe,
        &[
            (SWITCH_CHILD, video.to_str().expect("UTF-8 path")),
            ("WAYLAND_DEBUG", "1"),
            ("NO_COLOR", "1"),
        ],
    )
    .args([
        "--ignored",
        "--exact",
        "hdr_switch_child_process",
        "--nocapture",
        "--test-threads=1",
    ])
    .output()
    .expect("child process");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let trace = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "child failed:\n{stdout}\n{}",
        tail(&trace)
    );
    let line = stdout
        .lines()
        .find(|l| l.contains("VIDEO-PATHS"))
        .unwrap_or_else(|| panic!("no paths from the child: {stdout}"));
    println!("child: {line}; colour support {support_flags:?}");
    let passthrough = support_flags.available
        && support_flags.parametric
        && support_flags.set_luminances
        && support_flags.pq
        && support_flags.bt2020;
    let (p, t) = ("Some(Passthrough)", "Some(ToneMapped)");
    let want = if passthrough {
        format!("VIDEO-PATHS [{p}, {t}, {p}, {t}, {p}]")
    } else {
        format!("VIDEO-PATHS [{t}, {t}, {t}, {t}, {t}]")
    };
    assert!(line.contains(&want), "{line}, want {want}");
    if passthrough {
        // The surface's descriptions in order: PQ, SDR, PQ, SDR, PQ (each
        // `set_image_description` names the description made just before).
        let tfs: Vec<&str> = trace
            .lines()
            .filter(|l| l.contains("wp_image_description_creator_params_v1#"))
            .filter_map(|l| {
                if l.contains(".set_tf_named(11)") {
                    Some("pq")
                } else if l.contains(".set_tf_named(2)") || l.contains(".set_tf_named(9)") {
                    Some("sdr")
                } else {
                    None
                }
            })
            .collect();
        let mut switches: Vec<&str> = tfs.clone();
        switches.dedup();
        assert_eq!(
            switches,
            ["pq", "sdr", "pq", "sdr", "pq"],
            "the descriptions' transfer functions in order: {tfs:?}"
        );
        let set = trace
            .lines()
            .filter(|l| {
                l.contains("wp_color_management_surface_v1#")
                    && l.contains(".set_image_description(")
            })
            .count();
        assert!(
            set >= 5,
            "{set} set_image_description requests for five paths"
        );
    }
}

/// The last lines of a long text.
fn tail(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(40)..].join("\n")
}
