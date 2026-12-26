// HyperTK, no upstream counterpart: what a video file holds, without the
// GPU; the summary text follows mpvbackground's `VideoInfo::describe` (MIT,
// crates/common/src/probe.rs). Owner: video-player.
//! Probing: the stream's format, colour and HDR metadata from the
//! container and the bitstream, for the player (before it decodes) and
//! for settings pages (which grey out HDR controls for SDR videos).
//!
//! [`probe`] opens the file with the demuxer, takes the video track,
//! parses its configuration record and the parameter sets or sequence
//! header in it (or in the first packet when the record has none), the
//! first packet's SEI messages or metadata OBUs, and merges the
//! bitstream's colour and HDR metadata over the container's. Errors become
//! notices: a missing file [`Notice::NotFound`]; anything else
//! [`Notice::Unsupported`] with the error's text as the reason ("not a
//! video file", "the file has no video track", "VP9 is not supported" for
//! another codec id, the bitstream error). [`probe_with`] also checks
//! the format against a device's capabilities.
//!
//! An AV1 stream's size (the visible size and the format's coded size) is
//! the first frame's `UpscaledWidth` × `FrameHeight`, as the decoder sizes
//! its session: the sequence header's `max_frame_width/height` is only an
//! upper bound (AV1 5.5.1, 5.9.5; SVT-AV1 with switch frames writes
//! 16384 × 8704 for a 320 × 176 video). The maximum stands only when the
//! first packet has no frame header.

use std::path::Path;
use std::time::Duration;

use crate::bitstream::{self, av1, h264, h265};
use crate::container::Demuxer;
use crate::decode::DecodeCapabilities;
use crate::error::{BitstreamError, ContainerError};
use crate::player::Notice;
use crate::types::{
    Codec, ColorInfo, ColorPrimaries, ContainerFormat, HdrMetadata, Packet, StreamFormat,
    TrackInfo, TransferCharacteristics,
};

/// What a probe found out about a file's video track.
#[derive(Clone, PartialEq, Debug)]
pub struct StreamInfo {
    /// The container.
    pub container: ContainerFormat,
    /// The container's codec id (`avc1`, `V_AV1`, ...).
    pub codec_id: String,
    /// Codec, profile, level, bit depth, chroma, coded size, interlacing.
    pub format: StreamFormat,
    /// The visible width (after cropping).
    pub width: u32,
    /// The visible height.
    pub height: u32,
    /// Sample aspect ratio: the container's (`TrackInfo::sample_aspect`)
    /// over the H.264/H.265 VUI's (1:1 when neither says).
    pub sample_aspect: (u32, u32),
    /// Frames per second: from the VUI timing or the track's default frame
    /// duration, when known.
    pub frame_rate: Option<f64>,
    /// The track's duration, when known.
    pub duration: Option<Duration>,
    /// The colour description (bitstream over container).
    pub color: ColorInfo,
    /// The HDR metadata (bitstream over container).
    pub hdr: HdrMetadata,
}

impl StreamInfo {
    /// PQ or HLG.
    pub fn is_hdr(&self) -> bool {
        self.color.is_hdr()
    }

    /// A one-line summary, e.g. "HDR (PQ, BT.2020), 3840×2160, peak 1000
    /// nits, H.265 Main 10" or "SDR (BT.709, BT.709), 1920×1080, H.264
    /// High".
    pub fn describe(&self) -> String {
        let kind = if self.is_hdr() { "HDR" } else { "SDR" };
        let mut text = format!(
            "{kind} ({}, {}), {}×{}",
            transfer_name(self.color.transfer),
            primaries_name(self.color.primaries),
            self.width,
            self.height
        );
        if self.is_hdr()
            && let Some(peak) = self.hdr.peak_luminance()
        {
            text.push_str(&format!(", peak {peak:.0} nits"));
        }
        text.push_str(&format!(
            ", {} {}",
            self.format.codec.name(),
            profile_name(self.format.codec, self.format.profile)
        ));
        text
    }
}

/// The transfer's name in summaries.
fn transfer_name(transfer: TransferCharacteristics) -> String {
    use TransferCharacteristics as T;
    match transfer {
        T::Bt709 => "BT.709".into(),
        T::Unspecified => "unknown".into(),
        T::Gamma22 => "gamma 2.2".into(),
        T::Gamma28 => "gamma 2.8".into(),
        T::Smpte170M => "BT.601".into(),
        T::Smpte240M => "SMPTE 240M".into(),
        T::Linear => "linear".into(),
        T::Log100 | T::Log316 => "log".into(),
        T::Iec61966_2_4 => "xvYCC".into(),
        T::Bt1361 => "BT.1361".into(),
        T::Srgb => "sRGB".into(),
        T::Bt2020Ten | T::Bt2020Twelve => "BT.2020".into(),
        T::Pq => "PQ".into(),
        T::Smpte428 => "SMPTE 428".into(),
        T::Hlg => "HLG".into(),
        T::Other(value) => format!("transfer {value}"),
    }
}

/// The primaries' name in summaries.
fn primaries_name(primaries: ColorPrimaries) -> String {
    use ColorPrimaries as P;
    match primaries {
        P::Bt709 => "BT.709".into(),
        P::Unspecified => "unknown".into(),
        P::Bt470M => "BT.470 M".into(),
        P::Bt470Bg => "BT.601 625".into(),
        P::Smpte170M => "BT.601 525".into(),
        P::Smpte240M => "SMPTE 240M".into(),
        P::Film => "film".into(),
        P::Bt2020 => "BT.2020".into(),
        P::Smpte428 => "CIE XYZ".into(),
        P::Smpte431 => "DCI-P3".into(),
        P::Smpte432 => "Display P3".into(),
        P::Ebu3213 => "EBU 3213".into(),
        P::Other(value) => format!("primaries {value}"),
    }
}

/// The profile's name as the notices of `DecodeCapabilities::check` name
/// it.
pub(crate) fn profile_name(codec: Codec, profile: u8) -> String {
    let name = match (codec, profile) {
        (Codec::H264, 66) => "Baseline",
        (Codec::H264, 77) => "Main",
        (Codec::H264, 88) => "Extended",
        (Codec::H264, 100) => "High",
        (Codec::H264, 110) => "High 10",
        (Codec::H264, 122) => "High 4:2:2",
        (Codec::H264, 244) => "High 4:4:4",
        (Codec::H265, 1) => "Main",
        (Codec::H265, 2) => "Main 10",
        (Codec::H265, 3) => "Main Still Picture",
        (Codec::H265, 4) => "Range Extensions",
        (Codec::Av1, 0) => "Main",
        (Codec::Av1, 1) => "High",
        (Codec::Av1, 2) => "Professional",
        _ => return format!("profile {profile}"),
    };
    name.to_owned()
}

/// The name of a codec the crate does not decode, from the container's
/// codec id.
fn foreign_codec_name(codec_id: &str) -> String {
    let name = match codec_id {
        "vp09" | "V_VP9" => "VP9",
        "vp08" | "V_VP8" => "VP8",
        "mp4v" | "V_MPEG4/ISO/ASP" | "V_MPEG4/ISO/SP" | "V_MPEG4/ISO/AP" => "MPEG-4 Part 2",
        "V_MPEG2" | "V_MPEG1" => "MPEG-1/2 video",
        "vvc1" | "vvi1" | "V_MPEGI/ISO/VVC" => "H.266",
        "V_THEORA" => "Theora",
        "apch" | "apcn" | "apcs" | "apco" | "ap4h" | "V_PRORES" => "ProRes",
        "encv" => "an encrypted video track",
        "" => "an unknown codec",
        other => return format!("the codec {other}"),
    };
    name.to_owned()
}

/// The notice reason of a container error.
fn container_reason(error: &ContainerError) -> String {
    error.to_string()
}

/// Probes `path` (module docs). Blocking file I/O, no GPU.
pub fn probe(path: &Path) -> Result<StreamInfo, Notice> {
    if !path.is_file() {
        return Err(Notice::NotFound(path.to_owned()));
    }
    let unsupported = |reason: String| Notice::Unsupported {
        path: path.to_owned(),
        reason,
    };
    let mut demuxer = match Demuxer::open(path) {
        Ok(demuxer) => demuxer,
        Err(ContainerError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(Notice::NotFound(path.to_owned()));
        }
        Err(e) => return Err(unsupported(container_reason(&e))),
    };
    let track = demuxer.selected_track().clone();
    let Some(codec) = track.codec else {
        return Err(unsupported(format!(
            "{} is not supported",
            foreign_codec_name(&track.codec_id)
        )));
    };
    // The first packet: parameter sets when the record has none, and the
    // HDR SEI messages / metadata OBUs.
    let first = match demuxer.next_packet() {
        Ok(packet) => packet,
        Err(e) => return Err(unsupported(container_reason(&e))),
    };
    let stream = match codec {
        Codec::H264 => probe_h264(&track, first.as_ref()),
        Codec::H265 => probe_h265(&track, first.as_ref()),
        Codec::Av1 => probe_av1(&track, first.as_ref()),
    }
    .map_err(|e| unsupported(e.to_string()))?;

    let frame_rate = stream.frame_rate.or_else(|| {
        let ticks = track.default_frame_duration.filter(|&d| d > 0)?;
        let seconds = track.time_base.to_nanos(ticks) as f64 / 1e9;
        (seconds > 0.0).then(|| 1.0 / seconds)
    });
    let duration = demuxer
        .duration()
        .or(track.duration)
        .and_then(|ticks| track.time_base.to_duration(ticks));
    let container_color = track.color.unwrap_or(ColorInfo::UNSPECIFIED);
    Ok(StreamInfo {
        container: demuxer.format(),
        codec_id: track.codec_id.clone(),
        format: stream.format,
        width: stream.width,
        height: stream.height,
        sample_aspect: track
            .sample_aspect
            .or(stream.sample_aspect)
            .unwrap_or((1, 1)),
        frame_rate,
        duration,
        color: match stream.color {
            Some(color) => color.or(container_color),
            None => container_color,
        },
        hdr: stream.hdr.or(track.hdr),
    })
}

/// [`probe`], then `capabilities.check(&info.format)`: a format the device
/// cannot decode is [`Notice::Unsupported`] with the check's reason.
pub fn probe_with(path: &Path, capabilities: &DecodeCapabilities) -> Result<StreamInfo, Notice> {
    let info = probe(path)?;
    match capabilities.check(&info.format) {
        Ok(_) => Ok(info),
        Err(reason) => Err(Notice::Unsupported {
            path: path.to_owned(),
            reason,
        }),
    }
}

/// What the bitstream says.
struct BitstreamInfo {
    format: StreamFormat,
    width: u32,
    height: u32,
    sample_aspect: Option<(u32, u32)>,
    frame_rate: Option<f64>,
    /// `None` when the bitstream has no colour description of its own (the
    /// container's then stands, range and siting included).
    color: Option<ColorInfo>,
    hdr: HdrMetadata,
}

/// A sample aspect ratio without zero terms.
fn aspect(sar: Option<(u16, u16)>) -> Option<(u32, u32)> {
    sar.filter(|&(w, h)| w > 0 && h > 0)
        .map(|(w, h)| (u32::from(w), u32::from(h)))
}

fn probe_h264(track: &TrackInfo, first: Option<&Packet>) -> Result<BitstreamInfo, BitstreamError> {
    let mut sets = h264::ParameterSets::new();
    let mut length_size = 4;
    if !track.codec_config.is_empty() {
        let config = h264::AvcConfig::parse(&track.codec_config)?;
        length_size = config.length_size;
        for nal in config.sps.iter().chain(config.pps.iter()) {
            sets.parse_nal(nal, None)?;
        }
    }
    let mut sei = Vec::new();
    if let Some(packet) = first {
        for nal in bitstream::length_prefixed(&packet.data, length_size) {
            let Ok(nal) = nal else { break };
            // Slices before the parameter sets fail; the sets decide.
            if let Ok(h264::Unit::Sei(messages)) = sets.parse_nal(nal, None) {
                sei.extend(messages);
            }
        }
    }
    let sps = sets
        .all_sps()
        .into_iter()
        .next()
        .cloned()
        .ok_or(BitstreamError::MissingParameterSet { kind: "SPS", id: 0 })?;
    let (_, _, width, height) = sps.visible_rect();
    let vui = sps.vui;
    let frame_rate = vui.and_then(|v| v.timing).and_then(|(units, scale, _)| {
        (units > 0 && scale > 0).then(|| f64::from(scale) / (2.0 * f64::from(units)))
    });
    Ok(BitstreamInfo {
        format: sps.format(),
        width,
        height,
        sample_aspect: aspect(vui.and_then(|v| v.sample_aspect_ratio)),
        frame_rate,
        color: vui.is_some().then(|| sps.color()),
        hdr: h264::sei_hdr_metadata(&sei),
    })
}

fn probe_h265(track: &TrackInfo, first: Option<&Packet>) -> Result<BitstreamInfo, BitstreamError> {
    let mut sets = h265::ParameterSets::new();
    let mut length_size = 4;
    let mut sei = Vec::new();
    if !track.codec_config.is_empty() {
        let config = h265::HevcConfig::parse(&track.codec_config)?;
        length_size = config.length_size;
        for array in &config.arrays {
            for nal in &array.nal_units {
                if let Ok(h265::Unit::Sei(messages)) = sets.parse_nal(nal, None) {
                    sei.extend(messages);
                }
            }
        }
    }
    if let Some(packet) = first {
        for nal in bitstream::length_prefixed(&packet.data, length_size) {
            let Ok(nal) = nal else { break };
            if let Ok(h265::Unit::Sei(messages)) = sets.parse_nal(nal, None) {
                sei.extend(messages);
            }
        }
    }
    let sps = sets
        .all_sps()
        .into_iter()
        .next()
        .cloned()
        .ok_or(BitstreamError::MissingParameterSet { kind: "SPS", id: 0 })?;
    let (_, _, width, height) = sps.visible_rect();
    let vui = sps.vui;
    let frame_rate = vui.and_then(|v| v.timing).and_then(|(units, scale)| {
        (units > 0 && scale > 0).then(|| f64::from(scale) / f64::from(units))
    });
    Ok(BitstreamInfo {
        format: sps.format(),
        width,
        height,
        sample_aspect: aspect(vui.and_then(|v| v.sample_aspect_ratio)),
        frame_rate,
        color: vui.is_some().then(|| sps.color()),
        hdr: h265::sei_hdr_metadata(&sei),
    })
}

fn probe_av1(track: &TrackInfo, first: Option<&Packet>) -> Result<BitstreamInfo, BitstreamError> {
    let mut parser = av1::Parser::new();
    if !track.codec_config.is_empty() {
        let config = av1::Av1Config::parse(&track.codec_config)?;
        if !config.config_obus.is_empty() {
            parser.parse_config_obus(&config.config_obus)?;
        }
    }
    let mut metadata = Vec::new();
    // The first frame's size: `max_frame_width/height` of the sequence
    // header is only an upper bound (AV1 5.5.1, 5.9.5), frames with
    // `frame_size_override_flag` code their own.
    let mut frame_size = None;
    if let Some(packet) = first {
        match parser.parse_temporal_unit(&packet.data, None) {
            Ok(unit) => {
                metadata = unit.metadata;
                frame_size = unit
                    .frames
                    .first()
                    .map(|frame| (frame.header.upscaled_width, frame.header.frame_height));
            }
            // The sequence header may still have been taken from the packet.
            Err(e) if parser.sequence_header().is_none() => return Err(e),
            Err(_) => {}
        }
    }
    let sequence =
        parser
            .sequence_header()
            .cloned()
            .ok_or(BitstreamError::MissingParameterSet {
                kind: "sequence header",
                id: 0,
            })?;
    let (width, height) = frame_size
        .filter(|&(w, h)| w > 0 && h > 0)
        .unwrap_or((sequence.max_frame_width, sequence.max_frame_height));
    let format = StreamFormat {
        coded_width: width,
        coded_height: height,
        ..sequence.format()
    };
    Ok(BitstreamInfo {
        format,
        width,
        height,
        sample_aspect: None,
        frame_rate: None,
        color: Some(sequence.color),
        hdr: av1::metadata_hdr(&metadata),
    })
}
