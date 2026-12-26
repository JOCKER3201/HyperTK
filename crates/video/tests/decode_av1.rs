// HyperTK, no upstream counterpart: AV1 decoding tests (`harness = false`).
// Owner: video-decode-hevc-av1.
//
// Streams made with the system's ffmpeg (libaom-av1 with hidden alt-ref
// frames and show_existing_frame, librav1e, libsvtav1) are decoded on the
// real GPU's video decode queue (HYPERTK_TEST_REAL_GPU=1) and compared
// byte for byte with ffmpeg's libdav1d decoding of the same file: 8 and
// 10 bits, MP4, fragmented MP4, Matroska and WebM, HDR10 metadata, a loop
// (reset, then the same packets again), a restart at a key frame, recovery
// from a packet of garbage, a truncated packet and a lost frame (the
// decoder module's docs, **Errors**), film grain (applied when the device
// applies it, else left out: libdav1d's frames with or without the grain)
// and the container's sample aspect ratio on the frames.
// Without the real GPU, the lavapipe device has no video decode queue: the
// decoder's error for that is checked and the decoding cases print
// "skipped: no Vulkan video decode queue".

mod decode_hevc_av1_support;
mod support;

use decode_hevc_av1_support as common;
use hypertk_video::decode::av1::Av1Decoder;
use hypertk_video::decode::{Decoder, DecoderConfig, VideoDevice, create_decoder};
use hypertk_video::error::DecodeError;
use hypertk_video::types::{
    Codec, ColorPrimaries, HdrMetadata, TimeBase, TrackInfo, TransferCharacteristics,
};
use support::{Container, Encoder, Hdr, Spec};

fn main() {
    let Some(device) = common::device("decode_av1") else {
        return;
    };
    common::start_watchdog();
    let video = device.video.clone();
    if video.decode_queue().is_none() {
        let cases: &[common::Case] =
            &[("no_decode_queue_is_reported", no_decode_queue_is_reported)];
        common::run(cases, &video);
        support::skip("no Vulkan video decode queue");
        return;
    }
    if support::require_tools().is_none() {
        return;
    }
    let cases: &[common::Case] = &[
        ("aom_mp4_hidden_frames", aom_mp4_hidden_frames),
        ("aom_mp4_tiles", aom_mp4_tiles),
        ("aom_matroska_10bit", aom_matroska_10bit),
        ("aom_webm_without_reordering", aom_webm_without_reordering),
        ("rav1e_mp4", rav1e_mp4),
        ("rav1e_matroska_10bit", rav1e_matroska_10bit),
        ("svtav1_fragmented_mp4", svtav1_fragmented_mp4),
        ("svtav1_webm_hdr10", svtav1_webm_hdr10),
        ("loop_gives_the_same_frames", loop_gives_the_same_frames),
        ("key_frame_restart", key_frame_restart),
        ("garbage_packet_is_dropped", garbage_packet_is_dropped),
        ("truncated_packet_recovers", truncated_packet_recovers),
        (
            "missing_frame_recovers_at_a_key_frame",
            missing_frame_recovers_at_a_key_frame,
        ),
        ("film_grain", film_grain),
        (
            "sample_aspect_from_the_container",
            sample_aspect_from_the_container,
        ),
        (
            "maximum_frame_size_beyond_the_device",
            maximum_frame_size_beyond_the_device,
        ),
        (
            "frame_size_changes_in_one_session",
            frame_size_changes_in_one_session,
        ),
        (
            "larger_frame_recreates_the_session",
            larger_frame_recreates_the_session,
        ),
        (
            "screen_content_after_other_sessions",
            screen_content_after_other_sessions,
        ),
    ];
    common::run(cases, &video);
}

fn no_decode_queue_is_reported(video: &VideoDevice) {
    let track = TrackInfo {
        id: 1,
        video: true,
        codec: Some(Codec::Av1),
        codec_id: "av01".to_owned(),
        codec_config: Vec::new(),
        width: 256,
        height: 144,
        time_base: TimeBase::new(1, 12800),
        duration: None,
        frame_count: None,
        default_frame_duration: None,
        color: None,
        hdr: HdrMetadata::default(),
        sample_aspect: None,
    };
    let config = DecoderConfig::new(track);
    assert!(matches!(
        Av1Decoder::new(video, &config),
        Err(DecodeError::NoVideoDecode)
    ));
    assert!(matches!(
        create_decoder(video, &config),
        Err(DecodeError::NoVideoDecode)
    ));
}

/// Decodes `spec` with a fresh decoder and compares every frame with
/// ffmpeg's. `None` (after asserting the reason) when the device does not
/// list AV1 Main at the bit depth.
fn decode_and_compare(video: &VideoDevice, name: &str, spec: &Spec) -> Option<Vec<common::Frame>> {
    let path = common::stream(spec);
    let (track, packets) = common::packets(&path);
    assert_eq!(track.codec, Some(Codec::Av1), "{name}: the track's codec");
    let config = DecoderConfig::new(track);
    if video
        .capabilities()
        .find(Codec::Av1, 0, spec.bit_depth)
        .is_none()
    {
        match Av1Decoder::new(video, &config) {
            Err(DecodeError::Unsupported(reason)) => {
                assert!(
                    reason.contains("AV1 Main"),
                    "{name}: the reason names the profile: {reason}"
                );
                support::skip(&format!("{name}: {reason}"));
                return None;
            }
            Err(e) => panic!("{name}: expected Unsupported, got {e}"),
            Ok(_) => panic!("{name}: a decoder for a profile the device does not list"),
        }
    }
    let mut decoder = create_decoder(video, &config)
        .unwrap_or_else(|e| panic!("{name}: creating the decoder: {e}"));
    assert_eq!(decoder.codec(), Codec::Av1);
    let frames = common::decode_all(decoder.as_mut(), &packets);
    let format = decoder.format().expect("the stream format is known");
    assert_eq!(format.codec, Codec::Av1);
    assert_eq!(format.profile, 0, "{name}: seq_profile");
    assert_eq!(format.bit_depth, spec.bit_depth, "{name}: bit depth");
    let reference = common::reference(&path, spec.bit_depth);
    common::assert_matches(name, &frames, &reference, spec.bit_depth);
    assert!(frames[0].keyframe, "{name}: the first frame is a key frame");
    Some(frames)
}

/// How often ffmpeg's `trace_headers` shows `name` with `value`.
fn count_elements(path: &std::path::Path, name: &str, value: i64) -> usize {
    support::trace_headers(path)
        .expect("trace_headers")
        .iter()
        .flat_map(|unit| unit.all(name))
        .filter(|&v| v == value)
        .count()
}

fn aom_mp4_hidden_frames(video: &VideoDevice) {
    let name = "aom_mp4_hidden_frames";
    let spec = Spec::new(Encoder::Aom, Container::Mp4).frames(16);
    let path = common::stream(&spec);
    // The stream exercises what the test is about.
    assert!(
        count_elements(&path, "show_existing_frame", 1) > 0,
        "{name}: libaom wrote show_existing_frame"
    );
    assert!(
        count_elements(&path, "show_frame", 0) > 0,
        "{name}: libaom wrote hidden frames"
    );
    let Some(frames) = decode_and_compare(video, name, &spec) else {
        return;
    };
    // Frames shown with show_existing_frame were decoded earlier than
    // frames shown before them.
    assert!(
        frames
            .windows(2)
            .any(|pair| pair[1].decode_index < pair[0].decode_index),
        "{name}: a hidden frame was shown later"
    );
}

fn aom_mp4_tiles(video: &VideoDevice) {
    let name = "aom_mp4_tiles";
    // 2×2 tiles: four tile offsets and sizes per frame.
    let spec = Spec::new(Encoder::Aom, Container::Mp4)
        .size(640, 360)
        .frames(8)
        .arg("-tile-columns")
        .arg("1")
        .arg("-tile-rows")
        .arg("1");
    let path = common::stream(&spec);
    assert!(
        count_elements(&path, "tile_cols_log2", 1) > 0
            && count_elements(&path, "tile_rows_log2", 1) > 0,
        "{name}: libaom wrote 2×2 tiles"
    );
    decode_and_compare(video, name, &spec);
}

fn aom_matroska_10bit(video: &VideoDevice) {
    let spec = Spec::new(Encoder::Aom, Container::Matroska).bits(10);
    decode_and_compare(video, "aom_matroska_10bit", &spec);
}

fn aom_webm_without_reordering(video: &VideoDevice) {
    let spec = Spec::new(Encoder::Aom, Container::WebM)
        .no_b_frames()
        .size(320, 180);
    decode_and_compare(video, "aom_webm_without_reordering", &spec);
}

fn rav1e_mp4(video: &VideoDevice) {
    let spec = Spec::new(Encoder::Rav1e, Container::Mp4).frames(16);
    decode_and_compare(video, "rav1e_mp4", &spec);
}

fn rav1e_matroska_10bit(video: &VideoDevice) {
    let spec = Spec::new(Encoder::Rav1e, Container::Matroska).bits(10);
    decode_and_compare(video, "rav1e_matroska_10bit", &spec);
}

fn svtav1_fragmented_mp4(video: &VideoDevice) {
    let spec = Spec::new(Encoder::SvtAv1, Container::FragmentedMp4)
        .gop(8)
        .frames(16);
    decode_and_compare(video, "svtav1_fragmented_mp4", &spec);
}

fn svtav1_webm_hdr10(video: &VideoDevice) {
    let name = "svtav1_webm_hdr10";
    let spec = Spec::new(Encoder::SvtAv1, Container::WebM).hdr(Hdr::Pq);
    let Some(frames) = decode_and_compare(video, name, &spec) else {
        return;
    };
    for frame in &frames {
        assert_eq!(frame.color.transfer, TransferCharacteristics::Pq);
        assert_eq!(frame.color.primaries, ColorPrimaries::Bt2020);
        // 0.16 fixed-point chromaticities (AV1 metadata OBUs) or the
        // container's values: within 1e-4 of the SEI units.
        common::assert_pq_metadata(name, &frame.hdr, 1e-4);
    }
}

fn loop_gives_the_same_frames(video: &VideoDevice) {
    let name = "loop_gives_the_same_frames";
    let spec = Spec::new(Encoder::Aom, Container::Matroska).frames(14);
    let path = common::stream(&spec);
    let (track, packets) = common::packets(&path);
    let mut decoder = Av1Decoder::new(video, &DecoderConfig::new(track)).expect("an AV1 decoder");
    let first = common::decode_all(&mut decoder, &packets);
    decoder.reset();
    let second = common::decode_all(&mut decoder, &packets);
    let reference = common::reference(&path, 8);
    common::assert_matches(name, &first, &reference, 8);
    common::assert_matches(name, &second, &reference, 8);
    assert_eq!(
        first.iter().map(|f| f.decode_index).collect::<Vec<_>>(),
        second.iter().map(|f| f.decode_index).collect::<Vec<_>>(),
        "{name}: decode indices after the reset"
    );
}

fn key_frame_restart(video: &VideoDevice) {
    let name = "key_frame_restart";
    // Key frames every 6 frames; the decoder restarts at the last one.
    let spec = Spec::new(Encoder::Aom, Container::Mp4).gop(6).frames(18);
    let path = common::stream(&spec);
    let (track, packets) = common::packets(&path);
    let restart = (1..packets.len())
        .rev()
        .find(|&i| packets[i].keyframe)
        .unwrap_or_else(|| panic!("{name}: a second key frame"));
    let mut decoder = Av1Decoder::new(video, &DecoderConfig::new(track)).expect("an AV1 decoder");
    let mut frames = Vec::new();
    // Packets after the restart point first: frames before a key frame are
    // never shown after a reset, so they must not come out.
    common::decode_packets(&mut decoder, &packets[restart + 1..], &mut frames);
    assert!(
        frames.is_empty(),
        "{name}: frames before a key frame after a fresh start"
    );
    decoder.reset();
    common::decode_packets(&mut decoder, &packets[..restart], &mut frames);
    decoder.flush().expect("flush");
    common::drain(&mut decoder, &mut frames);
    decoder.reset();
    common::decode_packets(&mut decoder, &packets[restart..], &mut frames);
    decoder.flush().expect("flush");
    common::drain(&mut decoder, &mut frames);
    // A shown key frame cuts every dependency: the two parts together are
    // the whole stream.
    let reference = common::reference(&path, 8);
    common::assert_matches(name, &frames, &reference, 8);
}

/// Damage `damage` in a stream without hidden frames (key frames every 4
/// frames): the decoder recovers at the next key frame.
fn recovers_from(video: &VideoDevice, name: &str, damage: common::Damage) {
    let spec = Spec::new(Encoder::Aom, Container::WebM)
        .no_b_frames()
        .gop(4)
        .frames(16);
    let path = common::stream(&spec);
    let (track, packets) = common::packets(&path);
    let (index, resume) = common::damage_point(&packets);
    let mut decoder = Av1Decoder::new(video, &DecoderConfig::new(track)).expect("an AV1 decoder");
    let frames = common::decode_damaged(&mut decoder, &packets, index, damage);
    let reference = common::reference(&path, 8);
    // A temporal unit that cannot parse is dropped and the decoder waits
    // for a key frame. AV1 cannot tell a lost frame from the slots alone
    // (a slot still holds an older frame), and a truncated unit may still
    // parse: those frames show whatever was decoded.
    let dropped_between = damage == common::Damage::Garbage;
    common::assert_recovers(
        name,
        &frames,
        &reference,
        packets[index].pts,
        packets[resume].pts,
        dropped_between,
    );
}

fn garbage_packet_is_dropped(video: &VideoDevice) {
    recovers_from(video, "garbage_packet_is_dropped", common::Damage::Garbage);
}

fn truncated_packet_recovers(video: &VideoDevice) {
    recovers_from(
        video,
        "truncated_packet_recovers",
        common::Damage::Truncated,
    );
}

fn missing_frame_recovers_at_a_key_frame(video: &VideoDevice) {
    recovers_from(
        video,
        "missing_frame_recovers_at_a_key_frame",
        common::Damage::Dropped,
    );
}

/// ffmpeg's libdav1d decoding without applying the film grain (the grain
/// parameters are exported instead): what the decoder must give when the
/// device does not apply grain.
fn decode_raw_without_grain(path: &std::path::Path) -> Vec<Vec<u8>> {
    let ffmpeg = support::find_tool("ffmpeg").expect("ffmpeg");
    let stream = support::probe_stream(path).expect("ffprobe");
    let width = stream.int("width").expect("width") as usize;
    let height = stream.int("height").expect("height") as usize;
    let frame_size = width * height + 2 * width.div_ceil(2) * height.div_ceil(2);
    let mut command = std::process::Command::new(ffmpeg);
    command
        .args(["-nostdin", "-hide_banner", "-loglevel", "error"])
        .args(["-c:v", "libdav1d", "-export_side_data", "film_grain", "-i"])
        .arg(path)
        .args(["-map", "0:v:0", "-fps_mode", "passthrough"])
        .args(["-f", "rawvideo", "-pix_fmt", "nv12", "-"]);
    let (out, _) = support::run(command).expect("ffmpeg decoding without grain");
    assert!(frame_size > 0 && out.len() % frame_size == 0);
    out.chunks(frame_size).map(<[u8]>::to_vec).collect()
}

/// Film grain (AV1 7.18.3, normative): a device that applies it (film
/// grain support with distinct output pictures) gives libdav1d's frames
/// with the grain; otherwise the grain is left out and the frames equal
/// libdav1d's without it.
fn film_grain(video: &VideoDevice) {
    let name = "film_grain";
    let spec = Spec::new(Encoder::SvtAv1, Container::WebM)
        .frames(8)
        .arg("-svtav1-params")
        .arg("film-grain=8");
    let path = common::stream(&spec);
    assert!(
        count_elements(&path, "apply_grain", 1) > 0,
        "{name}: SVT-AV1 wrote film grain parameters"
    );
    let (track, packets) = common::packets(&path);
    let support = *video
        .capabilities()
        .find(Codec::Av1, 0, 8)
        .expect("AV1 Main 8-bit");
    let applies = support.film_grain && support.distinct;
    println!("{name}: the device applies film grain: {applies}");
    let mut decoder = Av1Decoder::new(video, &DecoderConfig::new(track)).expect("an AV1 decoder");
    let frames = common::decode_all(&mut decoder, &packets);
    let with_grain = common::reference(&path, 8);
    let without = decode_raw_without_grain(&path);
    assert_eq!(without.len(), with_grain.frames.len());
    assert!(
        without != with_grain.frames,
        "{name}: the grain changes ffmpeg's frames (the test means something)"
    );
    let expected = if applies {
        with_grain
    } else {
        common::Reference {
            frames: without,
            ..with_grain
        }
    };
    common::assert_matches(name, &frames, &expected, 8);
}

/// AV1 has no sample aspect ratio of its own: frames carry the
/// container's (`TrackInfo::sample_aspect`).
fn sample_aspect_from_the_container(video: &VideoDevice) {
    for container in [Container::Mp4, Container::Matroska] {
        let spec = Spec::new(Encoder::Aom, container)
            .frames(4)
            .arg("-vf")
            .arg("setsar=4/3");
        let path = common::stream(&spec);
        let (track, packets) = common::packets(&path);
        assert_eq!(track.sample_aspect, Some((4, 3)), "{container:?}");
        let mut decoder =
            Av1Decoder::new(video, &DecoderConfig::new(track)).expect("an AV1 decoder");
        let mut frames = Vec::new();
        for packet in &packets {
            decoder.decode(packet).expect("decode");
            while let Some(frame) = decoder.next_frame() {
                frames.push(frame.sample_aspect);
            }
        }
        decoder.flush().expect("flush");
        while let Some(frame) = decoder.next_frame() {
            frames.push(frame.sample_aspect);
        }
        assert_eq!(frames.len(), 4, "{container:?}");
        assert!(
            frames.iter().all(|&a| a == (4, 3)),
            "{container:?}: {frames:?}"
        );
    }
}

/// One frame of ffmpeg's libdav1d decoding at its own size.
struct NativeFrame {
    pts: i64,
    width: u32,
    height: u32,
    bytes: Vec<u8>,
}

/// ffmpeg's libdav1d decoding of an 8-bit stream whose frames change size:
/// each frame at its own size (`-noautoscale`), the sizes and timestamps
/// from ffprobe's frame list (in output order). `decode_raw` cannot be
/// used: it takes the stream's size, which ffprobe reports from the
/// sequence header's maximum.
fn native_reference(path: &std::path::Path) -> Vec<NativeFrame> {
    let ffprobe = support::find_tool("ffprobe").expect("ffprobe");
    let mut command = std::process::Command::new(ffprobe);
    command
        .args(["-v", "error", "-select_streams", "v:0", "-c:v", "libdav1d"])
        .args(["-show_entries", "frame=pts,width,height", "-of", "csv=p=0"])
        .arg(path);
    let (out, _) = support::run(command).expect("ffprobe -show_frames");
    let sizes: Vec<(i64, u32, u32)> = String::from_utf8_lossy(&out)
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            let fields: Vec<&str> = line.split(',').collect();
            assert_eq!(fields.len(), 3, "ffprobe frame line {line:?}");
            // `-show_entries` prints the fields in its own order: pts,
            // width, height.
            let (pts, width, height) = (fields[0], fields[1], fields[2]);
            (
                pts.parse().expect("pts"),
                width.parse().expect("width"),
                height.parse().expect("height"),
            )
        })
        .collect();
    let ffmpeg = support::find_tool("ffmpeg").expect("ffmpeg");
    let mut command = std::process::Command::new(ffmpeg);
    command
        .args(["-nostdin", "-hide_banner", "-loglevel", "error"])
        .args(["-c:v", "libdav1d", "-i"])
        .arg(path)
        .args(["-map", "0:v:0", "-fps_mode", "passthrough", "-noautoscale"])
        .args(["-f", "rawvideo", "-pix_fmt", "nv12", "-"]);
    let (raw, _) = support::run(command).expect("ffmpeg decoding");
    let mut frames = Vec::new();
    let mut offset = 0;
    for (pts, width, height) in sizes {
        let (w, h) = (width as usize, height as usize);
        let size = w * h + 2 * w.div_ceil(2) * h.div_ceil(2);
        let bytes = raw
            .get(offset..offset + size)
            .expect("ffmpeg's raw frames cover ffprobe's frame list")
            .to_vec();
        offset += size;
        frames.push(NativeFrame {
            pts,
            width,
            height,
            bytes,
        });
    }
    assert_eq!(
        offset,
        raw.len(),
        "ffmpeg's raw frames match ffprobe's list"
    );
    frames
}

/// The decoded frames equal `reference`'s frames of the same `pts`, at
/// their own sizes; frames whose `pts` is in `dropped` are not output, all
/// others are.
fn assert_native(name: &str, frames: &[common::Frame], reference: &[NativeFrame], dropped: &[i64]) {
    let got: Vec<i64> = frames.iter().map(|f| f.pts).collect();
    let want: Vec<i64> = reference
        .iter()
        .map(|f| f.pts)
        .filter(|pts| !dropped.contains(pts))
        .collect();
    assert_eq!(got, want, "{name}: the frames output");
    for frame in frames {
        let expected = reference
            .iter()
            .find(|r| r.pts == frame.pts)
            .expect("a reference frame");
        assert_eq!(
            (frame.width, frame.height),
            (expected.width, expected.height),
            "{name}: the size of the frame of pts {}",
            frame.pts
        );
        assert!(
            frame.bytes == expected.bytes,
            "{name}: the frame of pts {} differs from ffmpeg's (at byte {:?})",
            frame.pts,
            support::first_difference(&frame.bytes, &expected.bytes)
        );
    }
}

/// The values of `name` in ffmpeg's `trace_headers` output, in order.
fn trace_values(path: &std::path::Path, name: &str) -> Vec<i64> {
    support::trace_headers(path)
        .expect("trace_headers")
        .iter()
        .flat_map(|unit| unit.all(name))
        .collect()
}

/// The device's largest AV1 Main 8-bit size, `None` (skipped) without
/// that profile.
fn av1_main_extent(video: &VideoDevice, name: &str) -> Option<(u32, u32)> {
    match video.capabilities().find(Codec::Av1, 0, 8) {
        Some(support) => Some(support.max_coded_extent),
        None => {
            support::skip(&format!(
                "{name}: the device does not decode AV1 Main 8-bit"
            ));
            None
        }
    }
}

/// SVT-AV1 with switch frames writes the largest AV1 size (16384 × 8704)
/// as the sequence header's maximum and codes the real 320 × 176 in every
/// frame header (AV1 5.9.5, `frame_size_override_flag`). The maximum is
/// only a bound: the decoder checks and sizes its session by the frames
/// and decodes every frame as libdav1d does.
fn maximum_frame_size_beyond_the_device(video: &VideoDevice) {
    let name = "maximum_frame_size_beyond_the_device";
    let Some(extent) = av1_main_extent(video, name) else {
        return;
    };
    let spec = Spec::new(Encoder::SvtAv1, Container::Mp4)
        .size(320, 176)
        .arg("-svtav1-params")
        .arg("sframe-dist=6");
    let path = common::stream(&spec);
    assert_eq!(
        trace_values(&path, "max_frame_width_minus_1").first(),
        Some(&16383),
        "{name}: SVT-AV1 wrote the largest maximum"
    );
    assert!(
        extent.0 < 16384 || extent.1 < 8704,
        "{name}: the maximum is beyond the device's sizes ({extent:?})"
    );
    let (track, packets) = common::packets(&path);
    let mut decoder = create_decoder(video, &DecoderConfig::new(track))
        .unwrap_or_else(|e| panic!("{name}: creating the decoder: {e}"));
    let frames = common::decode_all(decoder.as_mut(), &packets);
    let format = decoder.format().expect("the stream format is known");
    assert_eq!(
        (format.coded_width, format.coded_height),
        (320, 176),
        "{name}: the frames' size is the coded size"
    );
    let reference = native_reference(&path);
    assert_eq!(reference.len(), 12, "{name}: libdav1d's frames");
    assert_native(name, &frames, &reference, &[]);
}

/// Key frames at half size, the other frames at full size (SVT-AV1's
/// fixed resize mode, AV1 7.21's reference scaling between them): the
/// sequence header's maximum (320 × 288) fits the device, so one session
/// of that size decodes every frame at its own size (at least 128 lines:
/// the device's smallest AV1 size with NVIDIA's driver 620, below which Vulkan
/// cannot decode a picture, VUID-vkCmdDecodeVideoKHR-pDecodeInfo-07145).
fn frame_size_changes_in_one_session(video: &VideoDevice) {
    let name = "frame_size_changes_in_one_session";
    if av1_main_extent(video, name).is_none() {
        return;
    }
    let spec = Spec::new(Encoder::SvtAv1, Container::Mp4)
        .size(320, 288)
        .gop(8)
        .frames(16)
        .arg("-svtav1-params")
        .arg("resize-mode=1:resize-denom=8:resize-kf-denom=16");
    let path = common::stream(&spec);
    let reference = native_reference(&path);
    let sizes: Vec<(u32, u32)> = reference.iter().map(|f| (f.width, f.height)).collect();
    assert_eq!(sizes[0], (160, 144), "{name}: a half-size key frame first");
    assert!(
        sizes.contains(&(320, 288)),
        "{name}: full-size frames: {sizes:?}"
    );
    let (track, packets) = common::packets(&path);
    let mut decoder = create_decoder(video, &DecoderConfig::new(track))
        .unwrap_or_else(|e| panic!("{name}: creating the decoder: {e}"));
    let frames = common::decode_all(decoder.as_mut(), &packets);
    assert_native(name, &frames, &reference, &[]);
    let format = decoder.format().expect("the stream format is known");
    assert_eq!((format.coded_width, format.coded_height), (320, 288));
}

/// Both together: a maximum beyond the device's sizes and a half-size key
/// frame first. The session is made for the key frame's 160 × 144; the
/// next frame, an inter frame of 320 × 288, needs a larger session, which has
/// none of the old one's references (decoder module docs, **Sizes**): the
/// frames up to the next shown key frame are dropped, every other frame
/// equals libdav1d's.
fn larger_frame_recreates_the_session(video: &VideoDevice) {
    let name = "larger_frame_recreates_the_session";
    if av1_main_extent(video, name).is_none() {
        return;
    }
    let spec = Spec::new(Encoder::SvtAv1, Container::Mp4)
        .size(320, 288)
        .gop(8)
        .frames(16)
        .arg("-svtav1-params")
        .arg("sframe-dist=6:resize-mode=1:resize-denom=8:resize-kf-denom=16");
    let path = common::stream(&spec);
    assert_eq!(
        trace_values(&path, "max_frame_width_minus_1").first(),
        Some(&16383),
        "{name}: SVT-AV1 wrote the largest maximum"
    );
    let reference = native_reference(&path);
    let (track, packets) = common::packets(&path);
    let keys: Vec<i64> = packets
        .iter()
        .filter(|p| p.keyframe)
        .map(|p| p.pts)
        .collect();
    assert!(keys.len() >= 2, "{name}: two key frames: {keys:?}");
    assert_eq!(
        (reference[0].width, reference[0].height),
        (160, 144),
        "{name}: a half-size key frame first"
    );
    let dropped: Vec<i64> = reference
        .iter()
        .map(|f| f.pts)
        .filter(|&pts| pts > keys[0] && pts < keys[1])
        .collect();
    assert!(
        reference
            .iter()
            .any(|f| dropped.contains(&f.pts) && (f.width, f.height) == (320, 288)),
        "{name}: a full-size frame follows the first key frame"
    );
    let mut decoder = create_decoder(video, &DecoderConfig::new(track))
        .unwrap_or_else(|e| panic!("{name}: creating the decoder: {e}"));
    let frames = common::decode_all(decoder.as_mut(), &packets);
    assert_native(name, &frames, &reference, &dropped);
    let format = decoder.format().expect("the stream format is known");
    assert_eq!((format.coded_width, format.coded_height), (320, 288));
}

/// The H.264 and H.265 streams decoded before each round of
/// [`screen_content_after_other_sessions`]: sessions of many sizes, bit
/// depths and DPB sizes whose memory the AV1 session's pictures reuse.
fn other_sessions() -> Vec<Spec> {
    vec![
        Spec::new(Encoder::X264, Container::Mp4),
        Spec::new(Encoder::X264, Container::Mp4).no_b_frames(),
        Spec::new(Encoder::X264, Container::Matroska),
        Spec::new(Encoder::X264, Container::FragmentedMp4).gop(4),
        Spec::new(Encoder::X264, Container::Mp4).size(200, 90),
        Spec::new(Encoder::X264, Container::Mp4)
            .size(128, 64)
            .frames(240),
        Spec::new(Encoder::X264, Container::Mp4)
            .frames(150)
            .arg("-refs")
            .arg("6")
            .arg("-bf")
            .arg("3"),
        Spec::new(Encoder::X264, Container::Mp4).bits(10),
        Spec::new(Encoder::X265, Container::Mp4),
        Spec::new(Encoder::X265, Container::Matroska).no_b_frames(),
        Spec::new(Encoder::X265, Container::Mp4)
            .size(320, 240)
            .arg("-x265-params")
            .arg("log-level=error:bframes=3:slices=4"),
        Spec::new(Encoder::X265, Container::Mp4)
            .size(1920, 1080)
            .frames(6),
        Spec::new(Encoder::X265, Container::Mp4)
            .bits(10)
            .size(320, 180),
        Spec::new(Encoder::X265, Container::Mp4).gop(4).frames(16),
    ]
}

/// libaom screen content (`tune-content=screen`: palette and the other
/// screen content tools on every frame, `delta_q`, hidden frames and
/// `show_existing_frame`) decoded again and again between rounds of H.264
/// and H.265 sessions: every decode equals libdav1d's. With the sequence
/// header's std structures dropped right after the session parameters were
/// created (session.rs module docs, **Details**) NVIDIA's driver 620 gave chroma
/// that was slightly off in 1 to 10 of these 60 decodes, as its driver
/// read them later from freed memory.
fn screen_content_after_other_sessions(video: &VideoDevice) {
    let name = "screen_content_after_other_sessions";
    let spec = Spec::new(Encoder::Aom, Container::Matroska)
        .arg("-aom-params")
        .arg("tune-content=screen");
    let path = common::stream(&spec);
    assert!(
        trace_values(&path, "allow_screen_content_tools")
            .iter()
            .all(|&v| v == 1),
        "{name}: screen content tools on every frame"
    );
    assert!(
        trace_values(&path, "delta_q_present").contains(&1),
        "{name}: libaom wrote delta_q"
    );
    let (track, packets) = common::packets(&path);
    let reference = common::reference(&path, 8);
    if video.capabilities().find(Codec::Av1, 0, 8).is_none() {
        support::skip(&format!(
            "{name}: the device does not decode AV1 Main 8-bit"
        ));
        return;
    }
    let others: Vec<(TrackInfo, Vec<hypertk_video::types::Packet>)> = other_sessions()
        .iter()
        .map(|spec| common::packets(&common::stream(spec)))
        .collect();
    const ROUNDS: usize = 15;
    const DECODES_PER_ROUND: usize = 4;
    let mut failures = Vec::new();
    for round in 0..ROUNDS {
        for (track, packets) in &others {
            let mut decoder = create_decoder(video, &DecoderConfig::new(track.clone()))
                .unwrap_or_else(|e| panic!("{name}: an H.264/H.265 decoder: {e}"));
            common::decode_all(decoder.as_mut(), packets);
        }
        for decode in 0..DECODES_PER_ROUND {
            let mut decoder = create_decoder(video, &DecoderConfig::new(track.clone()))
                .unwrap_or_else(|e| panic!("{name}: creating the decoder: {e}"));
            let frames = common::decode_all(decoder.as_mut(), &packets);
            assert_eq!(frames.len(), reference.frames.len(), "{name}: frame count");
            let wrong: Vec<usize> = frames
                .iter()
                .zip(&reference.frames)
                .enumerate()
                .filter(|(_, (frame, expected))| frame.bytes != **expected)
                .map(|(i, _)| i)
                .collect();
            if !wrong.is_empty() {
                failures.push(format!("round {round} decode {decode}: frames {wrong:?}"));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{name}: {} of {} decodes differ from ffmpeg's: {failures:?}",
        failures.len(),
        ROUNDS * DECODES_PER_ROUND
    );
    // Order and timestamps as everywhere else.
    let mut decoder = create_decoder(video, &DecoderConfig::new(track))
        .unwrap_or_else(|e| panic!("{name}: creating the decoder: {e}"));
    let frames = common::decode_all(decoder.as_mut(), &packets);
    common::assert_matches(name, &frames, &reference, 8);
}
