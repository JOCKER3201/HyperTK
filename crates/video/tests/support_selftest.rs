// HyperTK, no upstream counterpart: checks the shared test helpers
// (tests/support) against the system's ffmpeg. Architect-owned.

mod support;

use support::{Container, Encoder, Hdr, Spec};

#[test]
fn trace_lines_parse_into_units() {
    let text = "\
[trace_headers @ 0x1] Extradata
[trace_headers @ 0x1] 4 bytes left at end of AVCC header.
[trace_headers @ 0x1] Sequence Parameter Set
[trace_headers @ 0x1] 8           profile_idc                                          01100100 = 100
[trace_headers @ 0x1] 40          offset_for_ref_frame[0]                                    011 = -1
[trace_headers @ 0x1] 74          num_units_in_tick            00000000000000000000000000000001 = 1
[trace_headers @ 0x2] Packet: 12 bytes, pts 1024, dts 0.
";
    let units = support::parse_trace(text);
    let titles: Vec<&str> = units.iter().map(|u| u.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "Extradata",
            "Sequence Parameter Set",
            "Packet: 12 bytes, pts 1024, dts 0."
        ]
    );
    assert_eq!(units[1].get("profile_idc"), Some(100));
    assert_eq!(units[1].get("offset_for_ref_frame[0]"), Some(-1));
    assert_eq!(units[1].get("num_units_in_tick"), Some(1));
    assert!(units[0].fields.is_empty());
}

#[test]
fn file_names_are_deterministic_and_distinct() {
    let a = Spec::new(Encoder::X264, Container::Mp4);
    let b = a.clone().arg("-tune").arg("zerolatency");
    assert_eq!(a.file_name(), a.clone().file_name());
    assert_ne!(a.file_name(), b.file_name());
    assert_eq!(
        a.file_name(),
        "x264-mp4-8bit-256x144-12f-25fps-g0-reorder-sdr.mp4"
    );
    assert_eq!(
        Spec::new(Encoder::X265, Container::Matroska)
            .hdr(Hdr::Pq)
            .bit_depth,
        10
    );
}

#[test]
fn h264_mp4_packets_frames_and_trace() {
    if support::require_tools().is_none() {
        return;
    }
    let path = support::encode(&Spec::new(Encoder::X264, Container::Mp4)).expect("encode");
    let packets = support::probe_packets(&path).expect("packets");
    assert_eq!(packets.len(), 12);
    assert!(packets[0].keyframe);
    assert!(packets.iter().all(|p| p.pts.is_some() && p.dts.is_some()));
    let stream = support::probe_stream(&path).expect("stream");
    assert_eq!(stream.get("codec_name"), Some("h264"));
    assert_eq!(stream.int("width"), Some(256));
    assert!(stream.time_base().is_some());
    let frames = support::decode_raw(&path, 8).expect("decode");
    assert_eq!(frames.len(), 12);
    assert_eq!(frames[0].len(), 256 * 144 * 3 / 2);
    let trace = support::trace_headers(&path).expect("trace");
    let sps = trace
        .iter()
        .find(|u| u.title == "Sequence Parameter Set")
        .expect("an SPS");
    assert!(sps.get("profile_idc").is_some());
    assert!(trace.iter().any(|u| u.title.starts_with("Packet:")));
    assert!(trace.iter().any(|u| u.title == "Slice Header"));
}

#[test]
fn h265_matroska_10_bit_frames() {
    if support::require_tools().is_none() {
        return;
    }
    let spec = Spec::new(Encoder::X265, Container::Matroska).bits(10);
    let path = support::encode(&spec).expect("encode");
    let packets = support::probe_packets(&path).expect("packets");
    assert_eq!(packets.len(), 12);
    assert!(packets.iter().all(|p| p.dts.is_none() || p.pts.is_some()));
    let frames = support::decode_raw(&path, 10).expect("decode");
    assert_eq!(frames.len(), 12);
    assert_eq!(frames[0].len(), 256 * 144 * 3);
    let stream = support::probe_stream(&path).expect("stream");
    assert_eq!(stream.get("pix_fmt"), Some("yuv420p10le"));
}

#[test]
fn fragmented_mp4_has_a_fragment_per_keyframe() {
    if support::require_tools().is_none() {
        return;
    }
    let spec = Spec::new(Encoder::X264, Container::FragmentedMp4)
        .gop(4)
        .no_b_frames();
    let path = support::encode(&spec).expect("encode");
    let packets = support::probe_packets(&path).expect("packets");
    let keyframes: Vec<usize> = packets
        .iter()
        .enumerate()
        .filter(|(_, p)| p.keyframe)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(keyframes, [0, 4, 8]);
}

#[test]
fn av1_encoders_and_webm() {
    if support::require_tools().is_none() {
        return;
    }
    for spec in [
        Spec::new(Encoder::Aom, Container::WebM),
        Spec::new(Encoder::Rav1e, Container::Mp4).no_b_frames(),
        Spec::new(Encoder::SvtAv1, Container::Matroska).bits(10),
    ] {
        let path = support::encode(&spec).unwrap_or_else(|e| panic!("{spec:?}: {e}"));
        let frames = support::decode_raw(&path, spec.bit_depth).expect("decode");
        assert_eq!(frames.len(), 12, "{spec:?}");
        let trace = support::trace_headers(&path).expect("trace");
        assert!(
            trace.iter().any(|u| u.title == "Sequence Header"),
            "{spec:?}"
        );
        assert!(trace.iter().any(|u| u.title == "Frame Header"), "{spec:?}");
    }
    assert!(support::encode(&Spec::new(Encoder::X264, Container::WebM)).is_err());
}

#[test]
fn hdr10_metadata_reaches_bitstream_and_container() {
    if support::require_tools().is_none() {
        return;
    }
    let path =
        support::encode(&Spec::new(Encoder::X265, Container::Mp4).hdr(Hdr::Pq)).expect("encode");
    let stream = support::probe_stream(&path).expect("stream");
    assert_eq!(stream.get("color_transfer"), Some("smpte2084"));
    assert_eq!(stream.get("color_primaries"), Some("bt2020"));
    assert_eq!(stream.side_data("max_content"), Some("1000"));
    assert_eq!(stream.side_data("max_average"), Some("400"));
    let trace = support::trace_headers(&path).expect("trace");
    let cll: Vec<i64> = trace
        .iter()
        .filter_map(|u| u.get("max_content_light_level"))
        .collect();
    assert!(cll.contains(&1000), "{cll:?}");
    let luminance: Vec<i64> = trace
        .iter()
        .filter_map(|u| u.get("max_display_mastering_luminance"))
        .collect();
    assert!(luminance.contains(&10_000_000), "{luminance:?}");

    let svt = support::encode(&Spec::new(Encoder::SvtAv1, Container::Matroska).hdr(Hdr::Pq))
        .expect("encode AV1");
    let trace = support::trace_headers(&svt).expect("trace");
    let cll = trace
        .iter()
        .find(|u| u.title == "HDR CLL Metadata")
        .expect("an HDR CLL metadata OBU");
    assert_eq!(cll.get("max_cll"), Some(1000));

    let hlg = support::encode(&Spec::new(Encoder::X264, Container::Matroska).hdr(Hdr::Hlg))
        .expect("encode HLG");
    let stream = support::probe_stream(&hlg).expect("stream");
    assert_eq!(stream.get("color_transfer"), Some("arib-std-b67"));
}
