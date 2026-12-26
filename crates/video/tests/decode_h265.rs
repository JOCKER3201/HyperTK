// HyperTK, no upstream counterpart: H.265 decoding tests (`harness =
// false`). Owner: video-decode-hevc-av1.
//
// Streams made with the system's ffmpeg (libx265) are decoded on the real
// GPU's video decode queue (HYPERTK_TEST_REAL_GPU=1) and compared byte for
// byte with ffmpeg's software decoding of the same file: Main and Main 10,
// MP4, fragmented MP4 and Matroska, with and without reordering, HDR10
// metadata, a loop (reset, then the same packets again) and a restart at a
// CRA picture (its RASL pictures skipped, as ITU-T H.265 8.1.3 says for
// NoRaslOutputFlag 1), and recovery from a packet of garbage, a truncated
// packet and a lost reference picture (the decoder module's docs,
// **Errors**: the pictures up to the next IRAP are dropped, the rest is
// exact). Without the real GPU, the lavapipe device has no
// video decode queue: the decoder's error for that is checked and the
// decoding cases print "skipped: no Vulkan video decode queue".

mod decode_hevc_av1_support;
mod support;

use decode_hevc_av1_support as common;
use hypertk_video::decode::h265::H265Decoder;
use hypertk_video::decode::{Decoder, DecoderConfig, VideoDevice, create_decoder};
use hypertk_video::error::DecodeError;
use hypertk_video::types::{
    Codec, ColorPrimaries, HdrMetadata, TimeBase, TrackInfo, TransferCharacteristics,
};
use support::{Container, Encoder, Hdr, Spec};

/// `nal_unit_type` of `RASL_N` and `RASL_R`.
const RASL: [u8; 2] = [8, 9];
/// `CRA_NUT`.
const CRA: u8 = 21;

fn main() {
    let Some(device) = common::device("decode_h265") else {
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
        ("main_mp4_reordered", main_mp4_reordered),
        (
            "main_matroska_without_reordering",
            main_matroska_without_reordering,
        ),
        ("main_fragmented_mp4_gop", main_fragmented_mp4_gop),
        ("main_mp4_slices", main_mp4_slices),
        ("main_mp4_1080p", main_mp4_1080p),
        ("main10_mp4_reordered", main10_mp4_reordered),
        ("main10_matroska_hdr10", main10_matroska_hdr10),
        ("loop_gives_the_same_frames", loop_gives_the_same_frames),
        ("garbage_packet_is_dropped", garbage_packet_is_dropped),
        ("truncated_packet_recovers", truncated_packet_recovers),
        (
            "missing_reference_waits_for_an_irap",
            missing_reference_waits_for_an_irap,
        ),
        (
            "cra_restart_skips_rasl_pictures",
            cra_restart_skips_rasl_pictures,
        ),
        ("ctb32_is_exact", ctb32_is_exact),
        ("ctb16_main10_is_exact", ctb16_main10_is_exact),
        (
            "ctb16_without_sao_or_deblocking_is_exact",
            ctb16_without_sao_or_deblocking_is_exact,
        ),
        (
            "ctb16_chroma_as_the_driver_decodes_it",
            ctb16_chroma_as_the_driver_decodes_it,
        ),
    ];
    common::run(cases, &video);
}

/// A track of `codec` without configuration record.
fn bare_track(codec: Codec, codec_id: &str) -> TrackInfo {
    TrackInfo {
        id: 1,
        video: true,
        codec: Some(codec),
        codec_id: codec_id.to_owned(),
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
    }
}

fn no_decode_queue_is_reported(video: &VideoDevice) {
    let config = DecoderConfig::new(bare_track(Codec::H265, "hvc1"));
    assert!(matches!(
        H265Decoder::new(video, &config),
        Err(DecodeError::NoVideoDecode)
    ));
    assert!(matches!(
        create_decoder(video, &config),
        Err(DecodeError::NoVideoDecode)
    ));
}

/// Decodes `spec` with a fresh decoder and compares every frame with
/// ffmpeg's. `None` (after asserting the reason) when the device does not
/// list the profile.
fn decode_and_compare(video: &VideoDevice, name: &str, spec: &Spec) -> Option<Vec<common::Frame>> {
    let path = common::stream(spec);
    let (track, packets) = common::packets(&path);
    assert_eq!(track.codec, Some(Codec::H265), "{name}: the track's codec");
    let profile = if spec.bit_depth > 8 { 2 } else { 1 };
    let config = DecoderConfig::new(track);
    if video
        .capabilities()
        .find(Codec::H265, profile, spec.bit_depth)
        .is_none()
    {
        match H265Decoder::new(video, &config) {
            Err(DecodeError::Unsupported(reason)) => {
                let profile_name = if profile == 2 { "Main 10" } else { "Main" };
                assert!(
                    reason.contains(&format!("H.265 {profile_name}")),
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
    assert_eq!(decoder.codec(), Codec::H265);
    let frames = common::decode_all(decoder.as_mut(), &packets);
    let format = decoder.format().expect("the stream format is known");
    assert_eq!(format.codec, Codec::H265);
    assert_eq!(format.profile, profile, "{name}: general_profile_idc");
    assert_eq!(format.bit_depth, spec.bit_depth, "{name}: bit depth");
    let reference = common::reference(&path, spec.bit_depth);
    common::assert_matches(name, &frames, &reference, spec.bit_depth);
    // Keyframes are the IRAP pictures: the container's sync samples.
    let probe = support::probe_packets(&path).expect("ffprobe");
    for frame in &frames {
        let packet = probe
            .iter()
            .find(|p| p.pts == Some(frame.pts))
            .expect("a packet with the frame's pts");
        assert_eq!(
            frame.keyframe, packet.keyframe,
            "{name}: keyframe flag of pts {}",
            frame.pts
        );
    }
    let mut indices: Vec<u64> = frames.iter().map(|f| f.decode_index).collect();
    indices.sort_unstable();
    indices.dedup();
    assert_eq!(
        indices.len(),
        frames.len(),
        "{name}: distinct decode indices"
    );
    Some(frames)
}

fn main_mp4_reordered(video: &VideoDevice) {
    let spec = Spec::new(Encoder::X265, Container::Mp4);
    decode_and_compare(video, "main_mp4_reordered", &spec);
}

fn main_matroska_without_reordering(video: &VideoDevice) {
    let spec = Spec::new(Encoder::X265, Container::Matroska)
        .no_b_frames()
        .frames(16);
    decode_and_compare(video, "main_matroska_without_reordering", &spec);
}

fn main_fragmented_mp4_gop(video: &VideoDevice) {
    let spec = Spec::new(Encoder::X265, Container::FragmentedMp4)
        .gop(4)
        .frames(16);
    decode_and_compare(video, "main_fragmented_mp4_gop", &spec);
}

fn main_mp4_slices(video: &VideoDevice) {
    // Four slices per picture: several slice segment offsets (the later
    // -x265-params replaces the support's own, so it repeats its values).
    let spec = Spec::new(Encoder::X265, Container::Mp4)
        .size(320, 240)
        .arg("-x265-params")
        .arg("log-level=error:bframes=3:slices=4");
    let path = common::stream(&spec);
    let slices = support::trace_headers(&path)
        .expect("trace_headers")
        .iter()
        .flat_map(|unit| unit.all("first_slice_segment_in_pic_flag"))
        .filter(|&flag| flag == 0)
        .count();
    assert!(
        slices > 0,
        "main_mp4_slices: x265 wrote several slices per picture"
    );
    decode_and_compare(video, "main_mp4_slices", &spec);
}

fn main_mp4_1080p(video: &VideoDevice) {
    // 1080 lines are coded as 1088: the conformance window crops 8.
    let spec = Spec::new(Encoder::X265, Container::Mp4)
        .size(1920, 1080)
        .frames(6);
    decode_and_compare(video, "main_mp4_1080p", &spec);
}

fn main10_mp4_reordered(video: &VideoDevice) {
    let spec = Spec::new(Encoder::X265, Container::Mp4)
        .bits(10)
        .size(320, 180);
    decode_and_compare(video, "main10_mp4_reordered", &spec);
}

fn main10_matroska_hdr10(video: &VideoDevice) {
    let spec = Spec::new(Encoder::X265, Container::Matroska).hdr(Hdr::Pq);
    let Some(frames) = decode_and_compare(video, "main10_matroska_hdr10", &spec) else {
        return;
    };
    for frame in &frames {
        assert_eq!(frame.color.transfer, TransferCharacteristics::Pq);
        assert_eq!(frame.color.primaries, ColorPrimaries::Bt2020);
        common::assert_pq_metadata("main10_matroska_hdr10", &frame.hdr, 1e-6);
    }
}

fn loop_gives_the_same_frames(video: &VideoDevice) {
    let name = "loop_gives_the_same_frames";
    let spec = Spec::new(Encoder::X265, Container::Mp4).gop(4).frames(14);
    let path = common::stream(&spec);
    let (track, packets) = common::packets(&path);
    let mut decoder =
        H265Decoder::new(video, &DecoderConfig::new(track)).expect("an H.265 decoder");
    let first = common::decode_all(&mut decoder, &packets);
    decoder.reset();
    let second = common::decode_all(&mut decoder, &packets);
    let reference = common::reference(&path, 8);
    common::assert_matches(name, &first, &reference, 8);
    common::assert_matches(name, &second, &reference, 8);
    // decode_index restarts with the reset.
    assert_eq!(
        first.iter().map(|f| f.decode_index).collect::<Vec<_>>(),
        second.iter().map(|f| f.decode_index).collect::<Vec<_>>(),
        "{name}: decode indices after the reset"
    );
}

/// The `nal_unit_type` of the first VCL NAL unit of a length-prefixed
/// access unit (4-byte lengths, as ffmpeg's MP4 muxer writes them).
fn vcl_type(data: &[u8]) -> Option<u8> {
    let mut rest = data;
    while rest.len() >= 6 {
        let length = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        let nal = rest.get(4..4 + length)?;
        let nal_type = (nal[0] >> 1) & 0x3F;
        if nal_type < 32 {
            return Some(nal_type);
        }
        rest = &rest[4 + length..];
    }
    None
}

fn cra_restart_skips_rasl_pictures(video: &VideoDevice) {
    let name = "cra_restart_skips_rasl_pictures";
    // x265 with open GOPs: keyframes after the first are CRA pictures with
    // RASL pictures (B-frames that precede them in output order).
    let spec = Spec::new(Encoder::X265, Container::Mp4).gop(4).frames(16);
    let path = common::stream(&spec);
    let (track, packets) = common::packets(&path);
    assert_eq!(
        track.codec_config.get(21).map(|b| (b & 3) + 1),
        Some(4),
        "{name}: 4-byte NAL unit lengths"
    );
    let types: Vec<Option<u8>> = packets.iter().map(|p| vcl_type(&p.data)).collect();
    let restart = (1..packets.len())
        .rev()
        .find(|&i| {
            types[i] == Some(CRA)
                && types[i + 1..]
                    .iter()
                    .any(|t| t.is_some_and(|t| RASL.contains(&t)))
        })
        .unwrap_or_else(|| panic!("{name}: a CRA picture with RASL pictures ({types:?})"));
    let skipped: Vec<i64> = packets[restart + 1..]
        .iter()
        .zip(&types[restart + 1..])
        .take_while(|(_, t)| !t.is_some_and(|t| (16..=23).contains(&t)))
        .filter(|(_, t)| t.is_some_and(|t| RASL.contains(&t)))
        .map(|(p, _)| p.pts)
        .collect();
    assert!(!skipped.is_empty());

    let mut decoder =
        H265Decoder::new(video, &DecoderConfig::new(track)).expect("an H.265 decoder");
    let mut frames = Vec::new();
    common::decode_packets(&mut decoder, &packets[..restart], &mut frames);
    decoder.flush().expect("flush");
    common::drain(&mut decoder, &mut frames);
    decoder.reset();
    common::decode_packets(&mut decoder, &packets[restart..], &mut frames);
    decoder.flush().expect("flush");
    common::drain(&mut decoder, &mut frames);

    // Expected: ffmpeg's frames without the RASL pictures of the CRA
    // picture the decoding restarted at.
    let full = common::reference(&path, 8);
    let mut expected = common::Reference {
        frames: Vec::new(),
        pts: Vec::new(),
        size: full.size,
    };
    for (pts, frame) in full.pts.iter().zip(full.frames) {
        if !skipped.contains(pts) {
            expected.pts.push(*pts);
            expected.frames.push(frame);
        }
    }
    common::assert_matches(name, &frames, &expected, 8);
}

/// Damage `damage` in a closed-GOP stream without reordering (key frames
/// every 4 pictures): the decoder recovers at the next IRAP picture.
fn recovers_from(video: &VideoDevice, name: &str, damage: common::Damage) {
    let spec = Spec::new(Encoder::X265, Container::Mp4)
        .no_b_frames()
        .gop(4)
        .frames(16)
        .arg("-x265-params")
        .arg("log-level=error:bframes=0:open-gop=0:scenecut=0");
    let path = common::stream(&spec);
    let (track, packets) = common::packets(&path);
    let (index, resume) = common::damage_point(&packets);
    let mut decoder =
        H265Decoder::new(video, &DecoderConfig::new(track)).expect("an H.265 decoder");
    let frames = common::decode_damaged(&mut decoder, &packets, index, damage);
    let reference = common::reference(&path, 8);
    // A packet that cannot parse is dropped and so are the pictures after
    // it up to the next IRAP (their RPS names the lost one); a truncated
    // one may still parse, then its picture shows whatever was decoded.
    let dropped_between = damage != common::Damage::Truncated;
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

fn missing_reference_waits_for_an_irap(video: &VideoDevice) {
    recovers_from(
        video,
        "missing_reference_waits_for_an_irap",
        common::Damage::Dropped,
    );
}

/// An x265 stream of 640 × 360 `testsrc2` with coding tree blocks of
/// `ctu` luma samples (`min-cu-size` 8) and extra x265 parameters.
fn ctb_spec(ctu: u32, bit_depth: u8, extra: &str) -> Spec {
    Spec::new(Encoder::X265, Container::Mp4)
        .size(640, 360)
        .frames(10)
        .bits(bit_depth)
        .arg("-x265-params")
        .arg(&format!(
            "log-level=error:bframes=3:ctu={ctu}:min-cu-size=8{extra}"
        ))
}

/// The CTB size the stream's SPS codes, from ffmpeg's `trace_headers`:
/// 2 to the power of `log2_min_luma_coding_block_size_minus3` plus 3 plus
/// `log2_diff_max_min_luma_coding_block_size`.
fn ctb_size(path: &std::path::Path) -> i64 {
    let units = support::trace_headers(path).expect("trace_headers");
    let value = |name: &str| {
        units
            .iter()
            .find_map(|unit| unit.all(name).first().copied())
            .unwrap_or_else(|| panic!("{name} in the SPS"))
    };
    1 << (value("log2_min_luma_coding_block_size_minus3")
        + 3
        + value("log2_diff_max_min_luma_coding_block_size"))
}

/// CTBs of 32: exact, as the default 64 is.
fn ctb32_is_exact(video: &VideoDevice) {
    let spec = ctb_spec(32, 8, "");
    assert_eq!(ctb_size(&common::stream(&spec)), 32);
    decode_and_compare(video, "ctb32_is_exact", &spec);
}

/// CTBs of 16 at 10 bits: exact (the deviation of
/// [`ctb16_chroma_as_the_driver_decodes_it`] is an 8-bit one).
fn ctb16_main10_is_exact(video: &VideoDevice) {
    let spec = ctb_spec(16, 10, "");
    assert_eq!(ctb_size(&common::stream(&spec)), 16);
    decode_and_compare(video, "ctb16_main10_is_exact", &spec);
}

/// CTBs of 16 at 8 bits without SAO, and without the deblocking filter:
/// exact; only the two filters together show the deviation.
fn ctb16_without_sao_or_deblocking_is_exact(video: &VideoDevice) {
    for (name, extra) in [
        ("ctb16 no-sao", ":no-sao=1"),
        ("ctb16 no-deblock", ":no-deblock=1"),
    ] {
        let spec = ctb_spec(16, 8, extra);
        assert_eq!(ctb_size(&common::stream(&spec)), 16, "{name}");
        decode_and_compare(video, name, &spec);
    }
}

/// ffmpeg's decoding of `path` through its own Vulkan Video decoder on the
/// device named `device` (`-hwaccel vulkan`, frames downloaded as NV12):
/// an independent use of the same driver. `hwdownload` fails if ffmpeg
/// fell back to software decoding.
fn driver_reference(path: &std::path::Path, device: &str) -> Result<Vec<Vec<u8>>, String> {
    let ffmpeg = support::find_tool("ffmpeg").ok_or("ffmpeg is not in PATH")?;
    let stream = support::probe_stream(path)?;
    let width = stream.int("width").ok_or("no width")? as usize;
    let height = stream.int("height").ok_or("no height")? as usize;
    let frame_size = width * height + 2 * width.div_ceil(2) * height.div_ceil(2);
    let mut command = std::process::Command::new(ffmpeg);
    command
        .args(["-nostdin", "-hide_banner", "-loglevel", "error"])
        .arg("-init_hw_device")
        .arg(format!("vulkan=vk:{device}"))
        .args(["-hwaccel", "vulkan", "-hwaccel_output_format", "vulkan"])
        .args(["-hwaccel_device", "vk", "-i"])
        .arg(path)
        .args(["-map", "0:v:0", "-fps_mode", "passthrough"])
        .args(["-vf", "hwdownload,format=nv12"])
        .args(["-f", "rawvideo", "-pix_fmt", "nv12", "-"]);
    let (out, _) = support::run(command)?;
    if frame_size == 0 || out.len() % frame_size != 0 {
        return Err(format!("{} bytes are not whole frames", out.len()));
    }
    Ok(out.chunks(frame_size).map(<[u8]>::to_vec).collect())
}

/// CTBs of 16 at 8 bits with SAO and deblocking: NVIDIA's driver
/// 620 decodes a few chroma samples differently from the specification
/// (decoder module docs, **Known deviation**; contract section 6). Luma is
/// exact; chroma is either exact (a driver without the defect) or exactly
/// what ffmpeg's own Vulkan Video decoder gets from the same driver.
fn ctb16_chroma_as_the_driver_decodes_it(video: &VideoDevice) {
    let name = "ctb16_chroma_as_the_driver_decodes_it";
    let spec = ctb_spec(16, 8, "");
    let path = common::stream(&spec);
    assert_eq!(ctb_size(&path), 16);
    let (track, packets) = common::packets(&path);
    let mut decoder = create_decoder(video, &DecoderConfig::new(track))
        .unwrap_or_else(|e| panic!("{name}: creating the decoder: {e}"));
    let frames = common::decode_all(decoder.as_mut(), &packets);
    let reference = common::reference(&path, 8);
    assert_eq!(frames.len(), reference.frames.len(), "{name}: frame count");
    let luma = 640 * 360;
    let mut chroma_differences = Vec::new();
    for (i, (frame, expected)) in frames.iter().zip(&reference.frames).enumerate() {
        assert_eq!(frame.pts, reference.pts[i], "{name}: frame {i}'s pts");
        assert!(
            frame.bytes[..luma] == expected[..luma],
            "{name}: frame {i}'s luma differs from ffmpeg's software decoding"
        );
        let differing = frame.bytes[luma..]
            .iter()
            .zip(&expected[luma..])
            .filter(|(a, b)| a != b)
            .count();
        chroma_differences.push(differing);
    }
    if chroma_differences.iter().all(|&n| n == 0) {
        println!("{name}: the driver decodes CTB 16 streams exactly");
        return;
    }
    println!(
        "{name}: chroma bytes that differ from the specification per frame: {chroma_differences:?}"
    );
    let device = video.context().info().name.clone();
    let driver = match driver_reference(&path, &device) {
        Ok(frames) => frames,
        Err(e) => {
            support::skip(&format!(
                "{name}: ffmpeg's Vulkan Video decoding is not available ({e}); the \
                 chroma deviation {chroma_differences:?} is not compared"
            ));
            return;
        }
    };
    assert_eq!(driver.len(), frames.len(), "{name}: ffmpeg's frame count");
    for (i, (frame, expected)) in frames.iter().zip(&driver).enumerate() {
        assert!(
            frame.bytes == *expected,
            "{name}: frame {i} differs from ffmpeg's Vulkan Video decoding on the same driver \
             (at byte {:?})",
            support::first_difference(&frame.bytes, expected)
        );
    }
}
