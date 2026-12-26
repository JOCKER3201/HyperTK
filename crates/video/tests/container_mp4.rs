// HyperTK, no upstream counterpart: the MP4 demuxer against ffprobe. Owner:
// video-container.
//! Streams made by ffmpeg at test time (plain and fragmented MP4; H.264,
//! H.265 and AV1 from three encoders) are demuxed and compared with
//! ffprobe's packet lists and stream properties, then rewound and sought.

mod container_support;
mod support;

use container_support::{check, check_with_audio};
use support::{Container, Encoder, Hdr, Spec};

fn mp4(encoder: Encoder) -> Spec {
    Spec::new(encoder, Container::Mp4).gop(4)
}

fn fragmented(encoder: Encoder) -> Spec {
    Spec::new(encoder, Container::FragmentedMp4).gop(4)
}

#[test]
fn mp4_h264_with_reordering() {
    check(&mp4(Encoder::X264));
}

#[test]
fn mp4_h264_without_reordering() {
    check(&mp4(Encoder::X264).no_b_frames());
}

#[test]
fn mp4_h264_one_keyframe() {
    check(&Spec::new(Encoder::X264, Container::Mp4));
}

#[test]
fn mp4_h264_10_bit() {
    check(&mp4(Encoder::X264).bits(10));
}

#[test]
fn mp4_h265() {
    check(&mp4(Encoder::X265));
}

#[test]
fn mp4_h265_10_bit_hdr10() {
    check(&mp4(Encoder::X265).hdr(Hdr::Pq));
}

#[test]
fn mp4_h265_hlg() {
    check(&mp4(Encoder::X265).hdr(Hdr::Hlg));
}

#[test]
fn mp4_av1_libaom_with_hidden_frames() {
    check(&mp4(Encoder::Aom));
}

#[test]
fn mp4_av1_libaom_10_bit() {
    check(&mp4(Encoder::Aom).bits(10));
}

#[test]
fn mp4_av1_rav1e() {
    check(&mp4(Encoder::Rav1e));
}

#[test]
fn mp4_av1_svt_hdr10() {
    check(&mp4(Encoder::SvtAv1).hdr(Hdr::Pq));
}

#[test]
fn fragmented_h264() {
    check(&fragmented(Encoder::X264));
}

#[test]
fn fragmented_h264_without_reordering() {
    check(&fragmented(Encoder::X264).no_b_frames());
}

#[test]
fn fragmented_h265_hdr10() {
    check(&fragmented(Encoder::X265).hdr(Hdr::Pq));
}

#[test]
fn fragmented_av1_libaom() {
    check(&fragmented(Encoder::Aom));
}

#[test]
fn fragmented_av1_svt_hdr10() {
    check(&fragmented(Encoder::SvtAv1).hdr(Hdr::Pq));
}

/// Anamorphic pixels: `setsar` makes ffmpeg write a `pasp` box (and, for
/// H.264, the VUI's aspect ratio); AV1 has no ratio of its own, so the
/// box is its only source.
fn anamorphic(spec: Spec) -> Spec {
    spec.arg("-vf").arg("setsar=4/3")
}

#[test]
fn mp4_av1_pasp() {
    let spec = anamorphic(mp4(Encoder::Aom));
    check(&spec);
    let Some(path) = container_support::stream(&spec) else {
        return;
    };
    let demuxer = hypertk_video::container::Demuxer::open(&path).expect("open");
    assert_eq!(demuxer.selected_track().sample_aspect, Some((4, 3)));
}

#[test]
fn mp4_h264_pasp() {
    let spec = anamorphic(mp4(Encoder::X264));
    check(&spec);
    let Some(path) = container_support::stream(&spec) else {
        return;
    };
    let demuxer = hypertk_video::container::Demuxer::open(&path).expect("open");
    assert_eq!(demuxer.selected_track().sample_aspect, Some((4, 3)));
}

#[test]
fn mp4_with_interleaved_audio() {
    check_with_audio(&mp4(Encoder::X264), "aac");
}

#[test]
fn fragmented_with_interleaved_audio() {
    check_with_audio(&fragmented(Encoder::X264), "aac");
}
