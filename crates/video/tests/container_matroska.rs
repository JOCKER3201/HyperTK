// HyperTK, no upstream counterpart: the Matroska and WebM demuxer against
// ffprobe. Owner: video-container.
//! Streams made by ffmpeg at test time (Matroska with H.264, H.265 and AV1,
//! WebM with AV1) are demuxed and compared with ffprobe's packet lists and
//! stream properties, then rewound and sought.

mod container_support;
mod support;

use container_support::{check, check_with_audio};
use support::{Container, Encoder, Hdr, Spec};

fn mkv(encoder: Encoder) -> Spec {
    Spec::new(encoder, Container::Matroska).gop(4)
}

fn webm(encoder: Encoder) -> Spec {
    Spec::new(encoder, Container::WebM).gop(4)
}

/// Anamorphic pixels: `setsar` makes ffmpeg write `DisplayWidth`,
/// `DisplayHeight` and `DisplayUnit` (the only source for AV1).
fn anamorphic(spec: Spec) -> Spec {
    spec.arg("-vf").arg("setsar=4/3")
}

fn assert_aspect(spec: &Spec, want: (u32, u32)) {
    let Some(path) = container_support::stream(spec) else {
        return;
    };
    let demuxer = hypertk_video::container::Demuxer::open(&path).expect("open");
    assert_eq!(demuxer.selected_track().sample_aspect, Some(want));
}

#[test]
fn matroska_av1_display_size() {
    let spec = anamorphic(mkv(Encoder::Aom));
    check(&spec);
    assert_aspect(&spec, (4, 3));
}

#[test]
fn webm_av1_display_size() {
    let spec = anamorphic(webm(Encoder::Aom));
    check(&spec);
    // WebM has no `DisplayUnit` 3: ffmpeg writes the display size in
    // pixels, 341 × 144 for 256 × 144 at 4:3 (256 · 4/3 rounded down), so
    // the ratio is 341:256, as ffprobe reports too.
    assert_aspect(&spec, (341, 256));
}

#[test]
fn matroska_h265_display_size() {
    let spec = anamorphic(mkv(Encoder::X265));
    check(&spec);
    assert_aspect(&spec, (4, 3));
}

#[test]
fn matroska_h264_with_reordering() {
    check(&mkv(Encoder::X264));
}

#[test]
fn matroska_h264_without_reordering() {
    check(&mkv(Encoder::X264).no_b_frames());
}

#[test]
fn matroska_h264_one_keyframe() {
    check(&Spec::new(Encoder::X264, Container::Matroska));
}

#[test]
fn matroska_h265_10_bit() {
    check(&mkv(Encoder::X265).bits(10));
}

#[test]
fn matroska_h265_hdr10() {
    check(&mkv(Encoder::X265).hdr(Hdr::Pq));
}

#[test]
fn matroska_av1_libaom() {
    check(&mkv(Encoder::Aom));
}

#[test]
fn matroska_av1_svt_hdr10() {
    check(&mkv(Encoder::SvtAv1).hdr(Hdr::Pq));
}

#[test]
fn webm_av1_libaom() {
    check(&webm(Encoder::Aom));
}

#[test]
fn webm_av1_libaom_10_bit() {
    check(&webm(Encoder::Aom).bits(10));
}

#[test]
fn webm_av1_rav1e() {
    check(&webm(Encoder::Rav1e));
}

#[test]
fn webm_av1_svt_hdr10() {
    check(&webm(Encoder::SvtAv1).hdr(Hdr::Pq));
}

#[test]
fn webm_av1_svt_hlg() {
    check(&webm(Encoder::SvtAv1).hdr(Hdr::Hlg));
}

#[test]
fn matroska_with_interleaved_audio() {
    check_with_audio(&mkv(Encoder::X264), "aac");
}

#[test]
fn webm_with_interleaved_audio() {
    check_with_audio(&webm(Encoder::Aom), "libopus");
}
