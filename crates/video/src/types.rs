// HyperTK, no upstream counterpart.
//! The data types every part of the crate shares: codecs, tracks and
//! packets, time bases, colour descriptions (ITU-T H.273 code points), HDR
//! metadata, and the [`Std`] borrow of Vulkan Video's std structures.
//!
//! Final in the contract phase (architect-owned, docs/api/hypertk-video.md
//! section 3): plain data with trivial methods, so that the demuxers, the
//! parsers, the decoders and the player agree without depending on each
//! other's stubs.

use std::fmt;
use std::marker::PhantomData;
use std::ops::Deref;
use std::time::Duration;

/// A video codec the crate decodes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Codec {
    /// ITU-T H.264 / ISO/IEC 14496-10 (AVC).
    H264,
    /// ITU-T H.265 / ISO/IEC 23008-2 (HEVC).
    H265,
    /// AV1 (AOMedia Video 1).
    Av1,
}

impl Codec {
    /// The name the notices use: "H.264", "H.265", "AV1".
    pub fn name(self) -> &'static str {
        match self {
            Codec::H264 => "H.264",
            Codec::H265 => "H.265",
            Codec::Av1 => "AV1",
        }
    }
}

impl fmt::Display for Codec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The container a file uses.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ContainerFormat {
    /// ISO base media file format (MP4, MOV-compatible brands), plain or
    /// fragmented.
    Mp4,
    /// Matroska (EBML DocType `matroska`).
    Matroska,
    /// WebM (EBML DocType `webm`).
    WebM,
}

/// Seconds per tick as a fraction: a tick lasts `num / den` seconds (MP4:
/// `1 / timescale`; Matroska: `TimestampScale / 1e9`, normally `1 / 1000`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct TimeBase {
    /// Numerator (non-zero).
    pub num: u32,
    /// Denominator (non-zero).
    pub den: u32,
}

impl TimeBase {
    /// `num / den` seconds per tick.
    pub const fn new(num: u32, den: u32) -> TimeBase {
        TimeBase { num, den }
    }

    /// `ticks` in nanoseconds, rounded towards negative infinity; saturates
    /// at the `i64` range. A zero denominator gives 0.
    pub fn to_nanos(self, ticks: i64) -> i64 {
        if self.den == 0 {
            return 0;
        }
        let n = i128::from(ticks) * i128::from(self.num) * 1_000_000_000;
        let d = i128::from(self.den);
        let q = n.div_euclid(d);
        q.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    }

    /// `ticks` as a duration; `None` when negative.
    pub fn to_duration(self, ticks: i64) -> Option<Duration> {
        let nanos = self.to_nanos(ticks);
        u64::try_from(nanos).ok().map(Duration::from_nanos)
    }

    /// The tick that contains `nanos` (rounded towards negative infinity);
    /// saturates at the `i64` range. A zero numerator gives 0.
    pub fn from_nanos(self, nanos: i64) -> i64 {
        if self.num == 0 {
            return 0;
        }
        let n = i128::from(nanos) * i128::from(self.den);
        let d = i128::from(self.num) * 1_000_000_000;
        n.div_euclid(d)
            .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    }
}

/// The chroma subsampling of a stream.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ChromaFormat {
    /// Luma only (H.264/H.265 `chroma_format_idc` 0, AV1 `mono_chrome`).
    Monochrome,
    /// 4:2:0, the only one the decoders output.
    Yuv420,
    /// 4:2:2.
    Yuv422,
    /// 4:4:4.
    Yuv444,
}

/// What a decoder needs to know before it opens a stream: the codec, the
/// profile, the bit depth, the chroma format and the size. Filled from the
/// codec configuration (avcC/hvcC/av1C or the first parameter sets) and
/// checked against `decode::DecodeCapabilities::check`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct StreamFormat {
    /// The codec.
    pub codec: Codec,
    /// H.264 `profile_idc` (66, 77, 100, 110, ...), H.265
    /// `general_profile_idc` (1 Main, 2 Main 10, ...), AV1 `seq_profile` (0
    /// Main, 1 High, 2 Professional).
    pub profile: u8,
    /// H.264 `level_idc`, H.265 `general_level_idc`, AV1
    /// `seq_level_idx[0]`.
    pub level: u8,
    /// Luma bit depth (8, 10, 12).
    pub bit_depth: u8,
    /// Chroma subsampling.
    pub chroma_format: ChromaFormat,
    /// Coded width in luma samples (before cropping).
    pub coded_width: u32,
    /// Coded height in luma samples (before cropping).
    pub coded_height: u32,
    /// Field-coded H.264 (`frame_mbs_only_flag` = 0) or H.265 field
    /// indication; the decoders support progressive streams only.
    pub interlaced: bool,
}

/// One track of a container.
#[derive(Clone, PartialEq, Debug)]
pub struct TrackInfo {
    /// MP4 `track_ID`, Matroska `TrackNumber`.
    pub id: u64,
    /// Whether it is a video track (MP4 handler `vide`, Matroska
    /// `TrackType` 1).
    pub video: bool,
    /// The codec, when it is one of the three the crate decodes.
    pub codec: Option<Codec>,
    /// The container's own codec name: the MP4 sample entry type (`avc1`,
    /// `avc3`, `hvc1`, `hev1`, `av01`, `vp09`, `encv`, ...) or the Matroska
    /// `CodecID` (`V_MPEG4/ISO/AVC`, `V_MPEGH/ISO/HEVC`, `V_AV1`, `V_VP9`,
    /// ...). Notices name it when `codec` is `None`.
    pub codec_id: String,
    /// The codec configuration record exactly as stored, without box or
    /// element header: the payload of `avcC` (AVCDecoderConfigurationRecord),
    /// `hvcC` (HEVCDecoderConfigurationRecord) or `av1C`
    /// (AV1CodecConfigurationRecord), or Matroska's `CodecPrivate` (the same
    /// records for the three codec IDs). Empty when there is none.
    pub codec_config: Vec<u8>,
    /// Width from the sample entry / `PixelWidth` (0 when unknown).
    pub width: u32,
    /// Height from the sample entry / `PixelHeight` (0 when unknown).
    pub height: u32,
    /// The time base of the packets' timestamps.
    pub time_base: TimeBase,
    /// The track's presentation duration in ticks, when the container says
    /// (MP4: the sum of the sample durations of `stts`, the loop period:
    /// the edit's `media_time` shifts start and end alike; Matroska:
    /// `Duration` converted to ticks, rounded down).
    pub duration: Option<i64>,
    /// The number of samples, when the container says (MP4 `stsz`, plus the
    /// fragments' `trun` counts once read).
    pub frame_count: Option<u64>,
    /// The nominal frame duration in ticks (Matroska `DefaultDuration`; MP4:
    /// the most common `stts` delta), when known.
    pub default_frame_duration: Option<i64>,
    /// The container's colour description (MP4 `colr` of type `nclx`,
    /// Matroska `Colour`), when it has one. Bitstream values win
    /// ([`ColorInfo::or`]).
    pub color: Option<ColorInfo>,
    /// The container's HDR metadata (MP4 `mdcv`/`clli`, Matroska
    /// `MasteringMetadata`, `MaxCLL`, `MaxFALL`).
    pub hdr: HdrMetadata,
    /// The container's sample aspect ratio, reduced (MP4 `pasp`:
    /// `hSpacing:vSpacing`; Matroska: `DisplayWidth` × the cropped height
    /// over `DisplayHeight` × the cropped width, for `DisplayUnit` 0 to 3),
    /// when it states a valid one. It wins over the bitstream's (H.264 and
    /// H.265 VUI): a container setting overrides the coded value, as
    /// FFmpeg's documented `av_guess_sample_aspect_ratio` decides, and AV1
    /// has no other source.
    pub sample_aspect: Option<(u32, u32)>,
}

/// One coded frame of a track: an H.264/H.265 access unit (length-prefixed
/// NAL units, the length size from the configuration record) or an AV1
/// temporal unit (low-overhead OBUs), in decode order.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Packet {
    /// The track it belongs to ([`TrackInfo::id`]).
    pub track: u64,
    /// The sample's bytes as stored (Matroska header stripping undone).
    pub data: Vec<u8>,
    /// Presentation timestamp in ticks of `time_base` (MP4: decode time +
    /// composition offset − the edit's `media_time`, as ffprobe shows it).
    pub pts: i64,
    /// Decode timestamp in ticks; `None` where the container stores none
    /// (Matroska).
    pub dts: Option<i64>,
    /// Duration in ticks, when known.
    pub duration: Option<i64>,
    /// The time base of `pts`, `dts` and `duration`.
    pub time_base: TimeBase,
    /// A sync sample (MP4 `stss` or no `stss`, `trun` sample flags; Matroska
    /// SimpleBlock keyframe flag, or a BlockGroup without `ReferenceBlock`).
    pub keyframe: bool,
    /// The byte offset of the sample's data in the file (ffprobe's `pos`).
    pub pos: u64,
}

impl Packet {
    /// The presentation time in nanoseconds.
    pub fn pts_nanos(&self) -> i64 {
        self.time_base.to_nanos(self.pts)
    }
}

/// `colour_primaries` (ITU-T H.273 table 2).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ColorPrimaries {
    /// 1: BT.709, sRGB.
    Bt709,
    /// 2.
    Unspecified,
    /// 4: BT.470 System M.
    Bt470M,
    /// 5: BT.470 System B, G; BT.601 625.
    Bt470Bg,
    /// 6: SMPTE 170M; BT.601 525.
    Smpte170M,
    /// 7.
    Smpte240M,
    /// 8: generic film.
    Film,
    /// 9: BT.2020, BT.2100.
    Bt2020,
    /// 10: SMPTE ST 428-1 (CIE XYZ).
    Smpte428,
    /// 11: SMPTE RP 431-2 (DCI-P3).
    Smpte431,
    /// 12: SMPTE EG 432-1 (Display P3).
    Smpte432,
    /// 22: EBU Tech 3213-E.
    Ebu3213,
    /// Any other value.
    Other(u8),
}

impl ColorPrimaries {
    /// From the H.273 code point.
    pub fn from_h273(value: u8) -> ColorPrimaries {
        match value {
            1 => ColorPrimaries::Bt709,
            2 => ColorPrimaries::Unspecified,
            4 => ColorPrimaries::Bt470M,
            5 => ColorPrimaries::Bt470Bg,
            6 => ColorPrimaries::Smpte170M,
            7 => ColorPrimaries::Smpte240M,
            8 => ColorPrimaries::Film,
            9 => ColorPrimaries::Bt2020,
            10 => ColorPrimaries::Smpte428,
            11 => ColorPrimaries::Smpte431,
            12 => ColorPrimaries::Smpte432,
            22 => ColorPrimaries::Ebu3213,
            other => ColorPrimaries::Other(other),
        }
    }

    /// The H.273 code point.
    pub fn to_h273(self) -> u8 {
        match self {
            ColorPrimaries::Bt709 => 1,
            ColorPrimaries::Unspecified => 2,
            ColorPrimaries::Bt470M => 4,
            ColorPrimaries::Bt470Bg => 5,
            ColorPrimaries::Smpte170M => 6,
            ColorPrimaries::Smpte240M => 7,
            ColorPrimaries::Film => 8,
            ColorPrimaries::Bt2020 => 9,
            ColorPrimaries::Smpte428 => 10,
            ColorPrimaries::Smpte431 => 11,
            ColorPrimaries::Smpte432 => 12,
            ColorPrimaries::Ebu3213 => 22,
            ColorPrimaries::Other(other) => other,
        }
    }
}

/// `transfer_characteristics` (ITU-T H.273 table 3).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TransferCharacteristics {
    /// 1: BT.709.
    Bt709,
    /// 2.
    Unspecified,
    /// 4: assumed display gamma 2.2 (BT.470 M).
    Gamma22,
    /// 5: assumed display gamma 2.8 (BT.470 B, G).
    Gamma28,
    /// 6: SMPTE 170M, BT.601.
    Smpte170M,
    /// 7.
    Smpte240M,
    /// 8: linear.
    Linear,
    /// 9: logarithmic, 100:1.
    Log100,
    /// 10: logarithmic, 316.22777:1.
    Log316,
    /// 11: IEC 61966-2-4 (xvYCC).
    Iec61966_2_4,
    /// 12: BT.1361 extended gamut.
    Bt1361,
    /// 13: IEC 61966-2-1 (sRGB).
    Srgb,
    /// 14: BT.2020 10-bit (the BT.709 curve).
    Bt2020Ten,
    /// 15: BT.2020 12-bit (the BT.709 curve).
    Bt2020Twelve,
    /// 16: SMPTE ST 2084 (PQ), BT.2100.
    Pq,
    /// 17: SMPTE ST 428-1.
    Smpte428,
    /// 18: ARIB STD-B67 (HLG), BT.2100.
    Hlg,
    /// Any other value.
    Other(u8),
}

impl TransferCharacteristics {
    /// From the H.273 code point.
    pub fn from_h273(value: u8) -> TransferCharacteristics {
        use TransferCharacteristics as T;
        match value {
            1 => T::Bt709,
            2 => T::Unspecified,
            4 => T::Gamma22,
            5 => T::Gamma28,
            6 => T::Smpte170M,
            7 => T::Smpte240M,
            8 => T::Linear,
            9 => T::Log100,
            10 => T::Log316,
            11 => T::Iec61966_2_4,
            12 => T::Bt1361,
            13 => T::Srgb,
            14 => T::Bt2020Ten,
            15 => T::Bt2020Twelve,
            16 => T::Pq,
            17 => T::Smpte428,
            18 => T::Hlg,
            other => T::Other(other),
        }
    }

    /// The H.273 code point.
    pub fn to_h273(self) -> u8 {
        use TransferCharacteristics as T;
        match self {
            T::Bt709 => 1,
            T::Unspecified => 2,
            T::Gamma22 => 4,
            T::Gamma28 => 5,
            T::Smpte170M => 6,
            T::Smpte240M => 7,
            T::Linear => 8,
            T::Log100 => 9,
            T::Log316 => 10,
            T::Iec61966_2_4 => 11,
            T::Bt1361 => 12,
            T::Srgb => 13,
            T::Bt2020Ten => 14,
            T::Bt2020Twelve => 15,
            T::Pq => 16,
            T::Smpte428 => 17,
            T::Hlg => 18,
            T::Other(other) => other,
        }
    }

    /// PQ or HLG.
    pub fn is_hdr(self) -> bool {
        matches!(
            self,
            TransferCharacteristics::Pq | TransferCharacteristics::Hlg
        )
    }
}

/// `matrix_coefficients` (ITU-T H.273 table 4).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum MatrixCoefficients {
    /// 0: identity (GBR).
    Identity,
    /// 1: BT.709.
    Bt709,
    /// 2.
    Unspecified,
    /// 4: US FCC 73.682.
    Fcc,
    /// 5: BT.470 B, G; BT.601 625.
    Bt470Bg,
    /// 6: SMPTE 170M; BT.601 525.
    Smpte170M,
    /// 7.
    Smpte240M,
    /// 8: YCgCo.
    YCgCo,
    /// 9: BT.2020 non-constant luminance.
    Bt2020Ncl,
    /// 10: BT.2020 constant luminance.
    Bt2020Cl,
    /// 11: SMPTE ST 2085.
    Smpte2085,
    /// 12: chromaticity-derived non-constant luminance.
    ChromaDerivedNcl,
    /// 13: chromaticity-derived constant luminance.
    ChromaDerivedCl,
    /// 14: ICtCp.
    ICtCp,
    /// Any other value.
    Other(u8),
}

impl MatrixCoefficients {
    /// From the H.273 code point.
    pub fn from_h273(value: u8) -> MatrixCoefficients {
        use MatrixCoefficients as M;
        match value {
            0 => M::Identity,
            1 => M::Bt709,
            2 => M::Unspecified,
            4 => M::Fcc,
            5 => M::Bt470Bg,
            6 => M::Smpte170M,
            7 => M::Smpte240M,
            8 => M::YCgCo,
            9 => M::Bt2020Ncl,
            10 => M::Bt2020Cl,
            11 => M::Smpte2085,
            12 => M::ChromaDerivedNcl,
            13 => M::ChromaDerivedCl,
            14 => M::ICtCp,
            other => M::Other(other),
        }
    }

    /// The H.273 code point.
    pub fn to_h273(self) -> u8 {
        use MatrixCoefficients as M;
        match self {
            M::Identity => 0,
            M::Bt709 => 1,
            M::Unspecified => 2,
            M::Fcc => 4,
            M::Bt470Bg => 5,
            M::Smpte170M => 6,
            M::Smpte240M => 7,
            M::YCgCo => 8,
            M::Bt2020Ncl => 9,
            M::Bt2020Cl => 10,
            M::Smpte2085 => 11,
            M::ChromaDerivedNcl => 12,
            M::ChromaDerivedCl => 13,
            M::ICtCp => 14,
            M::Other(other) => other,
        }
    }
}

/// Where chroma samples sit relative to luma (H.264/H.265
/// `chroma_sample_loc_type` 0 to 5, AV1 `chroma_sample_position`, Matroska
/// `ChromaSitingHorz`/`ChromaSitingVert`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum ChromaLocation {
    /// Type 0: horizontally co-sited with the left luma sample, vertically
    /// between rows (MPEG-2, H.264/H.265's default; AV1
    /// `CSP_VERTICAL`).
    #[default]
    Left,
    /// Type 1: centred (MPEG-1, JPEG).
    Center,
    /// Type 2: co-sited with the top-left luma sample (BT.2020; AV1
    /// `CSP_COLOCATED`).
    TopLeft,
    /// Type 3.
    Top,
    /// Type 4.
    BottomLeft,
    /// Type 5.
    Bottom,
}

impl ChromaLocation {
    /// From H.264/H.265 `chroma_sample_loc_type` (`None` above 5).
    pub fn from_sample_loc_type(value: u32) -> Option<ChromaLocation> {
        Some(match value {
            0 => ChromaLocation::Left,
            1 => ChromaLocation::Center,
            2 => ChromaLocation::TopLeft,
            3 => ChromaLocation::Top,
            4 => ChromaLocation::BottomLeft,
            5 => ChromaLocation::Bottom,
            _ => return None,
        })
    }
}

/// A stream's colour description.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ColorInfo {
    /// Primaries.
    pub primaries: ColorPrimaries,
    /// Transfer characteristics.
    pub transfer: TransferCharacteristics,
    /// Matrix coefficients.
    pub matrix: MatrixCoefficients,
    /// Full range (`video_full_range_flag`, AV1 `color_range`, MP4 `nclx`
    /// `full_range_flag`, Matroska `Range` 2); limited ("studio") otherwise.
    pub full_range: bool,
    /// Chroma siting.
    pub chroma_location: ChromaLocation,
}

impl Default for ColorInfo {
    /// Everything unspecified, limited range, left chroma siting.
    fn default() -> ColorInfo {
        ColorInfo::UNSPECIFIED
    }
}

impl ColorInfo {
    /// Everything unspecified, limited range, left chroma siting.
    pub const UNSPECIFIED: ColorInfo = ColorInfo {
        primaries: ColorPrimaries::Unspecified,
        transfer: TransferCharacteristics::Unspecified,
        matrix: MatrixCoefficients::Unspecified,
        full_range: false,
        chroma_location: ChromaLocation::Left,
    };

    /// `self` with every unspecified primaries, transfer and matrix value
    /// taken from `fallback` (the bitstream's description over the
    /// container's). Range and chroma siting are `self`'s.
    pub fn or(self, fallback: ColorInfo) -> ColorInfo {
        ColorInfo {
            primaries: if self.primaries == ColorPrimaries::Unspecified {
                fallback.primaries
            } else {
                self.primaries
            },
            transfer: if self.transfer == TransferCharacteristics::Unspecified {
                fallback.transfer
            } else {
                self.transfer
            },
            matrix: if self.matrix == MatrixCoefficients::Unspecified {
                fallback.matrix
            } else {
                self.matrix
            },
            full_range: self.full_range,
            chroma_location: self.chroma_location,
        }
    }

    /// PQ or HLG.
    pub fn is_hdr(&self) -> bool {
        self.transfer.is_hdr()
    }
}

/// Mastering display colour volume (SMPTE ST 2086): H.264/H.265 SEI
/// payload 137, AV1 `METADATA_TYPE_HDR_MDCV`, MP4 `mdcv`, Matroska
/// `MasteringMetadata`, converted to CIE 1931 xy and cd/m².
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct MasteringDisplay {
    /// Red, green and blue primaries (x, y), in that order (H.265 SEI order
    /// is green, blue, red: producers reorder).
    pub primaries: [(f64, f64); 3],
    /// White point (x, y).
    pub white_point: (f64, f64),
    /// Maximum luminance in cd/m².
    pub max_luminance: f64,
    /// Minimum luminance in cd/m².
    pub min_luminance: f64,
}

/// Content light level (CTA-861.3): H.264/H.265 SEI payload 144, AV1
/// `METADATA_TYPE_HDR_CLL`, MP4 `clli`, Matroska `MaxCLL`/`MaxFALL`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ContentLightLevel {
    /// Maximum content light level in cd/m² (0: unknown).
    pub max_cll: u16,
    /// Maximum frame-average light level in cd/m² (0: unknown).
    pub max_fall: u16,
}

/// A stream's static HDR metadata.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct HdrMetadata {
    /// Mastering display colour volume.
    pub mastering: Option<MasteringDisplay>,
    /// Content light level.
    pub content_light: Option<ContentLightLevel>,
}

impl HdrMetadata {
    /// `self`'s fields, each taken from `fallback` where `self` has none
    /// (the bitstream's metadata over the container's).
    pub fn or(self, fallback: HdrMetadata) -> HdrMetadata {
        HdrMetadata {
            mastering: self.mastering.or(fallback.mastering),
            content_light: self.content_light.or(fallback.content_light),
        }
    }

    /// The content's peak luminance in cd/m²: MaxCLL when non-zero, else the
    /// mastering display's maximum when positive and finite (Matroska
    /// stores it as a float, which a broken file can make infinite or
    /// NaN), else `None`.
    pub fn peak_luminance(&self) -> Option<f64> {
        if let Some(cll) = self.content_light
            && cll.max_cll > 0
        {
            return Some(f64::from(cll.max_cll));
        }
        self.mastering
            .map(|m| m.max_luminance)
            .filter(|&max| max.is_finite() && max > 0.0)
    }
}

/// A Vulkan Video std structure (`ash::vk::native::StdVideo*`) whose
/// pointers point into data borrowed for `'a` (the owner that built it: a
/// parameter set or picture owner of `bitstream`). `!Send`, short-lived:
/// built right before the Vulkan call that reads it.
pub struct Std<'a, T> {
    value: T,
    _owner: PhantomData<&'a ()>,
}

impl<'a, T> Std<'a, T> {
    /// Wraps `value`.
    ///
    /// # Safety
    ///
    /// Every pointer in `value` (and in what it points to) is null or points
    /// to initialised data that stays valid and unmodified for `'a`.
    pub unsafe fn new(value: T) -> Std<'a, T> {
        Std {
            value,
            _owner: PhantomData,
        }
    }

    /// The structure.
    pub fn get(&self) -> &T {
        &self.value
    }
}

impl<T> Deref for Std<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T: fmt::Debug> fmt::Debug for Std<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.value.fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_base_conversions() {
        let mp4 = TimeBase::new(1, 12800);
        assert_eq!(mp4.to_nanos(512), 40_000_000);
        assert_eq!(mp4.to_nanos(-512), -40_000_000);
        assert_eq!(mp4.to_nanos(1), 78_125);
        assert_eq!(mp4.from_nanos(40_000_000), 512);
        assert_eq!(mp4.to_duration(-1), None);
        let ntsc = TimeBase::new(1001, 30000);
        // 1001/30000 s = 33 366 666.67 ns, rounded down.
        assert_eq!(ntsc.to_nanos(1), 33_366_666);
        assert_eq!(ntsc.to_nanos(-1), -33_366_667);
        assert_eq!(TimeBase::new(1, 0).to_nanos(5), 0);
    }

    #[test]
    fn h273_round_trips() {
        for value in 0..=255u8 {
            assert_eq!(ColorPrimaries::from_h273(value).to_h273(), value);
            assert_eq!(TransferCharacteristics::from_h273(value).to_h273(), value);
            assert_eq!(MatrixCoefficients::from_h273(value).to_h273(), value);
        }
        assert!(TransferCharacteristics::from_h273(16).is_hdr());
        assert!(TransferCharacteristics::from_h273(18).is_hdr());
        assert!(!TransferCharacteristics::from_h273(1).is_hdr());
    }

    #[test]
    fn bitstream_colour_wins_over_the_container() {
        let bitstream = ColorInfo {
            transfer: TransferCharacteristics::Pq,
            ..ColorInfo::UNSPECIFIED
        };
        let container = ColorInfo {
            primaries: ColorPrimaries::Bt2020,
            transfer: TransferCharacteristics::Bt709,
            matrix: MatrixCoefficients::Bt2020Ncl,
            full_range: true,
            chroma_location: ChromaLocation::TopLeft,
        };
        let merged = bitstream.or(container);
        assert_eq!(merged.primaries, ColorPrimaries::Bt2020);
        assert_eq!(merged.transfer, TransferCharacteristics::Pq);
        assert_eq!(merged.matrix, MatrixCoefficients::Bt2020Ncl);
        assert!(!merged.full_range);
        assert_eq!(merged.chroma_location, ChromaLocation::Left);
    }

    #[test]
    fn peak_luminance_prefers_max_cll() {
        let mastering = MasteringDisplay {
            primaries: [(0.68, 0.32), (0.265, 0.69), (0.15, 0.06)],
            white_point: (0.3127, 0.329),
            max_luminance: 1000.0,
            min_luminance: 0.0001,
        };
        let both = HdrMetadata {
            mastering: Some(mastering),
            content_light: Some(ContentLightLevel {
                max_cll: 650,
                max_fall: 200,
            }),
        };
        assert_eq!(both.peak_luminance(), Some(650.0));
        let unknown_cll = HdrMetadata {
            mastering: Some(mastering),
            content_light: Some(ContentLightLevel {
                max_cll: 0,
                max_fall: 0,
            }),
        };
        assert_eq!(unknown_cll.peak_luminance(), Some(1000.0));
        assert_eq!(HdrMetadata::default().peak_luminance(), None);
        // Non-finite mastering maxima (a Matroska float) are unknown.
        for bad in [f64::INFINITY, f64::NAN, -1.0] {
            let broken = HdrMetadata {
                mastering: Some(MasteringDisplay {
                    max_luminance: bad,
                    ..mastering
                }),
                content_light: None,
            };
            assert_eq!(broken.peak_luminance(), None, "{bad}");
        }
    }
}
