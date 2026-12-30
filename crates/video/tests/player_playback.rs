// HyperTK, no upstream counterpart: the player end to end on the real GPU
// (HYPERTK_TEST_REAL_GPU=1; elsewhere it prints why it is skipped): a
// headless `VideoContext` plays test streams made with the system's ffmpeg
// into the scene texture. Checked: frames advance at the stream's rate,
// the loop restarts at the loop duration, pause and resume hold the
// position (within one 60 Hz refresh), a restart goes back to the start,
// and the published texture, read back through the renderer, equals the
// converter's output for the same decoded frame (decoded again here with
// the crate's decoder). A player paused before its first frame still shows
// that frame (hyper-shell's SHELL-P5.md section 8, mpvbackground's
// wallpaper made under a fullscreen window), also when the demand comes
// later and after a restart while paused; a file that fails in the middle
// of playback (truncated while it plays) ends in the notice with the scene
// texture cleared (the player's module docs: the player then shows
// nothing). An AV1 file whose sequence header names a maximum frame size
// beyond the device's (SVT-AV1 switch frames) plays at its frames' size.
// `harness = false`.

mod player_support;
mod support;

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use hypertk::core::geom::{Color, Rect};
use hypertk::core::{EventLoop, Subscription};
use hypertk::render::{Renderer, RendererOptions};
use hypertk::scene::{FillMode as SceneFill, ImageNode, LiveFrame, NodeKind, Scene};
use hypertk::text::FontDb;
use hypertk_video::container::Demuxer;
use hypertk_video::decode::{DecodedFrame, DecoderConfig, create_decoder};
use hypertk_video::player::{
    ColorSupport, ConvertParams, Converter, FillMode, HdrSettings, Player, PlayerEvent,
    PlayerOptions, PlayerState, VideoContext, choose_path,
};
use hypertk_video::{Codec, TimeBase};
use hyperwm_vulkan::{Context, ContextOptions, vk};
use player_support::Results;
use support::{Container, Encoder, Hdr, Spec};

/// One refresh at 60 Hz: the tolerance of the timing checks.
const REFRESH: Duration = Duration::from_micros(16_667);
/// Extra slack for the loop's own wake-ups.
const SLACK: Duration = Duration::from_millis(4);

struct Fixture {
    ctx: Context,
    renderer: Rc<RefCell<Renderer>>,
    event_loop: EventLoop,
    video: VideoContext,
    fonts: FontDb,
}

/// What a player did, with the instants.
#[derive(Default)]
struct Record {
    events: Vec<(Instant, PlayerEvent)>,
    frames: Vec<(Instant, LiveFrame)>,
}

fn dispatch_until(
    event_loop: &EventLoop,
    timeout: Duration,
    mut done: impl FnMut() -> bool,
) -> bool {
    let deadline = Instant::now() + timeout;
    while !done() {
        if Instant::now() >= deadline {
            return false;
        }
        event_loop
            .dispatch(Some(Duration::from_millis(2)))
            .expect("dispatch");
    }
    true
}

fn dispatch_for(event_loop: &EventLoop, duration: Duration) {
    dispatch_until(event_loop, duration, || false);
}

/// Renders `frame`'s texture 1:1 and returns the RGBA8 pixels.
fn read_texture(fixture: &Fixture, frame: &LiveFrame) -> Vec<u8> {
    let (width, height) = frame.size;
    let mut scene = Scene::new();
    let root = scene.root();
    scene.append(
        root,
        NodeKind::Image(ImageNode {
            rect: Rect::new(0.0, 0.0, width as f32, height as f32),
            texture: frame.texture,
            texture_size: frame.size,
            source_rect: None,
            fill_mode: SceneFill::Stretch,
            smooth: false,
            mipmap: false,
            tint: Color::WHITE,
        }),
    );
    fixture
        .renderer
        .borrow_mut()
        .render_to_pixels(
            &scene,
            width,
            height,
            1.0,
            Color::TRANSPARENT,
            &fixture.fonts,
        )
        .expect("render_to_pixels")
}

/// Every frame of `path` in output order, decoded with the crate's decoder.
fn decode_all(video: &VideoContext, path: &Path) -> Vec<DecodedFrame> {
    let device = video.device().expect("video device");
    let mut demuxer = Demuxer::open(path).expect("demuxer");
    let track = demuxer.selected_track().clone();
    let mut config = DecoderConfig::new(track);
    config.extra_pictures = 64;
    let mut decoder = create_decoder(&device, &config).expect("decoder");
    let mut frames = Vec::new();
    while let Some(packet) = demuxer.next_packet().expect("packet") {
        decoder.decode(&packet).expect("decode");
        while let Some(frame) = decoder.next_frame() {
            frames.push(frame);
        }
    }
    decoder.flush().expect("flush");
    while let Some(frame) = decoder.next_frame() {
        frames.push(frame);
    }
    frames
}

fn stream(spec: &Spec) -> Option<std::path::PathBuf> {
    match support::encode(spec) {
        Ok(path) => Some(path),
        Err(e) => {
            support::skip(&format!("{}: {e}", spec.file_name()));
            None
        }
    }
}

/// Plays `path` (a loop of `loop_frames` frames at `rate`) and checks the
/// pacing, the loops, pause, resume, restart and the content.
fn play(fixture: &Fixture, path: &Path, rate: u32, loop_frames: u32, hdr: HdrSettings) {
    let player = Player::new(
        &fixture.video,
        PlayerOptions {
            hdr,
            ..PlayerOptions::default()
        },
    );
    let record = Rc::new(RefCell::new(Record::default()));
    let r = record.clone();
    let _events = player.subscribe(move |event| {
        r.borrow_mut().events.push((Instant::now(), event.clone()));
    });
    let texture = player.texture();
    let r = record.clone();
    let _frames = texture.subscribe(move |frame| {
        if let Some(frame) = frame {
            r.borrow_mut().frames.push((Instant::now(), *frame));
        }
    });
    let demand = texture.demand();
    player.set_source(Some(path));
    assert_eq!(player.state(), PlayerState::Opening);
    let first = |record: &Record| {
        record
            .events
            .iter()
            .find(|(_, e)| *e == PlayerEvent::FirstFrame)
            .map(|(t, _)| *t)
    };
    assert!(
        dispatch_until(&fixture.event_loop, Duration::from_secs(15), || first(
            &record.borrow()
        )
        .is_some()),
        "no first frame; events {:?}, notice {:?}",
        record.borrow().events,
        player.notice()
    );
    assert_eq!(player.state(), PlayerState::Playing);
    let info = player.info().expect("stream information");
    // Three loops and a bit.
    let period = Duration::from_secs_f64(f64::from(loop_frames) / f64::from(rate));
    dispatch_for(&fixture.event_loop, period * 3 + period / 4);

    let rec = record.borrow();
    let start = first(&rec).expect("first frame");
    let frame_time = Duration::from_secs_f64(1.0 / f64::from(rate));
    // Frames advance: the stream's rate, every publication on its slot.
    let frames: Vec<&(Instant, LiveFrame)> =
        rec.frames.iter().filter(|(t, _)| *t >= start).collect();
    let expected = (3 * loop_frames) as usize;
    assert!(
        frames.len() + 2 >= expected,
        "{} frames published in three loops of {loop_frames}",
        frames.len()
    );
    for (t, frame) in &frames {
        let since = t.duration_since(start);
        let slots = since.as_secs_f64() / frame_time.as_secs_f64();
        let off = (slots - slots.round()).abs() * frame_time.as_secs_f64();
        assert!(
            Duration::from_secs_f64(off) <= REFRESH + SLACK,
            "frame {} published {:?} off its slot",
            frame.serial,
            Duration::from_secs_f64(off)
        );
        assert_eq!(frame.size, (info.width, info.height));
    }
    assert!(frames.windows(2).all(|w| w[1].1.serial > w[0].1.serial));
    // The loop restarts at the loop duration.
    for n in 1..=3u64 {
        let at = rec
            .events
            .iter()
            .find(|(_, e)| *e == PlayerEvent::Looped(n))
            .map(|(t, _)| *t)
            .unwrap_or_else(|| panic!("no Looped({n}); events {:?}", rec.events));
        let since = at.duration_since(start);
        let want = period * n as u32;
        let error = since.abs_diff(want);
        assert!(
            error <= REFRESH + SLACK,
            "loop {n} at {since:?}, want {want:?}"
        );
    }
    drop(rec);

    // Pause: nothing new, the position holds.
    player.set_paused(true);
    assert_eq!(player.state(), PlayerState::Paused);
    let held = player.position();
    let published = record.borrow().frames.len();
    dispatch_for(&fixture.event_loop, Duration::from_millis(400));
    assert_eq!(
        record.borrow().frames.len(),
        published,
        "frames while paused"
    );
    assert_eq!(player.position(), held);

    // The shown frame equals the converter's output of the same decoded
    // frame.
    let shown = texture.frame().expect("a shown frame");
    let pixels = read_texture(fixture, &shown);
    let decoded = decode_all(&fixture.video, path);
    let mut converter =
        Converter::new(&fixture.video.device().expect("device")).expect("converter");
    let index = decoded
        .iter()
        .rposition(|f| {
            let first_pts = decoded[0].pts;
            TimeBase::to_duration(f.time_base, f.pts - first_pts).is_some_and(|d| d <= held)
        })
        .expect("a decoded frame at the position");
    let mut best = u32::MAX;
    let first_candidate = index.saturating_sub(1);
    for frame in decoded
        .iter()
        .skip(first_candidate)
        .take(index + 2 - first_candidate)
    {
        let params = ConvertParams {
            color: frame.color,
            hdr: frame.hdr,
            path: choose_path(&frame.color, &hdr, None, &ColorSupport::default(), false),
            settings: hdr,
            fill: FillMode::Stretch,
            sample_aspect: frame.sample_aspect,
            dither: true,
        };
        let want = converter
            .convert_to_pixels(
                &frame.picture,
                &params,
                shown.size.0,
                shown.size.1,
                vk::Format::R8G8B8A8_UNORM,
            )
            .expect("convert");
        let worst = pixels
            .iter()
            .zip(&want)
            .enumerate()
            .filter(|(i, _)| i % 4 != 3)
            .map(|(_, (a, b))| u32::from(a.abs_diff(*b)))
            .max()
            .unwrap_or(u32::MAX);
        best = best.min(worst);
    }
    assert!(
        best <= 1,
        "the published frame differs from the conversion by {best}"
    );
    drop(decoded);

    // Resume: the position continues from where it was.
    player.set_paused(false);
    assert_eq!(player.state(), PlayerState::Playing);
    let resumed = player.position();
    assert!(resumed.abs_diff(held) <= REFRESH, "{held:?} → {resumed:?}");
    let before = record.borrow().frames.len();
    dispatch_for(&fixture.event_loop, period / 2);
    assert!(
        record.borrow().frames.len() > before,
        "no frames after resuming"
    );

    // Restart: back to the beginning.
    player.restart();
    dispatch_for(&fixture.event_loop, Duration::from_millis(200));
    assert!(
        player.position() < Duration::from_millis(200) + REFRESH,
        "{:?} after a restart",
        player.position()
    );

    // Without demand the player stops publishing.
    drop(demand);
    dispatch_for(&fixture.event_loop, Duration::from_millis(50));
    let idle = record.borrow().frames.len();
    dispatch_for(&fixture.event_loop, Duration::from_millis(300));
    assert_eq!(record.borrow().frames.len(), idle, "frames without demand");
}

fn sdr_h264(fixture: &Fixture) {
    let spec = Spec::new(Encoder::X264, Container::Mp4)
        .frames(25)
        .rate(25)
        .gop(12);
    let Some(path) = stream(&spec) else { return };
    let hdr = HdrSettings {
        peak_detection: false,
        ..HdrSettings::default()
    };
    play(fixture, &path, 25, 25, hdr);
}

fn sdr_h264_matroska_30fps(fixture: &Fixture) {
    let spec = Spec::new(Encoder::X264, Container::Matroska)
        .frames(30)
        .rate(30)
        .no_b_frames();
    let Some(path) = stream(&spec) else { return };
    play(fixture, &path, 30, 30, HdrSettings::default());
}

fn hdr10_h265_tone_mapped(fixture: &Fixture) {
    let caps = fixture.video.capabilities();
    if caps.find(Codec::H265, 2, 10).is_none() {
        support::skip("the device does not decode H.265 Main 10");
        return;
    }
    let spec = Spec::new(Encoder::X265, Container::Matroska)
        .hdr(Hdr::Pq)
        .frames(24)
        .rate(24);
    let Some(path) = stream(&spec) else { return };
    let hdr = HdrSettings {
        peak_detection: false,
        ..HdrSettings::default()
    };
    play(fixture, &path, 24, 24, hdr);
}

fn av1(fixture: &Fixture) {
    let caps = fixture.video.capabilities();
    if caps.find(Codec::Av1, 0, 8).is_none() {
        support::skip("the device does not decode AV1 Main");
        return;
    }
    let spec = Spec::new(Encoder::Aom, Container::WebM).frames(24).rate(24);
    let Some(path) = stream(&spec) else { return };
    play(fixture, &path, 24, 24, HdrSettings::default());
}

/// SVT-AV1 with switch frames writes 16384 × 8704 as the sequence
/// header's maximum for a 320 × 176 video (AV1 5.9.5: the frames code their
/// own size): the player sizes everything by the frames and plays it.
fn av1_maximum_beyond_the_device(fixture: &Fixture) {
    let caps = fixture.video.capabilities();
    let Some(support) = caps.find(Codec::Av1, 0, 8) else {
        support::skip("the device does not decode AV1 Main");
        return;
    };
    assert!(support.max_coded_extent.0 < 16384 || support.max_coded_extent.1 < 8704);
    let spec = Spec::new(Encoder::SvtAv1, Container::Mp4)
        .size(320, 176)
        .frames(24)
        .rate(24)
        .arg("-svtav1-params")
        .arg("sframe-dist=6");
    let Some(path) = stream(&spec) else { return };
    play(fixture, &path, 24, 24, HdrSettings::default());
}

fn notices(fixture: &Fixture) {
    let player = Player::new(&fixture.video, PlayerOptions::default());
    player.set_source(None);
    assert_eq!(player.state(), PlayerState::Notice);
    assert_eq!(
        player.notice().map(|n| n.title()),
        Some("No video selected")
    );
    let missing = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("no-such-file.mp4");
    player.set_source(Some(&missing));
    assert!(dispatch_until(
        &fixture.event_loop,
        Duration::from_secs(5),
        || player.state() == PlayerState::Notice
    ));
    assert_eq!(
        player.notice().map(|n| n.title()),
        Some("Video file not found")
    );
    assert!(player.texture().frame().is_none());
}

/// The instant of the first `FirstFrame` event.
fn first_frame(record: &Record) -> Option<Instant> {
    record
        .events
        .iter()
        .find(|(_, e)| *e == PlayerEvent::FirstFrame)
        .map(|(t, _)| *t)
}

/// A player recording its events and the texture's published frames.
fn recorded_player(fixture: &Fixture) -> (Player, Rc<RefCell<Record>>, Vec<Subscription>) {
    let player = Player::new(&fixture.video, PlayerOptions::default());
    let record = Rc::new(RefCell::new(Record::default()));
    let r = record.clone();
    let events = player.subscribe(move |event| {
        r.borrow_mut().events.push((Instant::now(), event.clone()));
    });
    let r = record.clone();
    let frames = player.texture().subscribe(move |frame| {
        if let Some(frame) = frame {
            r.borrow_mut().frames.push((Instant::now(), *frame));
        }
    });
    (player, record, vec![events, frames])
}

/// SHELL-P5.md section 8: "A paused player that never presented draws its
/// first frame"; mpvbackground creates a wallpaper under a fullscreen
/// window paused and it still shows its first frame.
fn paused_before_the_first_frame(fixture: &Fixture) {
    let spec = Spec::new(Encoder::X264, Container::Mp4)
        .frames(25)
        .rate(25)
        .gop(12);
    let Some(path) = stream(&spec) else { return };
    let (player, record, _subscriptions) = recorded_player(fixture);
    let texture = player.texture();
    let demand = texture.demand();
    player.set_paused(true);
    player.set_source(Some(&path));
    assert!(
        dispatch_until(&fixture.event_loop, Duration::from_secs(15), || {
            first_frame(&record.borrow()).is_some()
        }),
        "a player paused before its first frame never showed it; state {:?}, events {:?}",
        player.state(),
        record.borrow().events
    );
    assert_eq!(player.state(), PlayerState::Paused);
    let shown = texture.frame().expect("the first frame is published");
    let info = player.info().expect("stream information");
    assert_eq!(shown.size, (info.width, info.height));
    // Still paused: the position holds at the start, nothing new comes.
    let published = record.borrow().frames.len();
    assert_eq!(published, 1, "exactly the first frame while paused");
    dispatch_for(&fixture.event_loop, Duration::from_millis(400));
    assert_eq!(
        record.borrow().frames.len(),
        published,
        "frames while paused"
    );
    assert_eq!(player.position(), Duration::ZERO);
    // Resuming plays on from the first frame.
    player.set_paused(false);
    assert_eq!(player.state(), PlayerState::Playing);
    dispatch_for(&fixture.event_loop, Duration::from_millis(400));
    assert!(
        record.borrow().frames.len() > published + 3,
        "no frames after resuming"
    );
    // A restart while paused shows the first frame again.
    player.set_paused(true);
    dispatch_for(&fixture.event_loop, Duration::from_millis(100));
    let before = record.borrow().frames.len();
    player.restart();
    assert!(
        dispatch_until(&fixture.event_loop, Duration::from_secs(5), || record
            .borrow()
            .frames
            .len()
            > before),
        "no frame after a restart while paused"
    );
    assert_eq!(player.position(), Duration::ZERO);
    dispatch_for(&fixture.event_loop, Duration::from_millis(300));
    assert_eq!(record.borrow().frames.len(), before + 1);
    drop(demand);
    drop(player);

    // Paused without demand: the first frame is decoded and shown as soon
    // as something shows the video, though still paused.
    let (player, record, _subscriptions) = recorded_player(fixture);
    let texture = player.texture();
    player.set_paused(true);
    player.set_source(Some(&path));
    dispatch_for(&fixture.event_loop, Duration::from_secs(2));
    assert!(
        record.borrow().frames.is_empty(),
        "published without demand"
    );
    assert!(player.notice().is_none(), "{:?}", player.notice());
    let asked = Instant::now();
    let _demand = texture.demand();
    assert!(
        dispatch_until(&fixture.event_loop, Duration::from_secs(5), || record
            .borrow()
            .frames
            .len()
            == 1),
        "no first frame once demanded while paused"
    );
    // The frame was decoded already: it shows within a few refreshes.
    assert!(
        asked.elapsed() < Duration::from_millis(250),
        "the first frame took {:?} after the demand",
        asked.elapsed()
    );
    assert_eq!(player.state(), PlayerState::Paused);
}

/// The player's module docs: after a fatal error the player shows nothing
/// (the shell draws the notice), so the scene texture loses its frame as
/// the surfaces lose their buffers.
fn failure_mid_playback_clears_the_texture(fixture: &Fixture) {
    let spec = Spec::new(Encoder::X264, Container::Mp4)
        .frames(25)
        .rate(25)
        .gop(12);
    let Some(source) = stream(&spec) else { return };
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("player-playback");
    std::fs::create_dir_all(&dir).expect("directory");
    let path = dir.join(format!("truncated-{}.mp4", std::process::id()));
    std::fs::copy(&source, &path).expect("copy the test video");
    let (player, record, _subscriptions) = recorded_player(fixture);
    let texture = player.texture();
    let _demand = texture.demand();
    player.set_source(Some(&path));
    assert!(
        dispatch_until(&fixture.event_loop, Duration::from_secs(15), || record
            .borrow()
            .frames
            .len()
            >= 3),
        "no playback: {:?}",
        player.notice()
    );
    assert!(texture.frame().is_some());
    // The file loses its contents while it plays: the demuxer's reads fail,
    // the next loop has no frames, the thread reports the notice.
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .and_then(|file| file.set_len(0))
        .expect("truncate");
    let noticed = dispatch_until(&fixture.event_loop, Duration::from_secs(10), || {
        player.state() == PlayerState::Notice
    });
    let _ = std::fs::remove_file(&path);
    assert!(
        noticed,
        "no notice after the file failed: {:?}",
        player.state()
    );
    assert_eq!(
        player.notice().map(|n| n.title()),
        Some("Video format not supported")
    );
    assert!(
        record
            .borrow()
            .events
            .iter()
            .any(|(_, e)| matches!(e, PlayerEvent::Notice(Some(_)))),
        "no notice event"
    );
    assert!(
        texture.frame().is_none(),
        "the scene texture still shows the last frame under the notice"
    );
    let published = record.borrow().frames.len();
    dispatch_for(&fixture.event_loop, Duration::from_millis(200));
    assert_eq!(record.borrow().frames.len(), published);
    assert!(texture.frame().is_none());
}

fn main() {
    if !support::real_gpu() {
        support::skip("set HYPERTK_TEST_REAL_GPU=1 to play videos on the real GPU");
        return;
    }
    if support::require_tools().is_none() {
        return;
    }
    hypertk::core::log::init_for_tests();
    let ctx = match Context::new(&ContextOptions {
        application_name: "hypertk-video playback tests".into(),
        ..ContextOptions::default()
    }) {
        Ok(ctx) => ctx,
        Err(e) => {
            support::skip(&format!("no Vulkan device ({e})"));
            return;
        }
    };
    println!("device: {}", ctx.info().name);
    let renderer = Rc::new(RefCell::new(
        Renderer::new(&ctx, RendererOptions::default()).expect("renderer"),
    ));
    let event_loop = EventLoop::new().expect("event loop");
    let video = VideoContext::new(&ctx, renderer.clone(), &event_loop);
    if let Err(e) = video.device() {
        support::skip(&format!("no video device: {e}"));
        return;
    }
    if video.capabilities().find(Codec::H264, 100, 8).is_none() {
        support::skip("no Vulkan video decode queue for H.264 High");
        return;
    }
    let fixture = Fixture {
        ctx,
        renderer,
        event_loop,
        video,
        fonts: FontDb::new(),
    };
    let mut results = Results::default();
    results.run("notices", || notices(&fixture));
    results.run("sdr_h264", || sdr_h264(&fixture));
    results.run("sdr_h264_matroska_30fps", || {
        sdr_h264_matroska_30fps(&fixture)
    });
    results.run("hdr10_h265_tone_mapped", || {
        hdr10_h265_tone_mapped(&fixture)
    });
    results.run("av1", || av1(&fixture));
    results.run("av1_maximum_beyond_the_device", || {
        av1_maximum_beyond_the_device(&fixture)
    });
    results.run("paused_before_the_first_frame", || {
        paused_before_the_first_frame(&fixture)
    });
    results.run("failure_mid_playback_clears_the_texture", || {
        failure_mid_playback_clears_the_texture(&fixture)
    });
    let _ = &fixture.ctx;
    results.finish();
}
