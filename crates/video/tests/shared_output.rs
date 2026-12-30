//! HyperTK, no upstream counterpart: the player's shared-image output (docs/EMBEDDED.md section 5.4; unit
//! video-shared), on lavapipe (the real GPU with HYPERTK_TEST_REAL_GPU=1).
//!
//! Pictures with known Y′CbCr values are uploaded and converted into the ring (`SharedOutput::convert_now`, which
//! needs no video decoding): SDR content gives sRGB `B8G8R8A8_UNORM` frames, PQ content gives PQ/BT.2020
//! `R16G16B16A16_SFLOAT` frames with an HDR target and tone-mapped sRGB frames without one; the frames, read back on
//! the player's context after their timeline value, equal the converter's own output for the same picture
//! (`Converter::convert_to_pixels`) within its tolerance of one code. A slot is not written again before it is
//! released, and dropping the output frees what it allocated, also when the output outlives its player (frames
//! still held when the player goes are released after it). A source that stops, or a notice that replaces it, leaves
//! no frame to take. Test streams made with the system's ffmpeg are then played through the player's clock into the
//! ring (SDR H.264, HDR10 H.265 with and without an HDR target); such a case prints `skipped: ...` when the device
//! cannot decode the codec (lavapipe has no Vulkan video decoding) and is reported `ignored (skipped)`, counted as
//! ignored, not passed. A played clip whose every slot is held starves the ring; the release that frees a slot
//! converts nothing itself (player events reach subscribers that call into the output), the next dispatch converts
//! the waiting frame. `harness = false`: the cases run one after another in `main`, after the driver was selected.

mod player_support;
mod support;

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

use hypertk_core::EventLoop;
use hypertk_render::testing::Driver;
use hypertk_render::{Renderer, RendererOptions};
use hypertk_video::decode::{DecodedFrame, upload_picture};
use hypertk_video::player::{
    ConvertParams, Converter, FillMode, HdrMode, HdrSettings, OutputPath, Player, PlayerEvent,
    PlayerOptions, SharedColor, SharedFrame, SharedOutput, ToneMapping, VideoContext,
};
use hypertk_video::{
    ChromaLocation, Codec, ColorInfo, ColorPrimaries, ContentLightLevel, HdrMetadata,
    MatrixCoefficients, TimeBase, TransferCharacteristics,
};
use hyperwm_vulkan::{Buffer, Context, ContextOptions, command, vk};
use player_support::{frame, pixel};
use support::{Container, Encoder, Hdr, Spec};

/// The size of the uploaded pictures.
const WIDTH: u32 = 64;
const HEIGHT: u32 = 16;
/// How long a conversion or a played frame may take (lavapipe on a loaded
/// machine).
const WAIT: Duration = Duration::from_secs(10);

/// Whether a case ran or printed a skip line.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Outcome {
    Ran,
    Skipped,
}

/// A case that plays a clip (it may skip).
type PlayedCase = fn(&Fixture) -> Outcome;

/// The cases' results, printed in libtest's format; a skipped case counts as
/// ignored.
#[derive(Default)]
struct Cases {
    passed: u32,
    skipped: Vec<&'static str>,
    failed: Vec<&'static str>,
}

impl Cases {
    /// Runs one case (unless the arguments filter it out); a panic is a
    /// failure.
    fn run(&mut self, name: &'static str, case: impl FnOnce() -> Outcome) {
        let filter: Vec<String> = std::env::args()
            .skip(1)
            .filter(|a| !a.starts_with('-'))
            .collect();
        if !filter.is_empty() && !filter.iter().any(|f| name.contains(f.as_str())) {
            return;
        }
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(case)) {
            Ok(Outcome::Ran) => {
                println!("test {name} ... ok");
                self.passed += 1;
            }
            Ok(Outcome::Skipped) => {
                println!("test {name} ... ignored (skipped)");
                self.skipped.push(name);
            }
            Err(_) => {
                println!("test {name} ... FAILED");
                self.failed.push(name);
            }
        }
    }

    /// Prints the skipped cases and the summary line; exits with 1 on
    /// failures.
    fn finish(self) {
        if !self.skipped.is_empty() {
            println!("skipped cases: {}", self.skipped.join(", "));
        }
        if !self.failed.is_empty() {
            println!("failures: {}", self.failed.join(", "));
        }
        let status = if self.failed.is_empty() {
            "ok"
        } else {
            "FAILED"
        };
        println!(
            "test result: {status}. {} passed; {} failed; {} ignored; 0 measured; 0 filtered out",
            self.passed,
            self.failed.len(),
            self.skipped.len()
        );
        if !self.failed.is_empty() {
            std::process::exit(1);
        }
    }
}

struct Fixture {
    ctx: Context,
    event_loop: EventLoop,
    video: VideoContext,
    /// The reference conversions.
    reference: RefCell<Converter>,
}

/// HDR settings without peak detection, so that the output's converter and
/// the reference agree whatever each measured before.
fn settings() -> HdrSettings {
    HdrSettings {
        mode: HdrMode::Passthrough,
        peak_nits: 1000,
        tone_mapping: ToneMapping::Auto,
        peak_detection: false,
    }
}

fn options() -> PlayerOptions {
    PlayerOptions {
        hdr: settings(),
        ..PlayerOptions::default()
    }
}

fn sdr_color() -> ColorInfo {
    ColorInfo {
        primaries: ColorPrimaries::Bt709,
        transfer: TransferCharacteristics::Bt709,
        matrix: MatrixCoefficients::Bt709,
        full_range: false,
        chroma_location: ChromaLocation::Left,
    }
}

fn pq_color() -> (ColorInfo, HdrMetadata) {
    (
        ColorInfo {
            primaries: ColorPrimaries::Bt2020,
            transfer: TransferCharacteristics::Pq,
            matrix: MatrixCoefficients::Bt2020Ncl,
            full_range: false,
            chroma_location: ChromaLocation::Left,
        },
        HdrMetadata {
            mastering: None,
            content_light: Some(ContentLightLevel {
                max_cll: 1000,
                max_fall: 400,
            }),
        },
    )
}

/// A picture with a luma ramp and varying chroma, uploaded to the video
/// device. A picture the player's converter read must go before the player
/// does: its release points name that converter's timeline semaphore.
fn picture(fixture: &Fixture, bit_depth: u8, color: ColorInfo, hdr: HdrMetadata) -> DecodedFrame {
    let max = if bit_depth > 8 { 940 } else { 235 };
    let min = if bit_depth > 8 { 64 } else { 16 };
    let mid = if bit_depth > 8 { 512 } else { 128 };
    let planar = frame(
        WIDTH,
        HEIGHT,
        bit_depth,
        |x, _| (min + (max - min) * x / (WIDTH - 1)) as u16,
        |cx, cy| {
            let offset = if bit_depth > 8 { 96 } else { 24 };
            (
                (mid - offset + (2 * offset * cx) / (WIDTH / 2)) as u16,
                (mid + offset - (2 * offset * cy) / (HEIGHT / 2)) as u16,
            )
        },
    );
    let device = fixture.video.device().expect("video device");
    DecodedFrame {
        picture: upload_picture(&device, &planar).expect("upload"),
        pts: 0,
        duration: None,
        time_base: TimeBase { num: 1, den: 25 },
        color,
        hdr,
        sample_aspect: (1, 1),
        keyframe: true,
        decode_index: 0,
    }
}

/// The converter's own output for `decoded` with `path` into `format`.
fn reference(
    fixture: &Fixture,
    decoded: &DecodedFrame,
    path: OutputPath,
    format: vk::Format,
    dither: bool,
) -> Vec<u8> {
    let params = ConvertParams {
        color: decoded.color,
        hdr: decoded.hdr,
        path,
        settings: settings(),
        fill: FillMode::Stretch,
        sample_aspect: decoded.sample_aspect,
        dither,
    };
    fixture
        .reference
        .borrow_mut()
        .convert_to_pixels(&decoded.picture, &params, WIDTH, HEIGHT, format)
        .expect("reference conversion")
}

/// Waits for `frame`'s timeline value on the player's context.
fn wait_frame(ctx: &Context, frame: &SharedFrame) {
    let semaphores = [frame.semaphore];
    let values = [frame.value];
    let info = vk::SemaphoreWaitInfo::default()
        .semaphores(&semaphores)
        .values(&values);
    // SAFETY: the semaphore is the output's live timeline semaphore of this
    // device.
    unsafe { ctx.device().wait_semaphores(&info, WAIT.as_nanos() as u64) }
        .expect("the frame's conversion finishes");
}

/// The pixels of a frame in `SHADER_READ_ONLY_OPTIMAL`, rows tightly packed
/// (left in that layout).
fn read_frame(ctx: &Context, frame: &SharedFrame) -> Vec<u8> {
    wait_frame(ctx, frame);
    let texel = if frame.format == vk::Format::R16G16B16A16_SFLOAT {
        8
    } else {
        4
    };
    let size = u64::from(frame.width) * u64::from(frame.height) * texel;
    let buffer = Buffer::new(ctx, size, vk::BufferUsageFlags::TRANSFER_DST, true).expect("buffer");
    let range = vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
    };
    let barrier = |old, new, src_access, dst_access| {
        vk::ImageMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .src_access_mask(src_access)
            .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .dst_access_mask(dst_access)
            .old_layout(old)
            .new_layout(new)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(frame.image)
            .subresource_range(range)
    };
    command::one_shot(ctx, |cmd| {
        let dev = ctx.device();
        let to_transfer = [barrier(
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            vk::AccessFlags2::SHADER_SAMPLED_READ,
            vk::AccessFlags2::TRANSFER_READ,
        )];
        let back = [barrier(
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            vk::AccessFlags2::TRANSFER_READ,
            vk::AccessFlags2::SHADER_SAMPLED_READ,
        )];
        let region = vk::BufferImageCopy {
            buffer_offset: 0,
            buffer_row_length: 0,
            buffer_image_height: 0,
            image_subresource: vk::ImageSubresourceLayers {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                mip_level: 0,
                base_array_layer: 0,
                layer_count: 1,
            },
            image_offset: vk::Offset3D { x: 0, y: 0, z: 0 },
            image_extent: vk::Extent3D {
                width: frame.width,
                height: frame.height,
                depth: 1,
            },
        };
        // SAFETY: `cmd` is recording; the image is a live image of the ring
        // in SHADER_READ_ONLY_OPTIMAL whose conversion completed, the buffer
        // is large enough.
        unsafe {
            dev.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().image_memory_barriers(&to_transfer),
            );
            dev.cmd_copy_image_to_buffer(
                cmd,
                frame.image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                buffer.raw,
                &[region],
            );
            dev.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().image_memory_barriers(&back),
            );
        }
    })
    .expect("readback");
    let mut pixels = vec![0u8; size as usize];
    buffer.read(0, &mut pixels);
    pixels
}

/// An IEEE 754 binary16 value.
fn half(bits: u16) -> f32 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = i32::from((bits >> 10) & 0x1f);
    let mantissa = f32::from(bits & 0x3ff);
    match exponent {
        0 => sign * mantissa * 2f32.powi(-24),
        31 => sign * f32::INFINITY,
        e => sign * (1.0 + mantissa / 1024.0) * 2f32.powi(e - 15),
    }
}

/// Converts and takes one frame of `decoded`.
fn convert_and_take(output: &mut SharedOutput, decoded: &DecodedFrame) -> SharedFrame {
    assert!(output.convert_now(decoded).expect("convert"), "a free slot");
    output.take_frame().expect("a ready frame")
}

/// Asserts that an 8-bit SDR frame (`color`: SDR content's sRGB or tone
/// mapping's gamma 2.2) equals the reference within one code.
fn assert_sdr_matches(fixture: &Fixture, frame: &SharedFrame, color: SharedColor, want: &[u8]) {
    assert_eq!(frame.format, vk::Format::B8G8R8A8_UNORM);
    assert_eq!(frame.color, color);
    // Its signal 1.0 is SDR white.
    assert_eq!(frame.peak, 203.0);
    assert_eq!((frame.width, frame.height), (WIDTH, HEIGHT));
    let got = read_frame(&fixture.ctx, frame);
    let format = vk::Format::B8G8R8A8_UNORM;
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let g = pixel(&got, WIDTH, x, y, format);
            let w = pixel(want, WIDTH, x, y, format);
            for c in 0..3 {
                assert!(
                    g[c].abs_diff(w[c]) <= 1,
                    "({x}, {y}): got {g:?}, want {w:?}"
                );
            }
            assert_eq!(g[3], 255, "({x}, {y}): alpha");
        }
    }
}

fn sdr_frames_are_srgb(fixture: &Fixture) {
    // SDR content is sRGB whatever the target.
    for hdr_target in [false, true] {
        let player = Player::new(&fixture.video, options());
        let mut output = player.add_shared_output(hdr_target).expect("shared output");
        let decoded = picture(fixture, 8, sdr_color(), HdrMetadata::default());
        let want = reference(
            fixture,
            &decoded,
            OutputPath::Sdr,
            vk::Format::B8G8R8A8_UNORM,
            true,
        );
        let frame = convert_and_take(&mut output, &decoded);
        assert_sdr_matches(fixture, &frame, SharedColor::Srgb, &want);
        assert_eq!(frame.hdr, HdrMetadata::default());
        output.release(frame.slot);
    }
}

fn hdr_passthrough_is_pq2020(fixture: &Fixture) {
    let player = Player::new(&fixture.video, options());
    let mut output = player.add_shared_output(true).expect("shared output");
    let (color, hdr) = pq_color();
    let decoded = picture(fixture, 10, color, hdr);
    let want = reference(
        fixture,
        &decoded,
        OutputPath::Passthrough,
        vk::Format::A2B10G10R10_UNORM_PACK32,
        false,
    );
    let frame = convert_and_take(&mut output, &decoded);
    assert_eq!(frame.format, vk::Format::R16G16B16A16_SFLOAT);
    assert_eq!(frame.color, SharedColor::Pq2020);
    assert_eq!((frame.width, frame.height), (WIDTH, HEIGHT));
    // The stream's metadata, and its MaxCLL (1000) within the target (1000)
    // as the frame's peak.
    assert_eq!(frame.hdr, hdr);
    assert_eq!(frame.peak, 1000.0);
    let got = read_frame(&fixture.ctx, &frame);
    let mut brightest = 0.0f32;
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let i = ((y * WIDTH + x) * 8) as usize;
            let channel = |c: usize| half(u16::from_le_bytes([got[i + 2 * c], got[i + 2 * c + 1]]));
            let w = pixel(&want, WIDTH, x, y, vk::Format::A2B10G10R10_UNORM_PACK32);
            for (c, &code) in w.iter().take(3).enumerate() {
                let value = channel(c);
                brightest = brightest.max(value);
                // The float target keeps the signal unquantised: within one
                // 10-bit code (and the half's rounding) of the reference.
                assert!(
                    (value * 1023.0 - code as f32).abs() <= 1.5,
                    "({x}, {y}) channel {c}: got {value}, want code {code}"
                );
            }
            assert_eq!(channel(3), 1.0, "({x}, {y}): alpha");
        }
    }
    // A PQ signal, not a linear or tone-mapped one: the ramp reaches the
    // upper part of the PQ range.
    assert!(brightest > 0.6, "brightest PQ value {brightest}");
    output.release(frame.slot);
}

fn passthrough_target_follows_the_display_peak(fixture: &Fixture) {
    let player = Player::new(
        &fixture.video,
        PlayerOptions {
            hdr: HdrSettings {
                peak_nits: 0,
                ..settings()
            },
            ..PlayerOptions::default()
        },
    );
    let mut output = player.add_shared_output(true).expect("shared output");
    let (color, hdr) = pq_color();
    let decoded = picture(fixture, 10, color, hdr);
    // Unknown display peak: the default target, which holds the content.
    assert_eq!(output.display_peak(), None);
    let frame = convert_and_take(&mut output, &decoded);
    assert_eq!(frame.peak, 1000.0);
    output.release(frame.slot);
    // A 600 cd/m² output: the content (MaxCLL 1000) is compressed to it,
    // and the frame says so.
    output.set_display_peak(Some(600.0));
    assert_eq!(output.display_peak(), Some(600.0));
    let frame = convert_and_take(&mut output, &decoded);
    assert_eq!(frame.color, SharedColor::Pq2020);
    assert_eq!(frame.peak, 600.0);
    assert_eq!(frame.hdr, hdr, "the stream's metadata as decoded");
    let compressed = read_frame(&fixture.ctx, &frame);
    output.release(frame.slot);
    // The brightest PQ value stays at or below the signal of 600 cd/m²
    // (0.7 in PQ; 1000 cd/m² is 0.75).
    let mut brightest = 0.0f32;
    for i in (0..compressed.len()).step_by(8) {
        for c in 0..3 {
            let bits = u16::from_le_bytes([compressed[i + 2 * c], compressed[i + 2 * c + 1]]);
            brightest = brightest.max(half(bits));
        }
    }
    assert!(brightest <= 0.71, "brightest PQ value {brightest}");
    drop(decoded);
    drop(output);
    // An explicit target wins over the display.
    let player = Player::new(&fixture.video, options());
    let mut output = player.add_shared_output(true).expect("shared output");
    output.set_display_peak(Some(600.0));
    let decoded = picture(fixture, 10, color, hdr);
    let frame = convert_and_take(&mut output, &decoded);
    assert_eq!(frame.peak, 1000.0);
    output.release(frame.slot);
}

fn hdr_without_target_is_tone_mapped(fixture: &Fixture) {
    let player = Player::new(&fixture.video, options());
    let mut output = player.add_shared_output(false).expect("shared output");
    let (color, hdr) = pq_color();
    let decoded = picture(fixture, 10, color, hdr);
    let want = reference(
        fixture,
        &decoded,
        OutputPath::ToneMapped,
        vk::Format::B8G8R8A8_UNORM,
        true,
    );
    let frame = convert_and_take(&mut output, &decoded);
    assert_sdr_matches(fixture, &frame, SharedColor::Gamma22, &want);
    assert_eq!(frame.hdr, hdr);
    output.release(frame.slot);
    drop(decoded);
    drop(output);
    // The settings' tone-mapping mode wins over an HDR target.
    let player = Player::new(
        &fixture.video,
        PlayerOptions {
            hdr: HdrSettings {
                mode: HdrMode::ToneMap,
                ..settings()
            },
            ..PlayerOptions::default()
        },
    );
    let mut output = player.add_shared_output(true).expect("shared output");
    let decoded = picture(fixture, 10, color, hdr);
    let frame = convert_and_take(&mut output, &decoded);
    assert_sdr_matches(fixture, &frame, SharedColor::Gamma22, &want);
    output.release(frame.slot);
}

fn slots_wait_for_release(fixture: &Fixture) {
    let player = Player::new(&fixture.video, options());
    let mut output = player.add_shared_output(false).expect("shared output");
    let decoded = picture(fixture, 8, sdr_color(), HdrMetadata::default());
    assert!(output.take_frame().is_none(), "nothing converted yet");
    // A frame that is never taken is superseded: its slot comes back.
    assert!(output.convert_now(&decoded).expect("convert"));
    assert!(output.convert_now(&decoded).expect("convert"));
    let newest = output.take_frame().expect("ready frame");
    assert!(output.take_frame().is_none(), "a frame is taken once");
    let mut held = vec![newest];
    loop {
        let converted = output.convert_now(&decoded).expect("convert");
        if !converted {
            break;
        }
        held.push(output.take_frame().expect("ready frame"));
        assert!(held.len() <= 16, "the ring never runs out");
    }
    assert!(held.len() >= 3, "a ring of {} slots", held.len());
    let slots: HashSet<u32> = held.iter().map(|f| f.slot).collect();
    assert_eq!(slots.len(), held.len(), "held frames share no slot");
    let images: HashSet<vk::Image> = held.iter().map(|f| f.image).collect();
    assert_eq!(images.len(), held.len(), "held frames share no image");
    let values: Vec<u64> = held.iter().map(|f| f.value).collect();
    assert!(
        values.windows(2).all(|w| w[0] < w[1]),
        "timeline values increase: {values:?}"
    );
    // Every slot is held: nothing is written until one comes back.
    assert!(!output.convert_now(&decoded).expect("convert"));
    assert!(output.take_frame().is_none());
    let released = held.remove(1);
    output.release(released.slot);
    assert!(
        output.take_frame().is_none(),
        "the release converts nothing"
    );
    let again = convert_and_take(&mut output, &decoded);
    assert_eq!(again.slot, released.slot, "the released slot is reused");
    assert_eq!(again.image, released.image);
    assert!(again.value > values[values.len() - 1]);
    let want = reference(
        fixture,
        &decoded,
        OutputPath::Sdr,
        vk::Format::B8G8R8A8_UNORM,
        true,
    );
    assert_sdr_matches(fixture, &again, SharedColor::Srgb, &want);
    // A slot released twice, or unknown, changes nothing.
    output.release(again.slot);
    output.release(again.slot);
    output.release(u32::MAX);
    for frame in held {
        output.release(frame.slot);
    }
}

/// The number of open file descriptors of the process.
fn open_fds() -> usize {
    std::fs::read_dir("/proc/self/fd").map_or(0, |dir| dir.count())
}

fn drop_frees_memory(fixture: &Fixture) {
    let (pq, metadata) = pq_color();
    // A first round creates what stays for the process (pipelines, the
    // video device's caches).
    let round = |keep_one_held: bool| {
        let player = Player::new(&fixture.video, options());
        let mut output = player.add_shared_output(true).expect("shared output");
        let sdr = picture(fixture, 8, sdr_color(), HdrMetadata::default());
        let hdr = picture(fixture, 10, pq, metadata);
        let first = convert_and_take(&mut output, &sdr);
        // A new format makes a new ring; the held image of the old one
        // goes when it is released.
        let second = convert_and_take(&mut output, &hdr);
        assert_ne!(first.format, second.format);
        wait_frame(&fixture.ctx, &second);
        output.release(first.slot);
        if !keep_one_held {
            output.release(second.slot);
        }
        drop((sdr, hdr));
        drop(output);
        drop(player);
    };
    round(false);
    fixture.ctx.trim_memory();
    let stats = fixture.ctx.memory_stats();
    let fds = open_fds();
    for keep_one_held in [false, true] {
        round(keep_one_held);
        fixture.ctx.trim_memory();
        assert_eq!(fixture.ctx.memory_stats(), stats, "the context's memory");
        assert_eq!(
            open_fds(),
            fds,
            "open file descriptors (dmabufs, sync files)"
        );
    }
}

/// An output whose player goes first: a frame of the current ring, one of a
/// replaced ring and a ready one are there when the player is dropped; they
/// are taken and released after it, then the output is dropped.
fn outlive_round(fixture: &Fixture) {
    let (pq, metadata) = pq_color();
    let player = Player::new(&fixture.video, options());
    let mut output = player.add_shared_output(true).expect("shared output");
    let sdr = picture(fixture, 8, sdr_color(), HdrMetadata::default());
    let hdr = picture(fixture, 10, pq, metadata);
    let old = convert_and_take(&mut output, &sdr);
    let current = convert_and_take(&mut output, &hdr);
    assert_ne!(old.format, current.format, "a replaced ring");
    assert!(output.convert_now(&hdr).expect("convert"));
    // Pictures the player's converter read go before the player.
    drop((sdr, hdr));
    drop(player);
    let ready = output.take_frame().expect("the ready frame stays");
    for frame in [&current, &ready] {
        let pixels = read_frame(&fixture.ctx, frame);
        assert_eq!(pixels.len(), (WIDTH * HEIGHT * 8) as usize);
        assert_eq!(
            half(u16::from_le_bytes([pixels[6], pixels[7]])),
            1.0,
            "the held image is intact after the player went"
        );
    }
    let fresh = picture(fixture, 8, sdr_color(), HdrMetadata::default());
    assert!(
        output.convert_now(&fresh).is_err(),
        "nothing is converted without the player"
    );
    assert!(output.take_frame().is_none());
    drop(fresh);
    // The replaced ring's slot first: it is retired without the player.
    output.release(old.slot);
    output.release(current.slot);
    output.release(ready.slot);
    drop(output);
}

fn output_outlives_player(fixture: &Fixture) {
    outlive_round(fixture);
    fixture.ctx.trim_memory();
    let stats = fixture.ctx.memory_stats();
    let fds = open_fds();
    outlive_round(fixture);
    fixture.ctx.trim_memory();
    assert_eq!(fixture.ctx.memory_stats(), stats, "the context's memory");
    assert_eq!(
        open_fds(),
        fds,
        "open file descriptors (dmabufs, sync files)"
    );
}

/// Players dropped right after the pictures their converter read, one after another (as the shell rebuilds a
/// screen's player on every SDR/HDR switch): the pictures wait in the device's deferred destruction for the
/// converter's timeline, which the converter destroys with the player. The device forgets those points first; before
/// it did, the next garbage collection (the next upload here) queried the destroyed semaphore and the driver crashed
/// in most runs.
fn dropped_players_leave_no_dangling_release_points(fixture: &Fixture) {
    for _ in 0..30 {
        let player = Player::new(&fixture.video, options());
        let mut output = player.add_shared_output(true).expect("shared output");
        let sdr = picture(fixture, 8, sdr_color(), HdrMetadata::default());
        let frame = convert_and_take(&mut output, &sdr);
        drop(sdr);
        output.release(frame.slot);
        drop(output);
        drop(player);
        // An upload collects the device's deferred destruction.
        drop(picture(fixture, 8, sdr_color(), HdrMetadata::default()));
    }
}

fn stopped_source_leaves_nothing_to_take(fixture: &Fixture) {
    let player = Player::new(&fixture.video, options());
    let mut output = player.add_shared_output(false).expect("shared output");
    let decoded = picture(fixture, 8, sdr_color(), HdrMetadata::default());
    // A ready frame, not taken, when the source stops and the "no video"
    // notice replaces it.
    assert!(output.convert_now(&decoded).expect("convert"));
    player.set_source(None);
    assert!(player.notice().is_some(), "the no-video notice");
    assert!(
        output.take_frame().is_none(),
        "the stopped source's frame is gone"
    );
    // The ring still works, and the cleared frame's slot is free again: the
    // ring fills to the same number of slots as before.
    let mut held = Vec::new();
    while output.convert_now(&decoded).expect("convert") {
        held.push(output.take_frame().expect("ready frame"));
        assert!(held.len() <= 16, "the ring never runs out");
    }
    assert!(held.len() >= 3, "a ring of {} slots", held.len());
    // A starved ring is forgotten too: a release after the notice converts
    // nothing, from the event loop either.
    player.reload();
    output.release(held.remove(0).slot);
    for _ in 0..5 {
        fixture
            .event_loop
            .dispatch(Some(Duration::from_millis(4)))
            .expect("dispatch");
    }
    assert!(output.take_frame().is_none(), "nothing waits after a stop");
    for frame in held {
        output.release(frame.slot);
    }
    drop(decoded);
    drop(output);
    drop(player);
}

/// Plays `spec` into a shared output until `count` distinct frames were
/// taken (each read back and released); `None` after a skip line.
fn play(
    fixture: &Fixture,
    spec: &Spec,
    hdr_target: bool,
    count: usize,
) -> Option<Vec<(SharedFrame, Vec<u8>)>> {
    let path = match support::encode(spec) {
        Ok(path) => path,
        Err(e) => {
            support::skip(&format!("cannot make the test video: {e}"));
            return None;
        }
    };
    let player = Player::new(&fixture.video, options());
    let output = Rc::new(RefCell::new(
        player.add_shared_output(hdr_target).expect("shared output"),
    ));
    player.set_source(Some(&path));
    let mut frames: Vec<(SharedFrame, Vec<u8>)> = Vec::new();
    let deadline = Instant::now() + WAIT;
    while frames.len() < count {
        assert!(
            Instant::now() < deadline,
            "{} frames within {WAIT:?} (state {:?}, notice {:?})",
            frames.len(),
            player.state(),
            player.notice()
        );
        fixture
            .event_loop
            .dispatch(Some(Duration::from_millis(4)))
            .expect("dispatch");
        let taken = output.borrow_mut().take_frame();
        if let Some(frame) = taken {
            let pixels = read_frame(&fixture.ctx, &frame);
            output.borrow_mut().release(frame.slot);
            frames.push((frame, pixels));
        }
    }
    drop(output);
    drop(player);
    Some(frames)
}

/// Frames of a played clip advance: values increase and the pictures
/// change.
fn assert_advancing(frames: &[(SharedFrame, Vec<u8>)]) {
    assert!(frames.windows(2).all(|w| w[0].0.value < w[1].0.value));
    let distinct: HashSet<&Vec<u8>> = frames.iter().map(|(_, p)| p).collect();
    assert!(distinct.len() > 1, "the frames show the clip moving");
}

fn sdr_clip_plays_srgb_frames(fixture: &Fixture) -> Outcome {
    if fixture
        .video
        .capabilities()
        .find(Codec::H264, 100, 8)
        .is_none()
    {
        support::skip("the device does not decode H.264 High");
        return Outcome::Skipped;
    }
    let spec = Spec::new(Encoder::X264, Container::Mp4)
        .frames(30)
        .rate(30)
        .no_b_frames();
    let Some(frames) = play(fixture, &spec, true, 6) else {
        return Outcome::Skipped;
    };
    for (frame, _) in &frames {
        assert_eq!(frame.color, SharedColor::Srgb);
        assert_eq!(frame.format, vk::Format::B8G8R8A8_UNORM);
        assert_eq!((frame.width, frame.height), (256, 144));
    }
    assert_advancing(&frames);
    Outcome::Ran
}

fn hdr_clip_plays_pq2020_frames(fixture: &Fixture) -> Outcome {
    if fixture
        .video
        .capabilities()
        .find(Codec::H265, 2, 10)
        .is_none()
    {
        support::skip("the device does not decode H.265 Main 10");
        return Outcome::Skipped;
    }
    let spec = Spec::new(Encoder::X265, Container::Matroska)
        .hdr(Hdr::Pq)
        .frames(24)
        .rate(24);
    for (hdr_target, color, format) in [
        (true, SharedColor::Pq2020, vk::Format::R16G16B16A16_SFLOAT),
        (false, SharedColor::Gamma22, vk::Format::B8G8R8A8_UNORM),
    ] {
        let Some(frames) = play(fixture, &spec, hdr_target, 5) else {
            return Outcome::Skipped;
        };
        for (frame, _) in &frames {
            assert_eq!(frame.color, color, "hdr_target {hdr_target}");
            assert_eq!(frame.format, format, "hdr_target {hdr_target}");
        }
        assert_advancing(&frames);
    }
    Outcome::Ran
}

/// Dispatches for `quiet` after the last frame taken into `held` (by
/// `output` or the subscriber), within [`WAIT`].
fn take_until_quiet(
    fixture: &Fixture,
    output: &RefCell<SharedOutput>,
    held: &RefCell<Vec<SharedFrame>>,
    quiet: Duration,
) {
    let deadline = Instant::now() + WAIT;
    let mut count = held.borrow().len();
    let mut last = Instant::now();
    while last.elapsed() < quiet {
        assert!(Instant::now() < deadline, "the ring never runs out");
        fixture
            .event_loop
            .dispatch(Some(Duration::from_millis(4)))
            .expect("dispatch");
        let taken = output.borrow_mut().take_frame();
        held.borrow_mut().extend(taken);
        if held.borrow().len() != count {
            count = held.borrow().len();
            last = Instant::now();
        }
    }
}

fn starved_ring_converts_after_release(fixture: &Fixture) -> Outcome {
    if fixture
        .video
        .capabilities()
        .find(Codec::H264, 100, 8)
        .is_none()
    {
        support::skip("the device does not decode H.264 High");
        return Outcome::Skipped;
    }
    let spec = Spec::new(Encoder::X264, Container::Mp4)
        .frames(30)
        .rate(30)
        .no_b_frames();
    let path = match support::encode(&spec) {
        Ok(path) => path,
        Err(e) => {
            support::skip(&format!("cannot make the test video: {e}"));
            return Outcome::Skipped;
        }
    };
    let player = Player::new(&fixture.video, options());
    let output = Rc::new(RefCell::new(
        player.add_shared_output(false).expect("shared output"),
    ));
    let held: Rc<RefCell<Vec<SharedFrame>>> = Rc::default();
    let events: Rc<RefCell<Vec<PlayerEvent>>> = Rc::default();
    // As the embedded wallpaper does on its first frame: take the frame from
    // the subscriber (a panic while the output is borrowed elsewhere).
    let subscription = {
        let output = Rc::clone(&output);
        let held = Rc::clone(&held);
        let events = Rc::clone(&events);
        player.subscribe(move |event| {
            if matches!(event, PlayerEvent::FirstFrame | PlayerEvent::Looped(_)) {
                events.borrow_mut().push(event.clone());
                let taken = output.borrow_mut().take_frame();
                held.borrow_mut().extend(taken);
            }
        })
    };
    player.set_source(Some(&path));
    // Nothing is released: the ring runs out (nine frame periods without a
    // frame).
    let quiet = Duration::from_millis(300);
    take_until_quiet(fixture, &output, &held, quiet);
    let ring = held.borrow().len();
    assert!(ring >= 3, "a ring of {ring} slots");
    // A new source starts while every slot is held: its first frame waits.
    events.borrow_mut().clear();
    player.reload();
    take_until_quiet(fixture, &output, &held, quiet);
    assert_eq!(held.borrow().len(), ring, "no slot without a release");
    assert!(events.borrow().is_empty(), "no first frame while starved");
    // The release (with the output borrowed, as the wallpaper's handler
    // holds it) converts nothing and delivers no event.
    let released = held.borrow_mut().remove(0);
    {
        let mut output = output.borrow_mut();
        output.release(released.slot);
        assert!(
            output.take_frame().is_none(),
            "the release converts nothing"
        );
    }
    assert!(events.borrow().is_empty(), "no event inside the release");
    // The event loop converts the waiting frame into the released slot.
    let deadline = Instant::now() + WAIT;
    while !events.borrow().contains(&PlayerEvent::FirstFrame) {
        assert!(
            Instant::now() < deadline,
            "the waiting frame within {WAIT:?}"
        );
        fixture
            .event_loop
            .dispatch(Some(Duration::from_millis(4)))
            .expect("dispatch");
    }
    let frames = held.borrow();
    assert_eq!(frames.len(), ring, "the subscriber took the first frame");
    let first = frames[ring - 1];
    assert_eq!(first.slot, released.slot, "the released slot is reused");
    assert!(first.value > released.value);
    wait_frame(&fixture.ctx, &first);
    let slots: Vec<u32> = frames.iter().map(|f| f.slot).collect();
    drop(frames);
    for slot in slots {
        output.borrow_mut().release(slot);
    }
    drop(subscription);
    drop(output);
    drop(player);
    Outcome::Ran
}

fn main() {
    // SAFETY: first in main, while the process is single-threaded.
    let real = match unsafe { hypertk_render::testing::select_driver() } {
        Driver::RealGpu => true,
        Driver::Lavapipe => false,
        Driver::Missing => {
            support::skip("lavapipe (Mesa's software Vulkan) is not installed");
            return;
        }
    };
    let ctx = match Context::new(&ContextOptions {
        application_name: "hypertk-video shared output tests".into(),
        allow_software: !real,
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
    let video = VideoContext::new(&ctx, renderer, &event_loop);
    let device = match video.device() {
        Ok(device) => device,
        Err(e) => {
            support::skip(&format!("no video device ({e})"));
            return;
        }
    };
    let fixture = Fixture {
        ctx,
        event_loop,
        video,
        reference: RefCell::new(Converter::new(&device).expect("converter")),
    };
    drop(device);
    let mut results = Cases::default();
    let ran = |case: fn(&Fixture)| {
        let fixture = &fixture;
        move || {
            case(fixture);
            Outcome::Ran
        }
    };
    results.run("sdr_frames_are_srgb", ran(sdr_frames_are_srgb));
    results.run("hdr_passthrough_is_pq2020", ran(hdr_passthrough_is_pq2020));
    results.run(
        "passthrough_target_follows_the_display_peak",
        ran(passthrough_target_follows_the_display_peak),
    );
    results.run(
        "hdr_without_target_is_tone_mapped",
        ran(hdr_without_target_is_tone_mapped),
    );
    results.run("slots_wait_for_release", ran(slots_wait_for_release));
    results.run("drop_frees_memory", ran(drop_frees_memory));
    results.run("output_outlives_player", ran(output_outlives_player));
    results.run(
        "dropped_players_leave_no_dangling_release_points",
        ran(dropped_players_leave_no_dangling_release_points),
    );
    results.run(
        "stopped_source_leaves_nothing_to_take",
        ran(stopped_source_leaves_nothing_to_take),
    );
    // Played clips need ffmpeg for the test streams and video decoding.
    let tools = support::require_tools().is_some();
    let played: [(&'static str, PlayedCase); 3] = [
        ("sdr_clip_plays_srgb_frames", sdr_clip_plays_srgb_frames),
        ("hdr_clip_plays_pq2020_frames", hdr_clip_plays_pq2020_frames),
        (
            "starved_ring_converts_after_release",
            starved_ring_converts_after_release,
        ),
    ];
    for (name, case) in played {
        results.run(name, || {
            if tools {
                case(&fixture)
            } else {
                Outcome::Skipped
            }
        });
    }
    drop(fixture);
    results.finish();
}
