// HyperTK, no upstream counterpart: the player's probe
// (src/player/probe.rs) on test streams made with the system's ffmpeg and
// on broken files. Expected values come from ffprobe (`probe_stream`:
// size, profile, frame rate, duration, colour tags, HDR side data) and
// from the notices' texts (mpvbackground's, src/player/notice.rs).

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use hypertk_video::decode::{DecodeCapabilities, ProfileSupport};
use hypertk_video::player::{Notice, StreamInfo, probe, probe_with};
use hypertk_video::types::StreamFormat;
use hypertk_video::{
    Codec, ColorPrimaries, ContainerFormat, MatrixCoefficients, TransferCharacteristics,
};
use hyperwm_vulkan::vk;
use support::{Container, Encoder, Hdr, Spec};

/// A scratch file under the target's temporary directory.
fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("hypertk-video-player-probe");
    std::fs::create_dir_all(&dir).expect("scratch directory");
    dir.join(name)
}

fn encode(spec: &Spec) -> Option<PathBuf> {
    support::require_tools()?;
    match support::encode(spec) {
        Ok(path) => Some(path),
        Err(e) => {
            support::skip(&format!("{}: {e}", spec.file_name()));
            None
        }
    }
}

fn reason(notice: &Notice) -> &str {
    match notice {
        Notice::Unsupported { reason, .. } => reason,
        other => panic!("not an unsupported notice: {other:?}"),
    }
}

/// The probe against ffprobe's view of the same file.
fn check_against_ffprobe(path: &Path, info: &StreamInfo) {
    let stream = support::probe_stream(path).expect("ffprobe");
    assert_eq!(i64::from(info.width), stream.int("width").expect("width"));
    assert_eq!(
        i64::from(info.height),
        stream.int("height").expect("height")
    );
    if let Some(rate) = stream.get("r_frame_rate")
        && let Some((n, d)) = rate.split_once('/')
    {
        let want = n.parse::<f64>().unwrap() / d.parse::<f64>().unwrap();
        let got = info.frame_rate.expect("a frame rate");
        assert!((got - want).abs() < 0.01, "frame rate {got} vs {want}");
    }
    let profile = stream.get("profile").unwrap_or("");
    let want_profile = match (info.format.codec, profile) {
        (Codec::H264, "High") => Some(100),
        (Codec::H264, "High 10") => Some(110),
        (Codec::H264, "Main") => Some(77),
        (Codec::H265, "Main") => Some(1),
        (Codec::H265, "Main 10") => Some(2),
        (Codec::Av1, "Main") => Some(0),
        _ => None,
    };
    if let Some(want) = want_profile {
        assert_eq!(info.format.profile, want, "profile {profile}");
    }
    let transfer = match stream.get("color_transfer") {
        Some("bt709") => Some(TransferCharacteristics::Bt709),
        Some("smpte2084") => Some(TransferCharacteristics::Pq),
        Some("arib-std-b67") => Some(TransferCharacteristics::Hlg),
        _ => None,
    };
    if let Some(transfer) = transfer {
        assert_eq!(info.color.transfer, transfer);
    }
    let primaries = match stream.get("color_primaries") {
        Some("bt709") => Some(ColorPrimaries::Bt709),
        Some("bt2020") => Some(ColorPrimaries::Bt2020),
        _ => None,
    };
    if let Some(primaries) = primaries {
        assert_eq!(info.color.primaries, primaries);
    }
    let matrix = match stream.get("color_space") {
        Some("bt709") => Some(MatrixCoefficients::Bt709),
        Some("bt2020nc") => Some(MatrixCoefficients::Bt2020Ncl),
        _ => None,
    };
    if let Some(matrix) = matrix {
        assert_eq!(info.color.matrix, matrix);
    }
    if let Some(range) = stream.get("color_range") {
        assert_eq!(info.color.full_range, range == "pc", "range {range}");
    }
    let aspect = stream
        .get("sample_aspect_ratio")
        .and_then(|r| r.split_once(':'))
        .and_then(|(n, d)| Some((n.parse::<u32>().ok()?, d.parse::<u32>().ok()?)))
        .filter(|&(n, d)| n > 0 && d > 0)
        .unwrap_or((1, 1));
    assert_eq!(info.sample_aspect, aspect, "sample aspect ratio");
}

#[test]
fn missing_files_and_directories_are_not_found() {
    let missing = scratch("no-such-video.mp4");
    let _ = std::fs::remove_file(&missing);
    assert_eq!(probe(&missing), Err(Notice::NotFound(missing.clone())));
    let dir = scratch("a-directory.mkv");
    std::fs::create_dir_all(&dir).expect("directory");
    assert_eq!(probe(&dir), Err(Notice::NotFound(dir.clone())));
}

#[test]
fn other_files_are_not_videos() {
    let text = scratch("notes.mp4");
    std::fs::write(&text, b"just some text, not a video at all\n").expect("write");
    let notice = probe(&text).expect_err("text");
    assert_eq!(reason(&notice), "not a video file");
    assert_eq!(notice.title(), "Video format not supported");
    let empty = scratch("empty.mkv");
    std::fs::write(&empty, b"").expect("write");
    assert!(matches!(probe(&empty), Err(Notice::Unsupported { .. })));
}

#[test]
fn h264_mp4_matches_ffprobe() {
    let Some(path) = encode(&Spec::new(Encoder::X264, Container::Mp4)) else {
        return;
    };
    let info = probe(&path).expect("probe");
    assert_eq!(info.container, ContainerFormat::Mp4);
    assert_eq!(info.codec_id, "avc1");
    assert_eq!(info.format.codec, Codec::H264);
    assert_eq!(info.format.bit_depth, 8);
    assert!(!info.is_hdr());
    check_against_ffprobe(&path, &info);
    // 12 frames at 25 fps.
    let duration = info.duration.expect("duration");
    assert_eq!(duration.as_millis(), 480, "{duration:?}");
    assert_eq!(info.sample_aspect, (1, 1));
    // The stream carries no colour description (ffprobe shows none).
    assert_eq!(
        info.describe(),
        "SDR (unknown, unknown), 256×144, H.264 High"
    );
}

#[test]
fn hdr10_h265_matroska_is_hdr_with_its_peak() {
    let Some(path) = encode(&Spec::new(Encoder::X265, Container::Matroska).hdr(Hdr::Pq)) else {
        return;
    };
    let info = probe(&path).expect("probe");
    assert_eq!(info.container, ContainerFormat::Matroska);
    assert_eq!(info.codec_id, "V_MPEGH/ISO/HEVC");
    assert_eq!(info.format.codec, Codec::H265);
    assert_eq!(info.format.bit_depth, 10);
    assert!(info.is_hdr());
    check_against_ffprobe(&path, &info);
    // MaxCLL 1000 (tests/support's HDR10 metadata).
    assert_eq!(info.hdr.peak_luminance(), Some(1000.0));
    let light = info.hdr.content_light.expect("content light level");
    assert_eq!((light.max_cll, light.max_fall), support::PQ_CONTENT_LIGHT);
    let mastering = info.hdr.mastering.expect("mastering display");
    assert!((mastering.max_luminance - 1000.0).abs() < 1e-6);
    assert!((mastering.min_luminance - 0.0001).abs() < 1e-9);
    let text = info.describe();
    assert!(
        text.starts_with("HDR (PQ, BT.2020), 256×144, peak 1000 nits, H.265 Main 10"),
        "{text}"
    );
}

#[test]
fn hlg_has_no_peak() {
    let Some(path) = encode(&Spec::new(Encoder::X264, Container::Matroska).hdr(Hdr::Hlg)) else {
        return;
    };
    let info = probe(&path).expect("probe");
    assert!(info.is_hdr());
    assert_eq!(info.color.transfer, TransferCharacteristics::Hlg);
    check_against_ffprobe(&path, &info);
    assert_eq!(info.hdr.peak_luminance(), None);
    let text = info.describe();
    assert!(
        text.starts_with("HDR (HLG, BT.2020), 256×144, H.264 High 10"),
        "{text}"
    );
}

#[test]
fn av1_webm_hdr10() {
    let Some(path) = encode(&Spec::new(Encoder::SvtAv1, Container::WebM).hdr(Hdr::Pq)) else {
        return;
    };
    let info = probe(&path).expect("probe");
    assert_eq!(info.container, ContainerFormat::WebM);
    assert_eq!(info.codec_id, "V_AV1");
    assert_eq!(info.format.codec, Codec::Av1);
    assert_eq!(info.format.bit_depth, 10);
    assert!(info.is_hdr());
    check_against_ffprobe(&path, &info);
    assert_eq!(info.hdr.peak_luminance(), Some(1000.0));
    assert!(info.describe().contains("AV1 Main"), "{}", info.describe());
}

/// AV1 has no sample aspect ratio in its sequence header: the container's
/// (MP4 `pasp`, Matroska's display size) is the only source.
#[test]
fn av1_sample_aspect_from_the_container() {
    for container in [Container::Mp4, Container::Matroska, Container::WebM] {
        let spec = Spec::new(Encoder::Aom, container)
            .arg("-vf")
            .arg("setsar=4/3");
        let Some(path) = encode(&spec) else {
            return;
        };
        let info = probe(&path).expect("probe");
        // WebM has no display aspect ratio unit: ffmpeg writes the display
        // width in pixels, 341 for 256 at 4:3, so the ratio is 341:256.
        let want = if container == Container::WebM {
            (341, 256)
        } else {
            (4, 3)
        };
        assert_eq!(info.sample_aspect, want, "{container:?}");
        check_against_ffprobe(&path, &info);
    }
}

#[test]
fn av1_mp4_from_libaom() {
    let Some(path) = encode(&Spec::new(Encoder::Aom, Container::Mp4)) else {
        return;
    };
    let info = probe(&path).expect("probe");
    assert_eq!(info.codec_id, "av01");
    assert_eq!(info.format.codec, Codec::Av1);
    check_against_ffprobe(&path, &info);
}

/// SVT-AV1 with switch frames (`sframe-dist`) writes the largest AV1
/// frame size (16384 × 8704) into the sequence header and codes the real
/// size in every frame header (`frame_size_override_flag`, AV1 5.9.5):
/// the probe reports the frames' size, as ffprobe's decoded frames and
/// the MP4 track have it (ffprobe's stream size is the maximum), and a
/// device that decodes up to 8192 × 8192 accepts the stream.
#[test]
fn av1_maximum_frame_size_is_only_a_bound() {
    let spec = Spec::new(Encoder::SvtAv1, Container::Mp4)
        .size(320, 176)
        .arg("-svtav1-params")
        .arg("sframe-dist=6");
    let Some(path) = encode(&spec) else {
        return;
    };
    // The stream exercises what the test is about (values from ffmpeg's
    // trace_headers).
    let units = support::trace_headers(&path).expect("trace_headers");
    let all = |name: &str| -> Vec<i64> { units.iter().flat_map(|u| u.all(name)).collect() };
    assert_eq!(all("max_frame_width_minus_1").first(), Some(&16383));
    assert_eq!(all("max_frame_height_minus_1").first(), Some(&8703));
    assert!(all("frame_size_override_flag").contains(&1));
    assert_eq!(all("frame_width_minus_1").first(), Some(&319));
    assert_eq!(all("frame_height_minus_1").first(), Some(&175));

    // ffprobe's stream size is the sequence header's maximum; its decoded
    // frames (libdav1d) and the MP4 track are 320 × 176.
    let ffprobe = support::find_tool("ffprobe").expect("ffprobe");
    let mut command = Command::new(ffprobe);
    command
        .args(["-v", "error", "-select_streams", "v:0"])
        .args(["-show_entries", "frame=width,height", "-of", "csv=p=0"])
        .arg(&path);
    let (out, _) = support::run(command).expect("ffprobe -show_frames");
    let sizes: Vec<String> = String::from_utf8_lossy(&out)
        .lines()
        .map(str::to_owned)
        .collect();
    assert!(!sizes.is_empty());
    assert!(sizes.iter().all(|s| s == "320,176"), "{sizes:?}");
    let track = hypertk_video::container::Demuxer::open(&path)
        .expect("demuxer")
        .selected_track()
        .clone();
    assert_eq!((track.width, track.height), (320, 176));

    let info = probe(&path).expect("probe");
    assert_eq!(info.format.codec, Codec::Av1);
    assert_eq!(info.format.profile, 0);
    assert_eq!((info.width, info.height), (320, 176));
    assert_eq!(
        (info.format.coded_width, info.format.coded_height),
        (320, 176)
    );

    // A device like an NVIDIA GPU's AV1 Main entry: 128 × 128 to 8192 ×
    // 8192.
    let entry = ProfileSupport {
        codec: Codec::Av1,
        profile: 0,
        bit_depth: 8,
        max_level: 23,
        min_coded_extent: (128, 128),
        max_coded_extent: (8192, 8192),
        max_dpb_slots: 9,
        max_active_references: 7,
        output_format: vk::Format::G8_B8R8_2PLANE_420_UNORM,
        dpb_format: vk::Format::G8_B8R8_2PLANE_420_UNORM,
        coincide: true,
        distinct: true,
        separate_reference_images: true,
        film_grain: false,
    };
    let caps = DecodeCapabilities {
        profiles: vec![entry],
    };
    let checked = probe_with(&path, &caps).expect("the device decodes the frames' size");
    assert_eq!((checked.width, checked.height), (320, 176));
    // The sequence header's maximum alone would be refused.
    let maximum = StreamFormat {
        coded_width: 16384,
        coded_height: 8704,
        ..info.format
    };
    assert!(caps.check(&maximum).is_err());
}

#[test]
fn other_codecs_are_named() {
    if support::require_tools().is_none() {
        return;
    }
    let path = scratch("vp9.webm");
    if !path.is_file() {
        let ffmpeg = support::find_tool("ffmpeg").expect("ffmpeg");
        let mut command = Command::new(ffmpeg);
        command.args([
            "-hide_banner",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=64x64:rate=10:duration=0.3",
            "-c:v",
            "libvpx-vp9",
        ]);
        command.arg(&path);
        if let Err(e) = support::run(command) {
            support::skip(&format!("no VP9 encoder: {e}"));
            return;
        }
    }
    let notice = probe(&path).expect_err("VP9");
    assert_eq!(reason(&notice), "VP9 is not supported");
}

#[test]
fn truncated_files_give_a_notice() {
    let Some(path) = encode(&Spec::new(Encoder::X264, Container::Mp4)) else {
        return;
    };
    let bytes = std::fs::read(&path).expect("read");
    for len in [8usize, 40, 200, bytes.len() / 3] {
        let cut = scratch(&format!("truncated-{len}.mp4"));
        std::fs::write(&cut, &bytes[..len.min(bytes.len())]).expect("write");
        match probe(&cut) {
            Err(Notice::Unsupported { path, reason }) => {
                assert_eq!(path, cut);
                assert!(!reason.is_empty());
            }
            // A cut after the headers and the first packet still probes.
            Ok(info) => assert_eq!(info.format.codec, Codec::H264),
            Err(other) => panic!("{other:?}"),
        }
    }
}

#[test]
fn probe_with_checks_the_capabilities() {
    let Some(path) = encode(&Spec::new(Encoder::X264, Container::Mp4)) else {
        return;
    };
    let info = probe(&path).expect("probe");
    let none = DecodeCapabilities::default();
    let want = none.check(&info.format).expect_err("nothing is supported");
    match probe_with(&path, &none) {
        Err(Notice::Unsupported { path: p, reason }) => {
            assert_eq!(p, path);
            assert_eq!(reason, want);
        }
        other => panic!("{other:?}"),
    }
}
