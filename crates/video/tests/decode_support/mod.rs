// HyperTK, no upstream counterpart: helpers of the decode-core tests
// (`decode_device`, `decode_h264`). Owner: video-decode-core.
//! The Vulkan context of a GPU test, decoding a file through the public
//! decoder API with every frame read back, the comparison with ffmpeg's
//! software decoding, and the video profiles `vulkaninfo` reports (the
//! system's own tool, an independent reader of the driver's capabilities).

#![allow(dead_code)] // Each test binary uses a part of the helpers.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use hypertk_render::testing::Driver;
use hypertk_video::Demuxer;
use hypertk_video::decode::{
    DecodedFrame, Decoder, DecoderConfig, PlanarFrame, VideoDevice, create_decoder,
};
use hypertk_video::types::{Packet, TrackInfo};
use hyperwm_vulkan::{Context, ContextOptions};

use crate::support;

/// The Vulkan context of the test: the real GPU (the preferred discrete
/// device) or lavapipe, which `main` selected before any thread started.
pub fn context(real_gpu: bool) -> Context {
    Context::new(&ContextOptions {
        application_name: "hypertk-video decode test".into(),
        allow_software: !real_gpu,
        ..Default::default()
    })
    .expect("a Vulkan context")
}

/// Selects the device for this process: lavapipe unless
/// `HYPERTK_TEST_REAL_GPU=1`; `None` (after printing why) when lavapipe
/// is missing. Call first in `main`.
pub fn select_device() -> Option<bool> {
    // SAFETY: called first in `main`, before any thread exists.
    match unsafe { hypertk_render::testing::select_driver() } {
        Driver::RealGpu => Some(true),
        Driver::Lavapipe => Some(false),
        Driver::Missing => {
            support::skip("lavapipe is not installed");
            None
        }
    }
}

/// One decoded frame as the test keeps it.
#[derive(Debug)]
pub struct Frame {
    /// The read-back pixels.
    pub pixels: PlanarFrame,
    /// `DecodedFrame::pts`.
    pub pts: i64,
    /// `DecodedFrame::keyframe`.
    pub keyframe: bool,
    /// `DecodedFrame::decode_index`.
    pub decode_index: u64,
    /// The picture's visible rectangle `(x, y, w, h)`.
    pub visible: (i32, i32, u32, u32),
    /// The picture's id.
    pub id: u64,
    /// `DecodedFrame::color` (debug text).
    pub color: String,
    /// `DecodedFrame::sample_aspect`.
    pub sample_aspect: (u32, u32),
}

/// Reads back `frame` and keeps what the tests look at.
pub fn keep(frame: DecodedFrame) -> Result<Frame, String> {
    let pixels = frame
        .picture
        .read_back()
        .map_err(|e| format!("read_back: {e}"))?;
    let visible = frame.picture.visible();
    Ok(Frame {
        pixels,
        pts: frame.pts,
        keyframe: frame.keyframe,
        decode_index: frame.decode_index,
        visible: (
            visible.offset.x,
            visible.offset.y,
            visible.extent.width,
            visible.extent.height,
        ),
        id: frame.picture.id(),
        color: format!("{:?}", frame.color),
        sample_aspect: frame.sample_aspect,
    })
}

/// The video track and every packet of `path` in decode order.
pub fn demux(path: &Path) -> Result<(TrackInfo, Vec<Packet>), String> {
    let mut demuxer = Demuxer::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let track = demuxer
        .video_track()
        .cloned()
        .ok_or_else(|| format!("{}: no video track", path.display()))?;
    demuxer
        .select(track.id)
        .map_err(|e| format!("select: {e}"))?;
    let mut packets = Vec::new();
    while let Some(packet) = demuxer
        .next_packet()
        .map_err(|e| format!("next_packet: {e}"))?
    {
        packets.push(packet);
    }
    Ok((track, packets))
}

/// Takes every ready frame of `decoder`.
pub fn drain(decoder: &mut dyn Decoder, frames: &mut Vec<Frame>) -> Result<(), String> {
    while let Some(frame) = decoder.next_frame() {
        frames.push(keep(frame)?);
    }
    Ok(())
}

/// Decodes `packets` with a decoder for `track`, flushes, and returns
/// every frame read back.
pub fn decode_packets(
    device: &VideoDevice,
    track: &TrackInfo,
    packets: &[Packet],
) -> Result<Vec<Frame>, String> {
    let mut decoder =
        create_decoder(device, &DecoderConfig::new(track.clone())).map_err(|e| e.to_string())?;
    let mut frames = Vec::new();
    for (i, packet) in packets.iter().enumerate() {
        decoder
            .decode(packet)
            .map_err(|e| format!("packet {i}: {e}"))?;
        drain(decoder.as_mut(), &mut frames)?;
    }
    decoder.flush().map_err(|e| format!("flush: {e}"))?;
    drain(decoder.as_mut(), &mut frames)?;
    Ok(frames)
}

/// Compares decoded frames with ffmpeg's raw frames: same count, same
/// bytes; the error names the first differing frame, plane and position.
pub fn compare(frames: &[Frame], raw: &[Vec<u8>]) -> Result<(), String> {
    for (i, (frame, expected)) in frames.iter().zip(raw).enumerate() {
        let bytes = frame.pixels.to_bytes();
        if let Some(at) = support::first_difference(&bytes, expected) {
            let luma = frame.pixels.luma.len();
            let sample = frame.pixels.sample_size();
            let (plane, offset) = if at < luma {
                ("luma", at)
            } else {
                ("chroma", at - luma)
            };
            let row_bytes = if plane == "luma" {
                frame.pixels.width as usize * sample
            } else {
                frame.pixels.width.div_ceil(2) as usize * 2 * sample
            };
            return Err(format!(
                "frame {i} (pts {}, decode index {}) differs in {plane} at row {}, byte {} \
                 ({} vs ffmpeg's {}; {} vs {} bytes)",
                frame.pts,
                frame.decode_index,
                offset / row_bytes.max(1),
                offset % row_bytes.max(1),
                bytes.get(at).copied().unwrap_or_default(),
                expected.get(at).copied().unwrap_or_default(),
                bytes.len(),
                expected.len()
            ));
        }
    }
    if frames.len() != raw.len() {
        return Err(format!(
            "{} frames decoded, ffmpeg decodes {}",
            frames.len(),
            raw.len()
        ));
    }
    Ok(())
}

/// The presentation timestamps of ffprobe's packet list in output order.
pub fn sorted_pts(path: &Path) -> Result<Vec<i64>, String> {
    let mut pts: Vec<i64> = support::probe_packets(path)?
        .iter()
        .filter_map(|p| p.pts)
        .collect();
    pts.sort_unstable();
    Ok(pts)
}

/// One decode profile as `vulkaninfo --show-video-props` prints it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VulkaninfoProfile {
    /// The profile's title ("H.264 Decode (4:2:0 8-bit) High progressive").
    pub title: String,
    /// `key = value` lines of the profile, keys as printed (first value of
    /// each key).
    pub values: BTreeMap<String, String>,
    /// Flag names listed under the profile (`VIDEO_CAPABILITY_...`,
    /// `VIDEO_DECODE_CAPABILITY_...`).
    pub flags: Vec<String>,
    /// `maxCodedExtent`/`minCodedExtent` as `(width, height)`.
    pub min_coded_extent: (u32, u32),
    /// `maxCodedExtent`.
    pub max_coded_extent: (u32, u32),
}

/// The decode profiles `vulkaninfo --show-video-props` reports for the
/// device called `device_name`; `None` when vulkaninfo is missing or
/// prints nothing for it.
pub fn vulkaninfo_profiles(device_name: &str) -> Option<Vec<VulkaninfoProfile>> {
    let tool = support::find_tool("vulkaninfo")?;
    let mut command = Command::new(tool);
    command.arg("--show-video-props");
    let (out, _) = support::run(command).ok()?;
    let text = String::from_utf8_lossy(&out);
    // The sections of one GPU: from "GPUn:" up to the next "GPUn:" line;
    // the device name appears in its properties.
    let mut sections: Vec<Vec<&str>> = Vec::new();
    for line in text.lines() {
        if line.starts_with("GPU") && line.trim_end().ends_with(':') && !line.contains(' ') {
            sections.push(Vec::new());
        }
        if let Some(section) = sections.last_mut() {
            section.push(line);
        }
    }
    let section = sections.into_iter().find(|lines| {
        lines.iter().any(|l| {
            l.trim()
                .strip_prefix("deviceName")
                .and_then(|r| r.trim().strip_prefix('='))
                .is_some_and(|name| name.trim() == device_name)
        })
    })?;
    let mut profiles: Vec<VulkaninfoProfile> = Vec::new();
    // Collecting into the last profile while inside a decode profile's
    // block; encode profiles and other top-level blocks end it.
    let mut collecting = false;
    let mut extent_key: Option<&str> = None;
    for line in section {
        let trimmed = line.trim();
        let top_level = !line.starts_with('\t') && !line.starts_with(' ');
        if top_level && trimmed.ends_with(':') {
            if trimmed.contains(" Decode (") {
                profiles.push(VulkaninfoProfile {
                    title: trimmed.trim_end_matches(':').to_owned(),
                    ..VulkaninfoProfile::default()
                });
                collecting = true;
            } else if !trimmed.starts_with("Video ") {
                collecting = false;
            }
            extent_key = None;
            continue;
        }
        if !collecting {
            continue;
        }
        let Some(profile) = profiles.last_mut() else {
            continue;
        };
        if trimmed == "minCodedExtent:" {
            extent_key = Some("min");
            continue;
        }
        if trimmed == "maxCodedExtent:" {
            extent_key = Some("max");
            continue;
        }
        if trimmed.starts_with("VIDEO_CAPABILITY_")
            || trimmed.starts_with("VIDEO_DECODE_CAPABILITY_")
        {
            profile.flags.push(trimmed.to_owned());
            continue;
        }
        if let Some((key, value)) = trimmed.split_once('=') {
            let (key, value) = (key.trim(), value.trim());
            if let Some(which) = extent_key
                && (key == "width" || key == "height")
            {
                let number: u32 = value.parse().unwrap_or(0);
                let target = if which == "min" {
                    &mut profile.min_coded_extent
                } else {
                    &mut profile.max_coded_extent
                };
                if key == "width" {
                    target.0 = number;
                } else {
                    target.1 = number;
                    extent_key = None;
                }
                continue;
            }
            profile
                .values
                .entry(key.to_owned())
                .or_insert_with(|| value.to_owned());
        }
    }
    Some(profiles)
}

/// The vulkaninfo title of a profile the crate queries.
pub fn vulkaninfo_title(codec: hypertk_video::Codec, profile: u8, bit_depth: u8) -> Option<String> {
    use hypertk_video::Codec;
    Some(match (codec, profile) {
        (Codec::H264, 66) => format!("H.264 Decode (4:2:0 {bit_depth}-bit) Baseline progressive"),
        (Codec::H264, 77) => format!("H.264 Decode (4:2:0 {bit_depth}-bit) Main progressive"),
        (Codec::H264, 100) => format!("H.264 Decode (4:2:0 {bit_depth}-bit) High progressive"),
        (Codec::H264, 110) => format!("H.264 Decode (4:2:0 {bit_depth}-bit) High 10 progressive"),
        (Codec::H265, 1) => format!("H.265 Decode (4:2:0 {bit_depth}-bit) Main"),
        (Codec::H265, 2) => format!("H.265 Decode (4:2:0 {bit_depth}-bit) Main 10"),
        (Codec::Av1, 0) => {
            format!("AV1 Decode (4:2:0 {bit_depth}-bit) Main with film grain support")
        }
        _ => return None,
    })
}

/// A test case: what it checks fails with a message.
pub type CaseFn<'a> = Box<dyn Fn() -> Result<(), String> + 'a>;

/// A named test case.
pub type Case<'a> = (&'a str, CaseFn<'a>);

/// Runs the named cases one after another, printing each; returns the
/// number of failures (each failure's message printed).
pub fn run_cases(cases: &[Case<'_>]) -> usize {
    // Name filters from the command line (`cargo test --test x -- name`),
    // as libtest takes them; options are ignored.
    let filters: Vec<String> = std::env::args()
        .skip(1)
        .filter(|a| !a.starts_with('-'))
        .collect();
    let selected: Vec<&Case<'_>> = cases
        .iter()
        .filter(|(name, _)| filters.is_empty() || filters.iter().any(|f| name.contains(f.as_str())))
        .collect();
    let filtered_out = cases.len() - selected.len();
    let mut failed = 0;
    for (name, case) in selected.iter().copied() {
        let start = std::time::Instant::now();
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(case)).unwrap_or_else(|panic| {
                let message = panic
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                    .unwrap_or_else(|| "panicked".to_owned());
                Err(message)
            });
        match result {
            Ok(()) => println!("test {name} ... ok ({:?})", start.elapsed()),
            Err(e) => {
                failed += 1;
                println!("test {name} ... FAILED\n    {e}");
            }
        }
    }
    let passed = selected.len() - failed;
    println!(
        "\ntest result: {}. {passed} passed; {failed} failed; 0 ignored; 0 measured; \
         {filtered_out} filtered out",
        if failed == 0 { "ok" } else { "FAILED" }
    );
    failed
}
