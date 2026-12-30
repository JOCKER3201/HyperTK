// HyperTK, no upstream counterpart: helpers of the H.265 and AV1 decoding
// tests (`decode_h265`, `decode_av1`). Owner: video-decode-hevc-av1.
//! The video device of a decode test, a small case runner with the
//! `test result:` line, and the comparison of decoded frames with ffmpeg's
//! software decoding.
//!
//! Expected values come from the system's ffmpeg and ffprobe (through
//! `tests/support`): the raw frames of `decode_raw`, the packet list of
//! `probe_packets` (presentation order is the sorted `pts`), and the
//! stream's size from `probe_stream`.

// Each of the two test binaries uses only some of these helpers.
#![allow(dead_code)]

use std::path::Path;
use std::time::Duration;

use hypertk_render::testing::Driver;
use hypertk_video::container::Demuxer;
use hypertk_video::decode::{DecodedFrame, Decoder, VideoDevice};
use hypertk_video::types::{ColorInfo, HdrMetadata, Packet, TrackInfo};
use hyperwm_vulkan::{Context, ContextOptions};

use crate::support;

/// How long one test binary may run before its watchdog ends it.
pub const WATCHDOG: Duration = Duration::from_secs(900);

/// The device of the run: the real GPU with `HYPERTK_TEST_REAL_GPU=1`,
/// lavapipe otherwise (no video decode queue there).
pub struct Device {
    /// The Vulkan context.
    pub ctx: Context,
    /// The video device.
    pub video: VideoDevice,
}

/// Creates the device; call first in `main`, while the process is
/// single-threaded. `None` after printing why the test is skipped.
pub fn device(test: &str) -> Option<Device> {
    hypertk_core::log::init_for_tests();
    // SAFETY: called first in main, before any thread starts.
    let real = match unsafe { hypertk_render::testing::select_driver() } {
        Driver::RealGpu => true,
        Driver::Lavapipe => false,
        Driver::Missing => {
            support::skip("lavapipe (Mesa's software Vulkan) is not installed");
            return None;
        }
    };
    let ctx = match Context::new(&ContextOptions {
        application_name: format!("hypertk-video {test}"),
        allow_software: !real,
        ..ContextOptions::default()
    }) {
        Ok(ctx) => ctx,
        Err(e) => {
            support::skip(&format!("no Vulkan device ({e})"));
            return None;
        }
    };
    println!("device: {}", ctx.info().name);
    let video = match VideoDevice::new(&ctx) {
        Ok(video) => video,
        Err(e) => {
            support::skip(&format!("no video device ({e})"));
            return None;
        }
    };
    Some(Device { ctx, video })
}

/// Ends the process when the run hangs (a GPU wait that never returns).
pub fn start_watchdog() {
    std::thread::spawn(|| {
        std::thread::sleep(WATCHDOG);
        eprintln!("watchdog: the test ran longer than {WATCHDOG:?}");
        std::process::exit(2);
    });
}

/// A test case: its name and its function.
pub type Case = (&'static str, fn(&VideoDevice));

/// Runs the cases selected by the command line's filters on `video`, each
/// caught, prints libtest's lines and exits non-zero on failures.
pub fn run(cases: &[Case], video: &VideoDevice) {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--list") {
        for (name, _) in cases {
            println!("{name}: test");
        }
        return;
    }
    let filters: Vec<&String> = args.iter().filter(|arg| !arg.starts_with('-')).collect();
    let selected: Vec<&Case> = cases
        .iter()
        .filter(|(name, _)| filters.is_empty() || filters.iter().any(|f| name.contains(f.as_str())))
        .collect();
    println!("\nrunning {} tests", selected.len());
    let mut failed = Vec::new();
    for (name, case) in &selected {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| case(video))) {
            Ok(()) => println!("test {name} ... ok"),
            Err(_) => {
                println!("test {name} ... FAILED");
                failed.push(*name);
            }
        }
    }
    if failed.is_empty() {
        println!("\ntest result: ok. {} passed; 0 failed\n", selected.len());
    } else {
        println!("\nfailures: {failed:?}");
        println!(
            "\ntest result: FAILED. {} passed; {} failed\n",
            selected.len() - failed.len(),
            failed.len()
        );
        std::process::exit(1);
    }
}

/// The selected track and every packet of a file, in decode order.
pub fn packets(path: &Path) -> (TrackInfo, Vec<Packet>) {
    let mut demuxer =
        Demuxer::open(path).unwrap_or_else(|e| panic!("opening {}: {e}", path.display()));
    let track = demuxer.selected_track().clone();
    let mut packets = Vec::new();
    while let Some(packet) = demuxer
        .next_packet()
        .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
    {
        packets.push(packet);
    }
    (track, packets)
}

/// One decoded frame, read back.
#[derive(Clone, Debug)]
pub struct Frame {
    /// Its `pts`.
    pub pts: i64,
    /// Its pixels as ffmpeg's raw `nv12` / `p010le` frame.
    pub bytes: Vec<u8>,
    /// Visible width.
    pub width: u32,
    /// Visible height.
    pub height: u32,
    /// 8 or 10.
    pub bit_depth: u8,
    /// A random access point.
    pub keyframe: bool,
    /// Which coded picture it was.
    pub decode_index: u64,
    /// Its colour description.
    pub color: ColorInfo,
    /// Its HDR metadata.
    pub hdr: HdrMetadata,
}

fn read_frame(frame: DecodedFrame) -> Frame {
    let planar = frame
        .picture
        .read_back()
        .unwrap_or_else(|e| panic!("reading back the frame of pts {}: {e}", frame.pts));
    Frame {
        pts: frame.pts,
        bytes: planar.to_bytes(),
        width: planar.width,
        height: planar.height,
        bit_depth: planar.bit_depth,
        keyframe: frame.keyframe,
        decode_index: frame.decode_index,
        color: frame.color,
        hdr: frame.hdr,
    }
}

/// Takes every ready frame (read back, then released to the pool).
pub fn drain(decoder: &mut dyn Decoder, out: &mut Vec<Frame>) {
    while let Some(frame) = decoder.next_frame() {
        out.push(read_frame(frame));
    }
}

/// Decodes `packets` in order, taking frames as they become ready.
pub fn decode_packets(decoder: &mut dyn Decoder, packets: &[Packet], out: &mut Vec<Frame>) {
    for packet in packets {
        assert!(
            decoder.wait_for_capacity(Duration::from_secs(5)),
            "an output picture is free"
        );
        decoder
            .decode(packet)
            .unwrap_or_else(|e| panic!("decoding the packet of pts {}: {e}", packet.pts));
        drain(decoder, out);
    }
}

/// Decodes every packet, then flushes: all frames in output order.
pub fn decode_all(decoder: &mut dyn Decoder, packets: &[Packet]) -> Vec<Frame> {
    let mut frames = Vec::new();
    decode_packets(decoder, packets, &mut frames);
    decoder.flush().expect("flush");
    drain(decoder, &mut frames);
    frames
}

/// What ffmpeg says about a test stream.
pub struct Reference {
    /// The raw frames, in output order.
    pub frames: Vec<Vec<u8>>,
    /// The packets' `pts`, sorted (presentation order).
    pub pts: Vec<i64>,
    /// The stream's (cropped) width and height.
    pub size: (u32, u32),
}

/// ffmpeg's software decoding and ffprobe's packet list of `path`.
pub fn reference(path: &Path, bit_depth: u8) -> Reference {
    let frames = support::decode_raw(path, bit_depth)
        .unwrap_or_else(|e| panic!("ffmpeg decoding {}: {e}", path.display()));
    let mut pts: Vec<i64> = support::probe_packets(path)
        .unwrap_or_else(|e| panic!("ffprobe {}: {e}", path.display()))
        .iter()
        .filter_map(|p| p.pts)
        .collect();
    pts.sort_unstable();
    let stream =
        support::probe_stream(path).unwrap_or_else(|e| panic!("ffprobe {}: {e}", path.display()));
    let size = (
        stream.int("width").expect("width") as u32,
        stream.int("height").expect("height") as u32,
    );
    Reference { frames, pts, size }
}

/// Where two raw frames first differ, as plane and sample position.
fn describe_difference(a: &[u8], b: &[u8], width: u32, height: u32, bit_depth: u8) -> String {
    let Some(offset) = support::first_difference(a, b) else {
        return "no difference".to_owned();
    };
    let sample = if bit_depth > 8 { 2 } else { 1 };
    let luma = width as usize * height as usize * sample;
    if offset < luma {
        let index = offset / sample;
        format!(
            "luma x {} y {} (byte {offset}: {:?} vs {:?})",
            index % width as usize,
            index / width as usize,
            a.get(offset),
            b.get(offset)
        )
    } else {
        let index = (offset - luma) / (2 * sample);
        let chroma_width = (width as usize).div_ceil(2);
        format!(
            "chroma x {} y {} (byte {offset}: {:?} vs {:?})",
            index % chroma_width,
            index / chroma_width,
            a.get(offset),
            b.get(offset)
        )
    }
}

/// Every frame equals the reference byte for byte, in the same order and
/// number, at the stream's size and bit depth; the timestamps are the
/// sorted packet `pts`.
pub fn assert_matches(name: &str, frames: &[Frame], reference: &Reference, bit_depth: u8) {
    let got_pts: Vec<i64> = frames.iter().map(|f| f.pts).collect();
    assert_eq!(
        frames.len(),
        reference.frames.len(),
        "{name}: frame count (pts {got_pts:?})"
    );
    assert_eq!(got_pts, reference.pts, "{name}: timestamps in output order");
    for (i, (frame, expected)) in frames.iter().zip(&reference.frames).enumerate() {
        assert_eq!(
            (frame.width, frame.height),
            reference.size,
            "{name}: frame {i}'s visible size"
        );
        assert_eq!(frame.bit_depth, bit_depth, "{name}: frame {i}'s bit depth");
        assert!(
            frame.bytes == *expected,
            "{name}: frame {i} (pts {}) differs from ffmpeg's at {}",
            frame.pts,
            describe_difference(&frame.bytes, expected, frame.width, frame.height, bit_depth)
        );
    }
}

/// Encodes a test stream, panicking with ffmpeg's message on failure.
pub fn stream(spec: &support::Spec) -> std::path::PathBuf {
    support::encode(spec).unwrap_or_else(|e| panic!("encoding {spec:?}: {e}"))
}

/// A mastering display in CIE 1931 xy and cd/m².
pub struct Mastering {
    /// Red, green, blue.
    pub primaries: [(f64, f64); 3],
    /// The white point.
    pub white: (f64, f64),
    /// Maximum luminance.
    pub max: f64,
    /// Minimum luminance.
    pub min: f64,
}

/// The mastering display of `support::Hdr::Pq`, from the SEI units of
/// `support::PQ_MASTERING_SEI` (0.00002 and 0.0001 units, green, blue,
/// red order).
pub fn pq_mastering() -> Mastering {
    let (x, y, white, max, min) = support::PQ_MASTERING_SEI;
    let xy = |i: usize| (f64::from(x[i]) * 0.00002, f64::from(y[i]) * 0.00002);
    Mastering {
        primaries: [xy(2), xy(0), xy(1)],
        white: (f64::from(white.0) * 0.00002, f64::from(white.1) * 0.00002),
        max: f64::from(max) * 0.0001,
        min: f64::from(min) * 0.0001,
    }
}

/// The frame carries `support::Hdr::Pq`'s metadata (within `tolerance`:
/// AV1's fixed-point units round the chromaticities).
pub fn assert_pq_metadata(name: &str, hdr: &HdrMetadata, tolerance: f64) {
    let Mastering {
        primaries,
        white,
        max,
        min,
    } = pq_mastering();
    let mastering = hdr
        .mastering
        .unwrap_or_else(|| panic!("{name}: mastering display metadata"));
    for (got, want) in mastering.primaries.iter().zip(&primaries) {
        assert!(
            (got.0 - want.0).abs() <= tolerance && (got.1 - want.1).abs() <= tolerance,
            "{name}: primary {got:?}, expected {want:?}"
        );
    }
    assert!(
        (mastering.white_point.0 - white.0).abs() <= tolerance
            && (mastering.white_point.1 - white.1).abs() <= tolerance,
        "{name}: white point {:?}, expected {white:?}",
        mastering.white_point
    );
    assert!(
        (mastering.max_luminance - max).abs() <= 0.5,
        "{name}: max luminance {}",
        mastering.max_luminance
    );
    assert!(
        (mastering.min_luminance - min).abs() <= 1e-4,
        "{name}: min luminance {}",
        mastering.min_luminance
    );
    let light = hdr
        .content_light
        .unwrap_or_else(|| panic!("{name}: content light level"));
    assert_eq!(
        (light.max_cll, light.max_fall),
        support::PQ_CONTENT_LIGHT,
        "{name}: content light level"
    );
}

/// How a packet of a stream is damaged (the decoder module's docs,
/// **Errors**: a packet that fails to parse, or a picture whose references
/// are missing, is dropped; the decoder waits for the next random access
/// point and `decode` returns `Ok`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Damage {
    /// Every byte 0xFF: a length prefix past the packet (H.265), an OBU
    /// with its forbidden bit set (AV1); it cannot parse.
    Garbage,
    /// The first half only, as a file cut in the middle of a packet.
    Truncated,
    /// Left out: the pictures that follow miss a reference.
    Dropped,
}

/// The index of a packet to damage in `packets` (no reordering): a
/// non-key packet after the first key frame whose next packet is not a
/// key frame either and which a later key frame follows; and the index of
/// that next key frame.
pub fn damage_point(packets: &[Packet]) -> (usize, usize) {
    for index in 1..packets.len().saturating_sub(2) {
        if packets[index].keyframe || packets[index + 1].keyframe {
            continue;
        }
        if let Some(resume) = (index + 2..packets.len()).find(|&i| packets[i].keyframe) {
            return (index, resume);
        }
    }
    panic!("the stream has no packet to damage before a later key frame");
}

/// Decodes `packets` with packet `index` damaged by `damage`, flushes;
/// every call returns `Ok` (a panic otherwise).
pub fn decode_damaged(
    decoder: &mut dyn Decoder,
    packets: &[Packet],
    index: usize,
    damage: Damage,
) -> Vec<Frame> {
    let mut frames = Vec::new();
    for (i, packet) in packets.iter().enumerate() {
        let damaged;
        let packet = if i != index {
            packet
        } else {
            match damage {
                Damage::Dropped => continue,
                Damage::Garbage => {
                    let mut p = packet.clone();
                    p.data.iter_mut().for_each(|b| *b = 0xFF);
                    damaged = p;
                    &damaged
                }
                Damage::Truncated => {
                    let mut p = packet.clone();
                    p.data.truncate(p.data.len() / 2);
                    damaged = p;
                    &damaged
                }
            }
        };
        assert!(
            decoder.wait_for_capacity(Duration::from_secs(5)),
            "an output picture is free"
        );
        decoder.decode(packet).unwrap_or_else(|e| {
            panic!(
                "decoding packet {i} (pts {}) after a {damage:?} packet: {e}",
                packet.pts
            )
        });
        drain(decoder, &mut frames);
    }
    decoder.flush().expect("flush");
    drain(decoder, &mut frames);
    frames
}

/// The decoder recovered from damage at `damaged_pts`: every frame before
/// it and every frame from `resume_pts` (the next random access point) on
/// equals ffmpeg's decoding of the undamaged file; frames in between, if
/// any, carry timestamps of that span, each once; with `dropped_between`
/// there are none (the damaged picture and those that refer to it were
/// dropped).
pub fn assert_recovers(
    name: &str,
    frames: &[Frame],
    reference: &Reference,
    damaged_pts: i64,
    resume_pts: i64,
    dropped_between: bool,
) {
    let got: Vec<i64> = frames.iter().map(|f| f.pts).collect();
    assert!(
        got.windows(2).all(|w| w[0] < w[1]),
        "{name}: timestamps out of order or repeated: {got:?}"
    );
    for (i, &pts) in reference.pts.iter().enumerate() {
        let kept = pts < damaged_pts || pts >= resume_pts;
        let frame = frames.iter().find(|f| f.pts == pts);
        if kept {
            let frame =
                frame.unwrap_or_else(|| panic!("{name}: no frame at pts {pts}; got {got:?}"));
            assert!(
                frame.bytes == reference.frames[i],
                "{name}: the frame at pts {pts} differs from ffmpeg's at {}",
                describe_difference(
                    &frame.bytes,
                    &reference.frames[i],
                    frame.width,
                    frame.height,
                    frame.bit_depth
                )
            );
        } else if dropped_between {
            assert!(
                frame.is_none(),
                "{name}: the frame at pts {pts} was shown although its picture or a \
                 reference was lost; got {got:?}"
            );
        }
    }
    assert!(
        got.iter().all(|pts| reference.pts.contains(pts)),
        "{name}: timestamps that are not the stream's: {got:?}"
    );
}
