// HyperTK, no upstream counterpart: helpers of the container tests. Owner:
// video-container.
//! Comparison of the demuxers with ffprobe, and a reader that checks the
//! invariants every demuxer must keep.
//!
//! Expected values come from ffprobe's packet list and stream properties
//! (the independent reader), from the constants of `tests/support` for the
//! HDR10 streams, and from tables of the H.273 code points restated here
//! from the specification.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use hypertk_video::container::Demuxer;
use hypertk_video::{Codec, ContainerFormat, Packet, TrackInfo};

use crate::support::{self, Container, Hdr, ProbePacket, Spec};

pub mod synth;

/// Encodes `spec`, or prints why the test is skipped and returns `None`.
/// A missing encoder is a skip; any other failure is a test failure.
pub fn stream(spec: &Spec) -> Option<PathBuf> {
    support::require_tools()?;
    match support::encode(spec) {
        Ok(path) => Some(path),
        Err(message) => {
            let missing = message.contains("Unknown encoder")
                || message.contains("Encoder not found")
                || message.contains("cannot go into");
            assert!(missing, "encoding {}: {message}", spec.file_name());
            support::skip(&format!("cannot encode {}", spec.file_name()));
            None
        }
    }
}

/// Every packet of the demuxer's selected track, until `Ok(None)`.
pub fn read_all(demuxer: &mut Demuxer) -> Vec<Packet> {
    let mut packets = Vec::new();
    while let Some(packet) = demuxer.next_packet().expect("packet") {
        packets.push(packet);
        assert!(packets.len() < 100_000, "the stream does not end");
    }
    packets
}

/// ffprobe's `codec_name` of a codec.
fn codec_name(codec: Codec) -> &'static str {
    match codec {
        Codec::H264 => "h264",
        Codec::H265 => "hevc",
        Codec::Av1 => "av1",
    }
}

/// H.273 code points of ffprobe's colour names (tables 2, 3 and 4).
fn primaries_code(name: &str) -> Option<u8> {
    Some(match name {
        "bt709" => 1,
        "unknown" => 2,
        "bt470m" => 4,
        "bt470bg" => 5,
        "smpte170m" => 6,
        "smpte240m" => 7,
        "film" => 8,
        "bt2020" => 9,
        "smpte428" => 10,
        "smpte431" => 11,
        "smpte432" => 12,
        _ => return None,
    })
}

fn transfer_code(name: &str) -> Option<u8> {
    Some(match name {
        "bt709" => 1,
        "unknown" => 2,
        "bt470m" => 4,
        "bt470bg" => 5,
        "smpte170m" => 6,
        "smpte240m" => 7,
        "linear" => 8,
        "iec61966-2-4" => 11,
        "iec61966-2-1" => 13,
        "bt2020-10" => 14,
        "bt2020-12" => 15,
        "smpte2084" => 16,
        "smpte428" => 17,
        "arib-std-b67" => 18,
        _ => return None,
    })
}

fn matrix_code(name: &str) -> Option<u8> {
    Some(match name {
        "gbr" => 0,
        "bt709" => 1,
        "unknown" => 2,
        "fcc" => 4,
        "bt470bg" => 5,
        "smpte170m" => 6,
        "smpte240m" => 7,
        "ycgco" => 8,
        "bt2020nc" => 9,
        "bt2020c" => 10,
        _ => return None,
    })
}

/// A rational such as `34000/50000` or `1000/1` as a number.
fn rational(text: &str) -> f64 {
    match text.split_once('/') {
        Some((n, d)) => n.parse::<f64>().unwrap() / d.parse::<f64>().unwrap(),
        None => text.parse().unwrap(),
    }
}

/// Whether the raw file holds `needle` anywhere (how the tests tell that a
/// container carries HDR boxes or elements, independently of the demuxer).
fn contains(bytes: &[u8], needle: &[u8]) -> bool {
    bytes.windows(needle.len()).any(|w| w == needle)
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

/// The kind of container a test stream is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Mp4,
    Fragmented,
    Matroska,
}

impl Kind {
    pub fn of(spec: &Spec) -> Kind {
        match spec.container {
            Container::Mp4 => Kind::Mp4,
            Container::FragmentedMp4 => Kind::Fragmented,
            Container::Matroska | Container::WebM => Kind::Matroska,
        }
    }
}

/// The stream's properties against ffprobe's.
pub fn check_track(path: &Path, spec: &Spec, track: &TrackInfo) {
    let probe = support::probe_stream(path).expect("ffprobe");
    let what = spec.file_name();
    assert!(track.video, "{what}: video track");
    let expected_codec = probe.get("codec_name").expect("codec_name");
    assert_eq!(
        track.codec.map(codec_name),
        Some(expected_codec),
        "{what}: codec"
    );
    assert_eq!(
        track.width as i64,
        probe.int("width").unwrap(),
        "{what}: width"
    );
    assert_eq!(
        track.height as i64,
        probe.int("height").unwrap(),
        "{what}: height"
    );
    let (num, den) = probe.time_base().expect("time_base");
    assert_eq!(
        (track.time_base.num, track.time_base.den),
        (num, den),
        "{what}: time base"
    );
    // An empty movie box cannot hold the AV1 configuration (ffmpeg writes
    // an `av1C` box without payload: the sequence header is in the first
    // sample).
    if !(Kind::of(spec) == Kind::Fragmented && track.codec == Some(Codec::Av1)) {
        assert!(
            !track.codec_config.is_empty(),
            "{what}: codec configuration"
        );
    }

    // The container's duration, where it has one (an MP4's media duration:
    // the sum of the sample durations; ffprobe prints N/A for Matroska's
    // stream, which `check_packets` measures against the packets).
    let duration = probe.int("duration_ts");
    match Kind::of(spec) {
        Kind::Mp4 => assert_eq!(track.duration, duration, "{what}: duration"),
        Kind::Fragmented => {
            if let Some(ours) = track.duration {
                assert_eq!(Some(ours), duration, "{what}: duration");
            }
        }
        Kind::Matroska => {}
    }
    if let Some(frames) = probe.int("nb_frames") {
        assert_eq!(
            track.frame_count,
            Some(frames as u64),
            "{what}: frame count"
        );
    }

    // The sample aspect ratio: ffprobe's is the container's when it states
    // one (a `pasp` box, Matroska's display size), else the bitstream's;
    // the streams made here carry the same ratio in both or none.
    let want_aspect = probe
        .get("sample_aspect_ratio")
        .and_then(|r| r.split_once(':'))
        .and_then(|(n, d)| Some((n.parse::<u32>().ok()?, d.parse::<u32>().ok()?)))
        .filter(|&(n, d)| n > 0 && d > 0)
        .unwrap_or((1, 1));
    assert_eq!(
        track.sample_aspect.unwrap_or((1, 1)),
        want_aspect,
        "{what}: sample aspect ratio"
    );

    // Colour tags.
    let primaries = primaries_code(probe.get("color_primaries").unwrap()).unwrap();
    let transfer = transfer_code(probe.get("color_transfer").unwrap()).unwrap();
    let matrix = matrix_code(probe.get("color_space").unwrap()).unwrap();
    let full_range = probe.get("color_range") == Some("pc");
    match track.color {
        Some(color) => {
            assert_eq!(color.primaries.to_h273(), primaries, "{what}: primaries");
            assert_eq!(color.transfer.to_h273(), transfer, "{what}: transfer");
            assert_eq!(color.matrix.to_h273(), matrix, "{what}: matrix");
            assert_eq!(color.full_range, full_range, "{what}: range");
        }
        None => assert_eq!(
            (primaries, transfer, matrix),
            (2, 2, 2),
            "{what}: no colour"
        ),
    }
    if spec.hdr == Hdr::Pq {
        let color = track.color.expect("an HDR10 stream is tagged");
        assert_eq!(color.transfer.to_h273(), 16);
        assert!(color.is_hdr());
    }
    if spec.hdr == Hdr::Hlg {
        assert_eq!(track.color.expect("tagged").transfer.to_h273(), 18);
    }

    // HDR metadata: what the container holds.
    let bytes = std::fs::read(path).unwrap();
    // Matroska: the `MasteringMetadata` element (55 D0, its size, then
    // `PrimaryRChromaticityX` 55 D1) and `MaxCLL` 1000 (55 BC 82 03 E8) as
    // ffmpeg writes them.
    let mastering_element = bytes
        .windows(5)
        .any(|w| w[..2] == [0x55, 0xD0] && w[3..] == [0x55, 0xD1]);
    let holds_mastering = match Kind::of(spec) {
        Kind::Mp4 | Kind::Fragmented => contains(&bytes, b"mdcv"),
        Kind::Matroska => spec.hdr == Hdr::Pq && mastering_element,
    };
    let holds_light = match Kind::of(spec) {
        Kind::Mp4 | Kind::Fragmented => contains(&bytes, b"clli"),
        Kind::Matroska => spec.hdr == Hdr::Pq && contains(&bytes, &[0x55, 0xBC, 0x82, 0x03, 0xE8]),
    };
    if Kind::of(spec) == Kind::Matroska && spec.hdr == Hdr::Pq {
        assert!(
            holds_mastering && holds_light,
            "{what}: ffmpeg wrote the HDR elements"
        );
    }
    assert_eq!(
        track.hdr.mastering.is_some(),
        holds_mastering,
        "{what}: mastering metadata"
    );
    assert_eq!(
        track.hdr.content_light.is_some(),
        holds_light,
        "{what}: light level"
    );
    if let Some(m) = track.hdr.mastering {
        // The H.265 SEI's units, as the constants of the stream.
        let (x, y, white, max, min) = support::PQ_MASTERING_SEI;
        // Red, green, blue = SEI order's third, first and second.
        let expected = [
            (f64::from(x[2]) / 50_000.0, f64::from(y[2]) / 50_000.0),
            (f64::from(x[0]) / 50_000.0, f64::from(y[0]) / 50_000.0),
            (f64::from(x[1]) / 50_000.0, f64::from(y[1]) / 50_000.0),
        ];
        for (got, want) in m.primaries.iter().zip(expected) {
            assert!(
                close(got.0, want.0) && close(got.1, want.1),
                "{what}: primaries {got:?} {want:?}"
            );
        }
        assert!(
            close(m.white_point.0, f64::from(white.0) / 50_000.0),
            "{what}: white x"
        );
        assert!(
            close(m.white_point.1, f64::from(white.1) / 50_000.0),
            "{what}: white y"
        );
        assert!(
            close(m.max_luminance, f64::from(max) / 10_000.0),
            "{what}: max luminance"
        );
        assert!(
            close(m.min_luminance, f64::from(min) / 10_000.0),
            "{what}: min luminance"
        );
        // ffprobe's own reading of the same values.
        assert!(close(
            m.primaries[0].0,
            rational(probe.side_data("red_x").unwrap())
        ));
        assert!(close(
            m.primaries[1].1,
            rational(probe.side_data("green_y").unwrap())
        ));
        assert!(close(
            m.max_luminance,
            rational(probe.side_data("max_luminance").unwrap())
        ));
    }
    if let Some(l) = track.hdr.content_light {
        assert_eq!(
            (l.max_cll, l.max_fall),
            support::PQ_CONTENT_LIGHT,
            "{what}: content light level"
        );
        assert_eq!(
            i64::from(l.max_cll),
            probe
                .int("side_data_list.side_data.1.max_content")
                .or(probe.int("side_data_list.side_data.0.max_content"))
                .unwrap()
        );
    }
}

/// How many bytes the frame length prefix of an H.264 or H.265 sample has.
fn length_size(track: &TrackInfo) -> Option<usize> {
    match track.codec? {
        Codec::H264 => Some((track.codec_config.get(4)? & 3) as usize + 1),
        Codec::H265 => Some((track.codec_config.get(21)? & 3) as usize + 1),
        Codec::Av1 => None,
    }
}

/// The packets against ffprobe's list, and the sanity of their data.
pub fn check_packets(path: &Path, spec: &Spec, demuxer: &mut Demuxer, packets: &[Packet]) {
    let what = spec.file_name();
    let kind = Kind::of(spec);
    let probe: Vec<ProbePacket> = support::probe_packets(path).expect("ffprobe");
    assert_eq!(packets.len(), probe.len(), "{what}: packet count");
    let file = std::fs::read(path).unwrap();
    let track = demuxer.selected_track().clone();
    let prefix = length_size(&track);
    for (i, (p, q)) in packets.iter().zip(&probe).enumerate() {
        let at = format!("{what}, packet {i}");
        assert_eq!(p.track, track.id, "{at}: track");
        assert_eq!(Some(p.pts), q.pts, "{at}: pts");
        match kind {
            Kind::Mp4 | Kind::Fragmented => assert_eq!(p.dts, q.dts, "{at}: dts"),
            Kind::Matroska => assert_eq!(p.dts, None, "{at}: no dts in Matroska"),
        }
        assert_eq!(p.duration, q.duration, "{at}: duration");
        assert_eq!(p.data.len() as u64, q.size, "{at}: size");
        assert_eq!(p.keyframe, q.keyframe, "{at}: keyframe");
        assert_eq!(p.time_base, track.time_base, "{at}: time base");
        match kind {
            // ffprobe's offset of an MP4 sample is its data's.
            Kind::Mp4 | Kind::Fragmented => assert_eq!(Some(p.pos), q.pos, "{at}: pos"),
            // ffprobe's offset of a Matroska frame is the block payload's
            // start: the frame follows the track number (one byte for
            // track 1), the timecode and the flags.
            Kind::Matroska => assert_eq!(Some(p.pos), q.pos.map(|pos| pos + 4), "{at}: pos"),
        }
        let at_pos = &file[p.pos as usize..p.pos as usize + p.data.len()];
        assert_eq!(p.data, at_pos, "{at}: data is the file's bytes at pos");
        if let Some(prefix) = prefix {
            // The length-prefixed NAL units fill the sample exactly.
            let mut rest = &p.data[..];
            while !rest.is_empty() {
                assert!(rest.len() > prefix, "{at}: NAL unit prefix");
                let size = rest[..prefix]
                    .iter()
                    .fold(0usize, |a, &b| (a << 8) | b as usize);
                assert!(
                    size > 0 && prefix + size <= rest.len(),
                    "{at}: NAL unit size"
                );
                rest = &rest[prefix + size..];
            }
        }
    }
    assert!(
        packets.first().is_none_or(|p| p.keyframe),
        "{what}: the first packet is a key frame"
    );
    assert!(
        demuxer.next_packet().unwrap().is_none(),
        "{what}: the end is final"
    );
    assert!(
        demuxer.next_packet().unwrap().is_none(),
        "{what}: the end is final, twice"
    );

    // The duration: ffprobe's list gives the span of the presentation.
    let first = probe.iter().filter_map(|q| q.pts).min().unwrap();
    let last_end = probe
        .iter()
        .map(|q| q.pts.unwrap() + q.duration.unwrap_or(0))
        .max()
        .unwrap();
    let span = last_end - first;
    if kind == Kind::Matroska {
        // ffmpeg writes the segment's duration.
        if demuxer.tracks().len() == 1 {
            assert_eq!(track.duration, Some(span), "{what}: announced duration");
        } else {
            // The segment's duration covers the audio too.
            assert!(
                track.duration.is_some_and(|d| d >= span),
                "{what}: announced duration"
            );
        }
    }
    assert_eq!(
        demuxer.duration(),
        track.duration.or(Some(span)),
        "{what}: duration()"
    );
    // After a whole pass the frame count of the selected track is whole.
    if let Some(count) = demuxer.selected_track().frame_count {
        assert_eq!(
            count,
            packets.len() as u64,
            "{what}: frame count after reading"
        );
    }
}

/// The keyframe the demuxer must pick for `target`: the last keyframe (in
/// decode order) with `pts` ≤ the target, stopping at the first one above
/// it; the first keyframe when none is below.
fn expected_keyframe(probe: &[ProbePacket], target: i64) -> Option<usize> {
    let mut best = None;
    let mut first = None;
    for (index, q) in probe.iter().enumerate() {
        if !q.keyframe {
            continue;
        }
        first.get_or_insert(index);
        if q.pts.unwrap() > target {
            break;
        }
        best = Some(index);
    }
    best.or(first)
}

/// Rewinding and seeking to keyframes.
pub fn check_seek(path: &Path, spec: &Spec, demuxer: &mut Demuxer, packets: &[Packet]) {
    let what = spec.file_name();
    let probe = support::probe_packets(path).expect("ffprobe");
    // A second pass after `rewind` gives the same packets.
    demuxer.rewind().unwrap();
    let again = read_all(demuxer);
    assert_eq!(again, packets, "{what}: rewind");

    let keyframes: Vec<i64> = probe
        .iter()
        .filter(|q| q.keyframe)
        .map(|q| q.pts.unwrap())
        .collect();
    let max = probe.iter().map(|q| q.pts.unwrap()).max().unwrap();
    let mut targets = vec![i64::MIN / 4, -1_000, 0, max, max + 1_000_000];
    for &k in &keyframes {
        targets.extend([k - 1, k, k + 1]);
    }
    for target in targets {
        let index = expected_keyframe(&probe, target).unwrap();
        let found = demuxer.seek_keyframe(target).unwrap();
        assert_eq!(found, probe[index].pts, "{what}: seek to {target}");
        let tail = read_all(demuxer);
        assert_eq!(
            tail.len(),
            probe.len() - index,
            "{what}: packets after seeking to {target}"
        );
        assert_eq!(
            &tail[..],
            &packets[index..],
            "{what}: packets after seeking to {target}"
        );
        assert!(tail[0].keyframe);
    }
    // Rewind after the seeks.
    demuxer.rewind().unwrap();
    assert_eq!(read_all(demuxer), packets, "{what}: rewind after seeking");
}

/// A test stream with an audio track added (`-c:v copy`), so that the
/// samples of the two tracks are interleaved in the file. `None` when the
/// audio encoder is not there.
pub fn stream_with_audio(spec: &Spec, audio_codec: &str) -> Option<PathBuf> {
    let video = stream(spec)?;
    let ffmpeg = support::find_tool("ffmpeg")?;
    let name = format!("audio-{audio_codec}-{}", spec.file_name());
    let target = support::media_dir().join(&name);
    if target.is_file() {
        return Some(target);
    }
    let temp = target.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    let mut command = std::process::Command::new(ffmpeg);
    command
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(&video)
        .args(["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000"])
        .args(["-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy"])
        .args(["-c:a", audio_codec, "-shortest"]);
    match spec.container {
        Container::Mp4 => command.args(["-movflags", "+faststart", "-f", "mp4"]),
        Container::FragmentedMp4 => command.args([
            "-movflags",
            "+frag_keyframe+empty_moov+default_base_moof",
            "-f",
            "mp4",
        ]),
        Container::Matroska => command.args(["-f", "matroska"]),
        Container::WebM => command.args(["-f", "webm"]),
    };
    command.arg(&temp);
    if let Err(message) = support::run(command) {
        let _ = std::fs::remove_file(&temp);
        assert!(
            message.contains("Unknown encoder") || message.contains("Encoder not found"),
            "muxing audio into {name}: {message}"
        );
        support::skip(&format!("no {audio_codec} encoder"));
        return None;
    }
    std::fs::rename(&temp, &target).expect("rename");
    Some(target)
}

/// Reads and checks a stream file; `tracks` is how many tracks it has.
pub fn check_file(path: &Path, spec: &Spec, tracks: usize) {
    let mut demuxer = Demuxer::open(path).expect("open");
    let expected = match spec.container {
        Container::Mp4 | Container::FragmentedMp4 => ContainerFormat::Mp4,
        Container::Matroska => ContainerFormat::Matroska,
        Container::WebM => ContainerFormat::WebM,
    };
    assert_eq!(demuxer.format(), expected, "{}: format", spec.file_name());
    assert_eq!(demuxer.tracks().len(), tracks);
    assert_eq!(demuxer.selected(), demuxer.video_track().unwrap().id);
    let packets = read_all(&mut demuxer);
    let track = demuxer.selected_track().clone();
    check_packets(path, spec, &mut demuxer, &packets);
    check_track(path, spec, &track);
    check_seek(path, spec, &mut demuxer, &packets);
    if tracks > 1 {
        // The other tracks can be selected and read; the video track again
        // gives the same packets.
        let video = demuxer.selected();
        for other in demuxer.tracks().to_vec() {
            if other.id == video {
                continue;
            }
            assert!(!other.video && other.codec.is_none());
            demuxer.select(other.id).unwrap();
            let others = read_all(&mut demuxer);
            assert!(
                !others.is_empty(),
                "{}: the other track has packets",
                spec.file_name()
            );
            assert!(others.iter().all(|p| p.track == other.id));
        }
        demuxer.select(video).unwrap();
        assert_eq!(read_all(&mut demuxer), packets);
    }
}

/// Opens, reads and checks one test stream.
pub fn check(spec: &Spec) {
    let Some(path) = stream(spec) else { return };
    check_file(&path, spec, 1);
}

/// As [`check`], for the stream with an audio track next to the video.
pub fn check_with_audio(spec: &Spec, audio_codec: &str) {
    let Some(path) = stream_with_audio(spec, audio_codec) else {
        return;
    };
    check_file(&path, spec, 2);
}
