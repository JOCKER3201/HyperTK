// HyperTK, no upstream counterpart: H.264 syntax written from ITU-T H.264
// (08/2021) sections 7.3 and 7.4 (NAL units, SPS, PPS, slice header,
// dec_ref_pic_marking), annex D (SEI) and annex E (VUI), and ISO/IEC
// 14496-15 section 5.3 (AVCDecoderConfigurationRecord). Owner:
// video-bitstream.
//! H.264: NAL headers, parameter sets, slice headers, SEI, `avcC`.
//!
//! Progressive streams only are decoded (`frame_mbs_only_flag` = 1); field
//! syntax is still parsed (so that the notice can say "interlaced"). Only
//! the base layer: NAL types 14, 15 and 20 (SVC/MVC) are reported as
//! [`Unit::Other`].

use ash::vk::native::{
    StdVideoH264HrdParameters, StdVideoH264PictureParameterSet, StdVideoH264ScalingLists,
    StdVideoH264SequenceParameterSet, StdVideoH264SequenceParameterSetVui,
};
use hyperwm_vulkan::ash;

use crate::bitstream::reader::{BitReader, invalid, plain_std, zeroed};
use crate::bitstream::sei::{self, Payload};
use crate::bitstream::{Trace, unescape_rbsp};
use crate::error::BitstreamError;
use crate::types::{
    ChromaFormat, ChromaLocation, Codec, ColorInfo, ColorPrimaries, HdrMetadata,
    MatrixCoefficients, Std, StreamFormat, TransferCharacteristics,
};

plain_std!(
    StdVideoH264SequenceParameterSet,
    StdVideoH264PictureParameterSet,
    StdVideoH264ScalingLists,
    StdVideoH264SequenceParameterSetVui,
    StdVideoH264HrdParameters,
);

/// Coded slice of a non-IDR picture.
pub const NAL_SLICE: u8 = 1;
/// Coded slice data partition A.
pub const NAL_SLICE_DPA: u8 = 2;
/// Coded slice of an IDR picture.
pub const NAL_IDR: u8 = 5;
/// Supplemental enhancement information.
pub const NAL_SEI: u8 = 6;
/// Sequence parameter set.
pub const NAL_SPS: u8 = 7;
/// Picture parameter set.
pub const NAL_PPS: u8 = 8;
/// Access unit delimiter.
pub const NAL_AUD: u8 = 9;
/// End of sequence.
pub const NAL_END_OF_SEQUENCE: u8 = 10;
/// End of stream.
pub const NAL_END_OF_STREAM: u8 = 11;
/// Filler data.
pub const NAL_FILLER: u8 = 12;
/// Sequence parameter set extension.
pub const NAL_SPS_EXT: u8 = 13;

/// The one-byte NAL unit header.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct NalHeader {
    /// `nal_ref_idc` (0: not a reference).
    pub nal_ref_idc: u8,
    /// `nal_unit_type`.
    pub nal_unit_type: u8,
}

impl NalHeader {
    /// From the first byte of a NAL unit; [`BitstreamError::Invalid`] when
    /// `forbidden_zero_bit` is set, [`BitstreamError::Truncated`] for an
    /// empty unit.
    pub fn parse(nal: &[u8]) -> Result<NalHeader, BitstreamError> {
        let &first = nal.first().ok_or(BitstreamError::Truncated)?;
        if first & 0x80 != 0 {
            return Err(invalid("forbidden_zero_bit", 1));
        }
        Ok(NalHeader {
            nal_ref_idc: (first >> 5) & 3,
            nal_unit_type: first & 0x1f,
        })
    }
}

/// `avcC`: the AVCDecoderConfigurationRecord.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AvcConfig {
    /// `AVCProfileIndication`.
    pub profile_indication: u8,
    /// `profile_compatibility`.
    pub profile_compatibility: u8,
    /// `AVCLevelIndication`.
    pub level_indication: u8,
    /// `lengthSizeMinusOne` + 1: the NAL length size of the samples (1, 2
    /// or 4).
    pub length_size: u8,
    /// The sequence parameter set NAL units (header byte included).
    pub sps: Vec<Vec<u8>>,
    /// The picture parameter set NAL units (header byte included).
    pub pps: Vec<Vec<u8>>,
}

/// A cursor over a byte record.
struct Bytes<'a> {
    data: &'a [u8],
}

impl<'a> Bytes<'a> {
    fn u8(&mut self) -> Result<u8, BitstreamError> {
        let (&b, rest) = self.data.split_first().ok_or(BitstreamError::Truncated)?;
        self.data = rest;
        Ok(b)
    }

    fn u16(&mut self) -> Result<u16, BitstreamError> {
        Ok(u16::from(self.u8()?) << 8 | u16::from(self.u8()?))
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], BitstreamError> {
        if n > self.data.len() {
            return Err(BitstreamError::Truncated);
        }
        let (head, rest) = self.data.split_at(n);
        self.data = rest;
        Ok(head)
    }
}

impl AvcConfig {
    /// Parses the record (the extension for high profiles after the PPS
    /// list is ignored: the SPS says the same). A record whose bytes end
    /// early is [`BitstreamError::Truncated`]; trailing bytes are ignored
    /// (ffmpeg writes some).
    pub fn parse(record: &[u8]) -> Result<AvcConfig, BitstreamError> {
        let mut b = Bytes { data: record };
        let version = b.u8()?;
        if version != 1 {
            return Err(invalid("configurationVersion", version));
        }
        let profile_indication = b.u8()?;
        let profile_compatibility = b.u8()?;
        let level_indication = b.u8()?;
        let length_size = (b.u8()? & 3) + 1;
        if length_size == 3 {
            return Err(invalid("lengthSizeMinusOne", 2));
        }
        let sps_count = b.u8()? & 0x1f;
        let mut sps = Vec::with_capacity(usize::from(sps_count));
        for _ in 0..sps_count {
            let len = usize::from(b.u16()?);
            sps.push(b.take(len)?.to_vec());
        }
        let pps_count = b.u8()?;
        let mut pps = Vec::with_capacity(usize::from(pps_count));
        for _ in 0..pps_count {
            let len = usize::from(b.u16()?);
            pps.push(b.take(len)?.to_vec());
        }
        // The high-profile extension (chroma format, bit depths, SPS
        // extensions) repeats the SPS; whatever follows is ignored.
        Ok(AvcConfig {
            profile_indication,
            profile_compatibility,
            level_indication,
            length_size,
            sps,
            pps,
        })
    }
}

/// The VUI fields the decoders and the player use (annex E).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Vui {
    /// Sample aspect ratio (`aspect_ratio_idc` resolved through table E-1,
    /// or `sar_width`/`sar_height` for 255); `None` when absent or 0.
    pub sample_aspect_ratio: Option<(u16, u16)>,
    /// `video_full_range_flag` (0 when absent).
    pub video_full_range_flag: bool,
    /// `colour_primaries` (2 when absent).
    pub colour_primaries: u8,
    /// `transfer_characteristics` (2 when absent).
    pub transfer_characteristics: u8,
    /// `matrix_coefficients` (2 when absent).
    pub matrix_coefficients: u8,
    /// `chroma_sample_loc_type_top_field` (0 when absent).
    pub chroma_sample_loc_type_top_field: u32,
    /// `num_units_in_tick`, `time_scale`, `fixed_frame_rate_flag`.
    pub timing: Option<(u32, u32, bool)>,
    /// `max_num_reorder_frames` (bitstream restriction).
    pub max_num_reorder_frames: Option<u32>,
    /// `max_dec_frame_buffering` (bitstream restriction).
    pub max_dec_frame_buffering: Option<u32>,
}

/// Table E-1: sample aspect ratios of `aspect_ratio_idc` 1 to 16.
const SAMPLE_ASPECT_RATIOS: [(u16, u16); 16] = [
    (1, 1),
    (12, 11),
    (10, 11),
    (16, 11),
    (40, 33),
    (24, 11),
    (20, 11),
    (32, 11),
    (80, 33),
    (18, 11),
    (15, 11),
    (64, 33),
    (160, 99),
    (4, 3),
    (3, 2),
    (2, 1),
];

/// The sample aspect ratio of `aspect_ratio_idc` (H.264 and H.265 share
/// table E-1).
pub(crate) fn sample_aspect_ratio(idc: u8, sar: (u16, u16)) -> Option<(u16, u16)> {
    match idc {
        1..=16 => Some(SAMPLE_ASPECT_RATIOS[usize::from(idc) - 1]),
        255 if sar.0 != 0 && sar.1 != 0 => Some(sar),
        _ => None,
    }
}

/// `hrd_parameters()` (E.1.2).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
struct Hrd {
    cpb_cnt_minus1: u8,
    bit_rate_scale: u8,
    cpb_size_scale: u8,
    bit_rate_value_minus1: Vec<u32>,
    cpb_size_value_minus1: Vec<u32>,
    cbr_flag: Vec<bool>,
    initial_cpb_removal_delay_length_minus1: u8,
    cpb_removal_delay_length_minus1: u8,
    dpb_output_delay_length_minus1: u8,
    time_offset_length: u8,
}

/// The VUI fields only the std structure needs.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
struct VuiRest {
    aspect_ratio_info_present_flag: bool,
    aspect_ratio_idc: u8,
    sar: (u16, u16),
    overscan_info_present_flag: bool,
    overscan_appropriate_flag: bool,
    video_signal_type_present_flag: bool,
    video_format: u8,
    colour_description_present_flag: bool,
    chroma_loc_info_present_flag: bool,
    chroma_sample_loc_type_bottom_field: u32,
    bitstream_restriction_flag: bool,
    nal_hrd: Option<Hrd>,
    vcl_hrd: Option<Hrd>,
}

/// Scaling lists as coded (scan order), with the presence and
/// default-matrix masks of `StdVideoH264ScalingLists`.
#[derive(Clone, PartialEq, Eq, Debug)]
struct ScalingMatrix {
    present: u16,
    use_default: u16,
    list4x4: [[u8; 16]; 6],
    list8x8: [[u8; 64]; 6],
}

impl Default for ScalingMatrix {
    fn default() -> ScalingMatrix {
        ScalingMatrix {
            present: 0,
            use_default: 0,
            list4x4: [[16; 16]; 6],
            list8x8: [[16; 64]; 6],
        }
    }
}

/// Table 7-3: Default_4x4_Intra and Default_4x4_Inter (scan order).
const DEFAULT_4X4_INTRA: [u8; 16] = [
    6, 13, 13, 20, 20, 20, 28, 28, 28, 28, 32, 32, 32, 37, 37, 42,
];
const DEFAULT_4X4_INTER: [u8; 16] = [
    10, 14, 14, 20, 20, 20, 24, 24, 24, 24, 27, 27, 27, 30, 30, 34,
];
/// Table 7-4: Default_8x8_Intra and Default_8x8_Inter (scan order).
const DEFAULT_8X8_INTRA: [u8; 64] = [
    6, 10, 10, 13, 11, 13, 16, 16, 16, 16, 18, 18, 18, 18, 18, 23, 23, 23, 23, 23, 23, 25, 25, 25,
    25, 25, 25, 25, 27, 27, 27, 27, 27, 27, 27, 27, 29, 29, 29, 29, 29, 29, 29, 31, 31, 31, 31, 31,
    31, 33, 33, 33, 33, 33, 36, 36, 36, 36, 38, 38, 38, 40, 40, 42,
];
const DEFAULT_8X8_INTER: [u8; 64] = [
    9, 13, 13, 15, 13, 15, 17, 17, 17, 17, 19, 19, 19, 19, 19, 21, 21, 21, 21, 21, 21, 22, 22, 22,
    22, 22, 22, 22, 24, 24, 24, 24, 24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 27, 27, 27, 27, 27,
    27, 28, 28, 28, 28, 28, 30, 30, 30, 30, 32, 32, 32, 33, 33, 35,
];

impl ScalingMatrix {
    /// The default list of list `i` (0 to 11).
    fn default_list(i: usize) -> &'static [u8] {
        match i {
            0..=2 => &DEFAULT_4X4_INTRA,
            3..=5 => &DEFAULT_4X4_INTER,
            6 | 8 | 10 => &DEFAULT_8X8_INTRA,
            _ => &DEFAULT_8X8_INTER,
        }
    }

    /// List `i` as coded, when it is present.
    fn coded(&self, i: usize) -> Option<&[u8]> {
        if self.present & (1 << i) == 0 {
            return None;
        }
        if self.use_default & (1 << i) != 0 {
            return Some(Self::default_list(i));
        }
        Some(if i < 6 {
            &self.list4x4[i]
        } else {
            &self.list8x8[i - 6]
        })
    }

    fn set(&mut self, i: usize, list: &[u8]) {
        if i < 6 {
            self.list4x4[i].copy_from_slice(list);
        } else {
            self.list8x8[i - 6].copy_from_slice(list);
        }
    }

    fn get(&self, i: usize) -> &[u8] {
        if i < 6 {
            &self.list4x4[i]
        } else {
            &self.list8x8[i - 6]
        }
    }

    /// Every list resolved with the fall-back rules of table 7-2: rule A
    /// without `fallback`, rule B against `fallback` (the SPS's resolved
    /// lists). The result has every list present and explicit.
    fn resolve(&self, fallback: Option<&ScalingMatrix>) -> ScalingMatrix {
        let mut out = ScalingMatrix {
            present: 0x0fff,
            use_default: 0,
            ..ScalingMatrix::default()
        };
        for i in 0..12 {
            let list: Vec<u8> = if let Some(coded) = self.coded(i) {
                coded.to_vec()
            } else if matches!(i, 0 | 3 | 6 | 7) {
                match fallback {
                    Some(sps) => sps.get(i).to_vec(),
                    None => Self::default_list(i).to_vec(),
                }
            } else if i < 6 {
                out.get(i - 1).to_vec()
            } else {
                out.get(i - 2).to_vec()
            };
            out.set(i, &list);
        }
        out
    }

    fn to_std(&self) -> StdVideoH264ScalingLists {
        let mut s: StdVideoH264ScalingLists = zeroed();
        s.scaling_list_present_mask = self.present;
        s.use_default_scaling_matrix_mask = self.use_default;
        s.ScalingList4x4 = self.list4x4;
        s.ScalingList8x8 = self.list8x8;
        s
    }
}

/// `scaling_list()` (7.3.2.1.1.1): list `i` of `matrix`.
fn scaling_list(
    r: &mut BitReader<'_, '_>,
    matrix: &mut ScalingMatrix,
    i: usize,
) -> Result<(), BitstreamError> {
    let size = if i < 6 { 16 } else { 64 };
    let mut list = [0u8; 64];
    let mut last: i32 = 8;
    let mut next: i32 = 8;
    for (j, slot) in list[..size].iter_mut().enumerate() {
        if next != 0 {
            let delta = r.se_range_i("delta_scale", &[j as u32], -128, 127)?;
            next = (last + delta + 256) % 256;
            if j == 0 && next == 0 {
                matrix.use_default |= 1 << i;
            }
        }
        *slot = if next == 0 { last as u8 } else { next as u8 };
        last = i32::from(*slot);
    }
    matrix.set(i, &list[..size]);
    Ok(())
}

/// Private parts of an SPS.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
struct SpsRest {
    qpprime_y_zero_transform_bypass_flag: bool,
    seq_scaling_matrix_present_flag: bool,
    scaling: ScalingMatrix,
    vui: VuiRest,
}

/// A sequence parameter set (7.3.2.1.1). Fields the decoders use are
/// public; the rest (scaling lists, VUI details, HRD) stays private and
/// reaches Vulkan through [`Sps::to_std`].
#[derive(Clone, PartialEq, Debug)]
pub struct Sps {
    /// `profile_idc`.
    pub profile_idc: u8,
    /// `constraint_set0_flag` .. `constraint_set5_flag` as bits 7 .. 2 of
    /// one byte (as in the bitstream).
    pub constraint_flags: u8,
    /// `level_idc`.
    pub level_idc: u8,
    /// `seq_parameter_set_id` (0 to 31).
    pub seq_parameter_set_id: u8,
    /// `chroma_format_idc` (1 when absent).
    pub chroma_format_idc: u8,
    /// `separate_colour_plane_flag`.
    pub separate_colour_plane_flag: bool,
    /// `bit_depth_luma_minus8` + 8.
    pub bit_depth_luma: u8,
    /// `bit_depth_chroma_minus8` + 8.
    pub bit_depth_chroma: u8,
    /// `log2_max_frame_num_minus4` + 4.
    pub log2_max_frame_num: u8,
    /// `pic_order_cnt_type` (0, 1, 2).
    pub pic_order_cnt_type: u8,
    /// `log2_max_pic_order_cnt_lsb_minus4` + 4 (type 0).
    pub log2_max_pic_order_cnt_lsb: u8,
    /// `delta_pic_order_always_zero_flag` (type 1).
    pub delta_pic_order_always_zero_flag: bool,
    /// `offset_for_non_ref_pic` (type 1).
    pub offset_for_non_ref_pic: i32,
    /// `offset_for_top_to_bottom_field` (type 1).
    pub offset_for_top_to_bottom_field: i32,
    /// `offset_for_ref_frame[i]` (type 1; at most 255 entries).
    pub offset_for_ref_frame: Vec<i32>,
    /// `max_num_ref_frames`.
    pub max_num_ref_frames: u8,
    /// `gaps_in_frame_num_value_allowed_flag`.
    pub gaps_in_frame_num_value_allowed_flag: bool,
    /// `pic_width_in_mbs_minus1` + 1.
    pub pic_width_in_mbs: u32,
    /// `pic_height_in_map_units_minus1` + 1.
    pub pic_height_in_map_units: u32,
    /// `frame_mbs_only_flag`.
    pub frame_mbs_only_flag: bool,
    /// `mb_adaptive_frame_field_flag`.
    pub mb_adaptive_frame_field_flag: bool,
    /// `direct_8x8_inference_flag`.
    pub direct_8x8_inference_flag: bool,
    /// `frame_crop_left_offset`, `right`, `top`, `bottom` (in crop units);
    /// `None` without `frame_cropping_flag`.
    pub frame_crop: Option<[u32; 4]>,
    /// The VUI, when `vui_parameters_present_flag`.
    pub vui: Option<Vui>,
    rest: SpsRest,
}

/// Profiles whose SPS carries `chroma_format_idc` and the bit depths.
fn has_chroma_info(profile_idc: u8) -> bool {
    matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    )
}

/// Table A-1: `MaxDpbMbs` of a level (`None` for an unknown level).
fn max_dpb_mbs(level_idc: u8, level_1b: bool) -> Option<u32> {
    if level_1b {
        return Some(396);
    }
    Some(match level_idc {
        9 | 10 => 396,
        11 => 900,
        12 | 13 | 20 => 2376,
        21 => 4752,
        22 | 30 => 8100,
        31 => 18000,
        32 => 20480,
        40 | 41 => 32768,
        42 => 34816,
        50 => 110_400,
        51 | 52 => 184_320,
        60..=62 => 696_320,
        _ => return None,
    })
}

impl Sps {
    /// Parses an SPS RBSP after the NAL unit header.
    fn parse(r: &mut BitReader<'_, '_>) -> Result<Sps, BitstreamError> {
        let profile_idc = r.f(8, "profile_idc")? as u8;
        let mut constraint_flags = 0u8;
        for i in 0..6 {
            let name = [
                "constraint_set0_flag",
                "constraint_set1_flag",
                "constraint_set2_flag",
                "constraint_set3_flag",
                "constraint_set4_flag",
                "constraint_set5_flag",
            ][i];
            if r.flag(name)? {
                constraint_flags |= 0x80 >> i;
            }
        }
        r.f(2, "reserved_zero_2bits")?;
        let level_idc = r.f(8, "level_idc")? as u8;
        let seq_parameter_set_id = r.ue_max("seq_parameter_set_id", 31)? as u8;
        let mut rest = SpsRest::default();
        let mut chroma_format_idc = 1;
        let mut separate_colour_plane_flag = false;
        let mut bit_depth_luma = 8;
        let mut bit_depth_chroma = 8;
        if has_chroma_info(profile_idc) {
            chroma_format_idc = r.ue_max("chroma_format_idc", 3)? as u8;
            if chroma_format_idc == 3 {
                separate_colour_plane_flag = r.flag("separate_colour_plane_flag")?;
            }
            bit_depth_luma = r.ue_max("bit_depth_luma_minus8", 6)? as u8 + 8;
            bit_depth_chroma = r.ue_max("bit_depth_chroma_minus8", 6)? as u8 + 8;
            rest.qpprime_y_zero_transform_bypass_flag =
                r.flag("qpprime_y_zero_transform_bypass_flag")?;
            rest.seq_scaling_matrix_present_flag = r.flag("seq_scaling_matrix_present_flag")?;
            if rest.seq_scaling_matrix_present_flag {
                let count = if chroma_format_idc != 3 { 8 } else { 12 };
                for i in 0..count {
                    if r.flag_i("seq_scaling_list_present_flag", &[i as u32])? {
                        rest.scaling.present |= 1 << i;
                        scaling_list(r, &mut rest.scaling, i)?;
                    }
                }
            }
        }
        let log2_max_frame_num = r.ue_max("log2_max_frame_num_minus4", 12)? as u8 + 4;
        let pic_order_cnt_type = r.ue_max("pic_order_cnt_type", 2)? as u8;
        let mut log2_max_pic_order_cnt_lsb = 0;
        let mut delta_pic_order_always_zero_flag = false;
        let mut offset_for_non_ref_pic = 0;
        let mut offset_for_top_to_bottom_field = 0;
        let mut offset_for_ref_frame = Vec::new();
        if pic_order_cnt_type == 0 {
            log2_max_pic_order_cnt_lsb =
                r.ue_max("log2_max_pic_order_cnt_lsb_minus4", 12)? as u8 + 4;
        } else if pic_order_cnt_type == 1 {
            delta_pic_order_always_zero_flag = r.flag("delta_pic_order_always_zero_flag")?;
            offset_for_non_ref_pic = r.se("offset_for_non_ref_pic")?;
            offset_for_top_to_bottom_field = r.se("offset_for_top_to_bottom_field")?;
            let count = r.ue_max("num_ref_frames_in_pic_order_cnt_cycle", 255)?;
            offset_for_ref_frame.reserve(count as usize);
            for i in 0..count {
                offset_for_ref_frame.push(r.se_i("offset_for_ref_frame", &[i])?);
            }
        }
        let max_num_ref_frames = r.ue_max("max_num_ref_frames", 16)? as u8;
        let gaps_in_frame_num_value_allowed_flag = r.flag("gaps_in_frame_num_allowed_flag")?;
        let pic_width_in_mbs = r.ue_max("pic_width_in_mbs_minus1", 1023)? + 1;
        let pic_height_in_map_units = r.ue_max("pic_height_in_map_units_minus1", 1023)? + 1;
        let frame_mbs_only_flag = r.flag("frame_mbs_only_flag")?;
        let mb_adaptive_frame_field_flag = if frame_mbs_only_flag {
            false
        } else {
            r.flag("mb_adaptive_frame_field_flag")?
        };
        let direct_8x8_inference_flag = r.flag("direct_8x8_inference_flag")?;
        let frame_crop = if r.flag("frame_cropping_flag")? {
            Some([
                r.ue("frame_crop_left_offset")?,
                r.ue("frame_crop_right_offset")?,
                r.ue("frame_crop_top_offset")?,
                r.ue("frame_crop_bottom_offset")?,
            ])
        } else {
            None
        };
        let vui = if r.flag("vui_parameters_present_flag")? {
            Some(parse_vui(r, &mut rest.vui)?)
        } else {
            None
        };
        let sps = Sps {
            profile_idc,
            constraint_flags,
            level_idc,
            seq_parameter_set_id,
            chroma_format_idc,
            separate_colour_plane_flag,
            bit_depth_luma,
            bit_depth_chroma,
            log2_max_frame_num,
            pic_order_cnt_type,
            log2_max_pic_order_cnt_lsb,
            delta_pic_order_always_zero_flag,
            offset_for_non_ref_pic,
            offset_for_top_to_bottom_field,
            offset_for_ref_frame,
            max_num_ref_frames,
            gaps_in_frame_num_value_allowed_flag,
            pic_width_in_mbs,
            pic_height_in_map_units,
            frame_mbs_only_flag,
            mb_adaptive_frame_field_flag,
            direct_8x8_inference_flag,
            frame_crop,
            vui,
            rest,
        };
        // The cropping window must leave a picture (7.4.2.1.1).
        if let Some([left, right, top, bottom]) = sps.frame_crop {
            let (w, h) = sps.coded_size();
            let (ux, uy) = sps.crop_units();
            let x = u64::from(left.saturating_add(right)) * u64::from(ux);
            let y = u64::from(top.saturating_add(bottom)) * u64::from(uy);
            if x >= u64::from(w) || y >= u64::from(h) {
                return Err(invalid(
                    "frame_crop_offset",
                    format!("{left},{right},{top},{bottom}"),
                ));
            }
        }
        Ok(sps)
    }

    /// `ChromaArrayType`.
    fn chroma_array_type(&self) -> u8 {
        if self.separate_colour_plane_flag {
            0
        } else {
            self.chroma_format_idc
        }
    }

    /// `CropUnitX`, `CropUnitY` (7-19 to 7-22).
    fn crop_units(&self) -> (u32, u32) {
        let field = 2 - u32::from(self.frame_mbs_only_flag);
        match self.chroma_array_type() {
            0 => (1, field),
            1 => (2, 2 * field),
            2 => (2, field),
            _ => (1, field),
        }
    }

    /// The coded size in luma samples: `pic_width_in_mbs × 16` by
    /// `(2 − frame_mbs_only_flag) × pic_height_in_map_units × 16`.
    pub fn coded_size(&self) -> (u32, u32) {
        (
            self.pic_width_in_mbs * 16,
            (2 - u32::from(self.frame_mbs_only_flag)) * self.pic_height_in_map_units * 16,
        )
    }

    /// The visible rectangle `(x, y, width, height)` after cropping
    /// (7.4.2.1.1: `CropUnitX`, `CropUnitY`).
    pub fn visible_rect(&self) -> (u32, u32, u32, u32) {
        let (w, h) = self.coded_size();
        let Some([left, right, top, bottom]) = self.frame_crop else {
            return (0, 0, w, h);
        };
        let (ux, uy) = self.crop_units();
        let x = left.saturating_mul(ux).min(w);
        let y = top.saturating_mul(uy).min(h);
        let width = w.saturating_sub(left.saturating_add(right).saturating_mul(ux));
        let height = h.saturating_sub(top.saturating_add(bottom).saturating_mul(uy));
        (x, y, width, height)
    }

    /// The DPB size in frames: `max_dec_frame_buffering` when the VUI has
    /// it, else `MaxDpbMbs / (PicWidthInMbs × FrameHeightInMbs)` of table
    /// A-1 for `level_idc` (level 1b for `constraint_set3_flag` with level
    /// 11 in Baseline/Main/Extended), capped at 16, at least
    /// `max_num_ref_frames`.
    pub fn max_dpb_frames(&self) -> u32 {
        let frames = match self.vui.and_then(|v| v.max_dec_frame_buffering) {
            Some(n) => n,
            None => {
                let level_1b = self.level_idc == 11
                    && self.constraint_flags & 0x10 != 0
                    && matches!(self.profile_idc, 66 | 77 | 88);
                let frame_height_in_mbs =
                    (2 - u32::from(self.frame_mbs_only_flag)) * self.pic_height_in_map_units;
                let mbs = (self.pic_width_in_mbs * frame_height_in_mbs).max(1);
                match max_dpb_mbs(self.level_idc, level_1b) {
                    Some(max) => max / mbs,
                    None => 16,
                }
            }
        };
        frames.min(16).max(u32::from(self.max_num_ref_frames))
    }

    /// Frames that may precede a frame in decode order and follow it in
    /// output order, inferred as E.2.1 says: `max_num_reorder_frames` when
    /// the VUI has it; else 0 when `profile_idc` is 44, or 86, 100, 110,
    /// 122 or 244 with `constraint_set3_flag` (intra profiles); else
    /// [`Sps::max_dpb_frames`].
    pub fn num_reorder_frames(&self) -> u32 {
        if let Some(n) = self.vui.and_then(|v| v.max_num_reorder_frames) {
            return n;
        }
        let set3 = self.constraint_flags & 0x10 != 0;
        if self.profile_idc == 44
            || (set3 && matches!(self.profile_idc, 86 | 100 | 110 | 122 | 244))
        {
            return 0;
        }
        self.max_dpb_frames()
    }

    /// The colour description from the VUI (everything unspecified
    /// without one; `chroma_location` from
    /// `chroma_sample_loc_type_top_field`).
    pub fn color(&self) -> ColorInfo {
        let Some(vui) = self.vui else {
            return ColorInfo::UNSPECIFIED;
        };
        ColorInfo {
            primaries: ColorPrimaries::from_h273(vui.colour_primaries),
            transfer: TransferCharacteristics::from_h273(vui.transfer_characteristics),
            matrix: MatrixCoefficients::from_h273(vui.matrix_coefficients),
            full_range: vui.video_full_range_flag,
            chroma_location: ChromaLocation::from_sample_loc_type(
                vui.chroma_sample_loc_type_top_field,
            )
            .unwrap_or_default(),
        }
    }

    /// The stream format (codec H.264, `profile_idc`, `level_idc`, luma bit
    /// depth, chroma format, coded size, `interlaced` = !`frame_mbs_only_flag`).
    pub fn format(&self) -> StreamFormat {
        let (coded_width, coded_height) = self.coded_size();
        StreamFormat {
            codec: Codec::H264,
            profile: self.profile_idc,
            level: self.level_idc,
            bit_depth: self.bit_depth_luma,
            chroma_format: chroma_format(self.chroma_format_idc),
            coded_width,
            coded_height,
            interlaced: !self.frame_mbs_only_flag,
        }
    }

    /// The SPS's scaling lists resolved with fall-back rule A (`None`
    /// without `seq_scaling_matrix_present_flag`).
    fn resolved_scaling(&self) -> Option<ScalingMatrix> {
        self.rest
            .seq_scaling_matrix_present_flag
            .then(|| self.rest.scaling.resolve(None))
    }

    /// The std structure owner for Vulkan (`StdVideoH264SequenceParameterSet`
    /// with its VUI, scaling lists and `offset_for_ref_frame`).
    pub fn to_std(&self) -> SpsStd {
        let mut s: StdVideoH264SequenceParameterSet = zeroed();
        let f = &mut s.flags;
        for i in 0..6 {
            let bit = u32::from(self.constraint_flags & (0x80 >> i) != 0);
            match i {
                0 => f.set_constraint_set0_flag(bit),
                1 => f.set_constraint_set1_flag(bit),
                2 => f.set_constraint_set2_flag(bit),
                3 => f.set_constraint_set3_flag(bit),
                4 => f.set_constraint_set4_flag(bit),
                _ => f.set_constraint_set5_flag(bit),
            }
        }
        f.set_direct_8x8_inference_flag(self.direct_8x8_inference_flag.into());
        f.set_mb_adaptive_frame_field_flag(self.mb_adaptive_frame_field_flag.into());
        f.set_frame_mbs_only_flag(self.frame_mbs_only_flag.into());
        f.set_delta_pic_order_always_zero_flag(self.delta_pic_order_always_zero_flag.into());
        f.set_separate_colour_plane_flag(self.separate_colour_plane_flag.into());
        f.set_gaps_in_frame_num_value_allowed_flag(
            self.gaps_in_frame_num_value_allowed_flag.into(),
        );
        f.set_qpprime_y_zero_transform_bypass_flag(
            self.rest.qpprime_y_zero_transform_bypass_flag.into(),
        );
        f.set_frame_cropping_flag(self.frame_crop.is_some().into());
        f.set_seq_scaling_matrix_present_flag(self.rest.seq_scaling_matrix_present_flag.into());
        f.set_vui_parameters_present_flag(self.vui.is_some().into());
        s.profile_idc = u32::from(self.profile_idc);
        s.level_idc = std_level(self.level_idc);
        s.chroma_format_idc = u32::from(self.chroma_format_idc);
        s.seq_parameter_set_id = self.seq_parameter_set_id;
        s.bit_depth_luma_minus8 = self.bit_depth_luma - 8;
        s.bit_depth_chroma_minus8 = self.bit_depth_chroma - 8;
        s.log2_max_frame_num_minus4 = self.log2_max_frame_num - 4;
        s.pic_order_cnt_type = u32::from(self.pic_order_cnt_type);
        s.offset_for_non_ref_pic = self.offset_for_non_ref_pic;
        s.offset_for_top_to_bottom_field = self.offset_for_top_to_bottom_field;
        s.log2_max_pic_order_cnt_lsb_minus4 = self.log2_max_pic_order_cnt_lsb.saturating_sub(4);
        s.num_ref_frames_in_pic_order_cnt_cycle = self.offset_for_ref_frame.len() as u8;
        s.max_num_ref_frames = self.max_num_ref_frames;
        s.pic_width_in_mbs_minus1 = self.pic_width_in_mbs - 1;
        s.pic_height_in_map_units_minus1 = self.pic_height_in_map_units - 1;
        if let Some([left, right, top, bottom]) = self.frame_crop {
            s.frame_crop_left_offset = left;
            s.frame_crop_right_offset = right;
            s.frame_crop_top_offset = top;
            s.frame_crop_bottom_offset = bottom;
        }
        let scaling = self.resolved_scaling().map(|m| m.to_std());
        let (vui, hrd) = match self.vui {
            Some(vui) => {
                let (v, h) = self.vui_std(&vui);
                (Some(v), h)
            }
            None => (None, None),
        };
        let mut inner = Box::new(SpsStdInner {
            sps: s,
            offsets: self.offset_for_ref_frame.clone(),
            scaling: scaling.unwrap_or_else(zeroed),
            has_scaling: self.rest.seq_scaling_matrix_present_flag,
            vui: vui.unwrap_or_else(zeroed),
            has_vui: self.vui.is_some(),
            hrd: hrd.unwrap_or_else(zeroed),
            has_hrd: hrd.is_some(),
        });
        inner.link();
        SpsStd { inner }
    }

    fn vui_std(
        &self,
        vui: &Vui,
    ) -> (
        StdVideoH264SequenceParameterSetVui,
        Option<StdVideoH264HrdParameters>,
    ) {
        let rest = &self.rest.vui;
        let mut v: StdVideoH264SequenceParameterSetVui = zeroed();
        let f = &mut v.flags;
        f.set_aspect_ratio_info_present_flag(rest.aspect_ratio_info_present_flag.into());
        f.set_overscan_info_present_flag(rest.overscan_info_present_flag.into());
        f.set_overscan_appropriate_flag(rest.overscan_appropriate_flag.into());
        f.set_video_signal_type_present_flag(rest.video_signal_type_present_flag.into());
        f.set_video_full_range_flag(vui.video_full_range_flag.into());
        f.set_color_description_present_flag(rest.colour_description_present_flag.into());
        f.set_chroma_loc_info_present_flag(rest.chroma_loc_info_present_flag.into());
        f.set_timing_info_present_flag(vui.timing.is_some().into());
        f.set_fixed_frame_rate_flag(vui.timing.is_some_and(|t| t.2).into());
        f.set_bitstream_restriction_flag(rest.bitstream_restriction_flag.into());
        f.set_nal_hrd_parameters_present_flag(rest.nal_hrd.is_some().into());
        f.set_vcl_hrd_parameters_present_flag(rest.vcl_hrd.is_some().into());
        v.aspect_ratio_idc = u32::from(rest.aspect_ratio_idc);
        v.sar_width = rest.sar.0;
        v.sar_height = rest.sar.1;
        v.video_format = rest.video_format;
        v.colour_primaries = vui.colour_primaries;
        v.transfer_characteristics = vui.transfer_characteristics;
        v.matrix_coefficients = vui.matrix_coefficients;
        if let Some((num, scale, _)) = vui.timing {
            v.num_units_in_tick = num;
            v.time_scale = scale;
        }
        v.max_num_reorder_frames = vui.max_num_reorder_frames.unwrap_or(0).min(255) as u8;
        v.max_dec_frame_buffering = vui.max_dec_frame_buffering.unwrap_or(0).min(255) as u8;
        v.chroma_sample_loc_type_top_field = vui.chroma_sample_loc_type_top_field.min(255) as u8;
        v.chroma_sample_loc_type_bottom_field =
            rest.chroma_sample_loc_type_bottom_field.min(255) as u8;
        let hrd = rest.nal_hrd.as_ref().or(rest.vcl_hrd.as_ref()).map(|h| {
            let mut s: StdVideoH264HrdParameters = zeroed();
            s.cpb_cnt_minus1 = h.cpb_cnt_minus1;
            s.bit_rate_scale = h.bit_rate_scale;
            s.cpb_size_scale = h.cpb_size_scale;
            for (i, &value) in h.bit_rate_value_minus1.iter().enumerate().take(32) {
                s.bit_rate_value_minus1[i] = value;
            }
            for (i, &value) in h.cpb_size_value_minus1.iter().enumerate().take(32) {
                s.cpb_size_value_minus1[i] = value;
            }
            for (i, &value) in h.cbr_flag.iter().enumerate().take(32) {
                s.cbr_flag[i] = value.into();
            }
            s.initial_cpb_removal_delay_length_minus1 =
                u32::from(h.initial_cpb_removal_delay_length_minus1);
            s.cpb_removal_delay_length_minus1 = u32::from(h.cpb_removal_delay_length_minus1);
            s.dpb_output_delay_length_minus1 = u32::from(h.dpb_output_delay_length_minus1);
            s.time_offset_length = u32::from(h.time_offset_length);
            s
        });
        (v, hrd)
    }
}

/// `StdVideoH264LevelIdc` of a `level_idc` (level 1b as 1.1, unknown
/// levels as 6.2).
fn std_level(level_idc: u8) -> u32 {
    match level_idc {
        10 => 0,
        9 | 11 => 1,
        12 => 2,
        13 => 3,
        20 => 4,
        21 => 5,
        22 => 6,
        30 => 7,
        31 => 8,
        32 => 9,
        40 => 10,
        41 => 11,
        42 => 12,
        50 => 13,
        51 => 14,
        52 => 15,
        60 => 16,
        61 => 17,
        _ => 18,
    }
}

/// The chroma format of `chroma_format_idc`.
fn chroma_format(idc: u8) -> ChromaFormat {
    match idc {
        0 => ChromaFormat::Monochrome,
        1 => ChromaFormat::Yuv420,
        2 => ChromaFormat::Yuv422,
        _ => ChromaFormat::Yuv444,
    }
}

/// `hrd_parameters()` (E.1.2).
fn parse_hrd(r: &mut BitReader<'_, '_>) -> Result<Hrd, BitstreamError> {
    let cpb_cnt_minus1 = r.ue_max("cpb_cnt_minus1", 31)? as u8;
    let mut hrd = Hrd {
        cpb_cnt_minus1,
        bit_rate_scale: r.f(4, "bit_rate_scale")? as u8,
        cpb_size_scale: r.f(4, "cpb_size_scale")? as u8,
        ..Hrd::default()
    };
    for i in 0..=u32::from(cpb_cnt_minus1) {
        hrd.bit_rate_value_minus1
            .push(r.ue_max_i("bit_rate_value_minus1", &[i], u32::MAX - 1)?);
        hrd.cpb_size_value_minus1
            .push(r.ue_max_i("cpb_size_value_minus1", &[i], u32::MAX - 1)?);
        hrd.cbr_flag.push(r.flag_i("cbr_flag", &[i])?);
    }
    hrd.initial_cpb_removal_delay_length_minus1 =
        r.f(5, "initial_cpb_removal_delay_length_minus1")? as u8;
    hrd.cpb_removal_delay_length_minus1 = r.f(5, "cpb_removal_delay_length_minus1")? as u8;
    hrd.dpb_output_delay_length_minus1 = r.f(5, "dpb_output_delay_length_minus1")? as u8;
    hrd.time_offset_length = r.f(5, "time_offset_length")? as u8;
    Ok(hrd)
}

/// `vui_parameters()` (E.1.1).
fn parse_vui(r: &mut BitReader<'_, '_>, rest: &mut VuiRest) -> Result<Vui, BitstreamError> {
    let mut vui = Vui {
        colour_primaries: 2,
        transfer_characteristics: 2,
        matrix_coefficients: 2,
        ..Vui::default()
    };
    rest.aspect_ratio_info_present_flag = r.flag("aspect_ratio_info_present_flag")?;
    if rest.aspect_ratio_info_present_flag {
        rest.aspect_ratio_idc = r.f(8, "aspect_ratio_idc")? as u8;
        if rest.aspect_ratio_idc == 255 {
            rest.sar = (r.f(16, "sar_width")? as u16, r.f(16, "sar_height")? as u16);
        }
        vui.sample_aspect_ratio = sample_aspect_ratio(rest.aspect_ratio_idc, rest.sar);
    }
    rest.overscan_info_present_flag = r.flag("overscan_info_present_flag")?;
    if rest.overscan_info_present_flag {
        rest.overscan_appropriate_flag = r.flag("overscan_appropriate_flag")?;
    }
    rest.video_signal_type_present_flag = r.flag("video_signal_type_present_flag")?;
    rest.video_format = 5;
    if rest.video_signal_type_present_flag {
        rest.video_format = r.f(3, "video_format")? as u8;
        vui.video_full_range_flag = r.flag("video_full_range_flag")?;
        rest.colour_description_present_flag = r.flag("colour_description_present_flag")?;
        if rest.colour_description_present_flag {
            vui.colour_primaries = r.f(8, "colour_primaries")? as u8;
            vui.transfer_characteristics = r.f(8, "transfer_characteristics")? as u8;
            vui.matrix_coefficients = r.f(8, "matrix_coefficients")? as u8;
        }
    }
    rest.chroma_loc_info_present_flag = r.flag("chroma_loc_info_present_flag")?;
    if rest.chroma_loc_info_present_flag {
        vui.chroma_sample_loc_type_top_field = r.ue_max("chroma_sample_loc_type_top_field", 5)?;
        rest.chroma_sample_loc_type_bottom_field =
            r.ue_max("chroma_sample_loc_type_bottom_field", 5)?;
    }
    if r.flag("timing_info_present_flag")? {
        let num = r.f(32, "num_units_in_tick")?;
        let scale = r.f(32, "time_scale")?;
        let fixed = r.flag("fixed_frame_rate_flag")?;
        vui.timing = Some((num, scale, fixed));
    }
    if r.flag("nal_hrd_parameters_present_flag")? {
        rest.nal_hrd = Some(parse_hrd(r)?);
    }
    if r.flag("vcl_hrd_parameters_present_flag")? {
        rest.vcl_hrd = Some(parse_hrd(r)?);
    }
    if rest.nal_hrd.is_some() || rest.vcl_hrd.is_some() {
        r.flag("low_delay_hrd_flag")?;
    }
    r.flag("pic_struct_present_flag")?;
    rest.bitstream_restriction_flag = r.flag("bitstream_restriction_flag")?;
    if rest.bitstream_restriction_flag {
        r.flag("motion_vectors_over_pic_boundaries_flag")?;
        r.ue_max("max_bytes_per_pic_denom", 16)?;
        r.ue_max("max_bits_per_mb_denom", 16)?;
        r.ue_max("log2_max_mv_length_horizontal", 15)?;
        r.ue_max("log2_max_mv_length_vertical", 15)?;
        vui.max_num_reorder_frames = Some(r.ue_max("max_num_reorder_frames", 16)?);
        vui.max_dec_frame_buffering = Some(r.ue_max("max_dec_frame_buffering", 16)?);
    }
    Ok(vui)
}

/// Private parts of a PPS.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
struct PpsRest {
    pic_init_qp_minus26: i32,
    pic_init_qs_minus26: i32,
    chroma_qp_index_offset: i32,
    second_chroma_qp_index_offset: i32,
    deblocking_filter_control_present_flag: bool,
    constrained_intra_pred_flag: bool,
    pic_scaling_matrix_present_flag: bool,
    scaling: ScalingMatrix,
}

/// A picture parameter set (7.3.2.2).
#[derive(Clone, PartialEq, Debug)]
pub struct Pps {
    /// `pic_parameter_set_id` (0 to 255).
    pub pic_parameter_set_id: u8,
    /// `seq_parameter_set_id`.
    pub seq_parameter_set_id: u8,
    /// `entropy_coding_mode_flag`.
    pub entropy_coding_mode_flag: bool,
    /// `bottom_field_pic_order_in_frame_present_flag`.
    pub bottom_field_pic_order_in_frame_present_flag: bool,
    /// `num_slice_groups_minus1` + 1 (FMO; more than one is unsupported by
    /// Vulkan and the parser reports [`BitstreamError::Unsupported`]).
    pub num_slice_groups: u32,
    /// `num_ref_idx_l0_default_active_minus1` + 1.
    pub num_ref_idx_l0_default_active: u8,
    /// `num_ref_idx_l1_default_active_minus1` + 1.
    pub num_ref_idx_l1_default_active: u8,
    /// `weighted_pred_flag`.
    pub weighted_pred_flag: bool,
    /// `weighted_bipred_idc`.
    pub weighted_bipred_idc: u8,
    /// `redundant_pic_cnt_present_flag`.
    pub redundant_pic_cnt_present_flag: bool,
    /// `transform_8x8_mode_flag` (0 when absent).
    pub transform_8x8_mode_flag: bool,
    rest: PpsRest,
}

impl Pps {
    /// Parses a PPS RBSP after the NAL unit header; `sps` looks up the
    /// SPS (needed for the scaling lists' count and the QP range).
    fn parse(
        r: &mut BitReader<'_, '_>,
        sps: impl Fn(u8) -> Option<(u8, u8)>,
    ) -> Result<Pps, BitstreamError> {
        let pic_parameter_set_id = r.ue_max("pic_parameter_set_id", 255)? as u8;
        let seq_parameter_set_id = r.ue_max("seq_parameter_set_id", 31)? as u8;
        let entropy_coding_mode_flag = r.flag("entropy_coding_mode_flag")?;
        let bottom_field_pic_order_in_frame_present_flag =
            r.flag("bottom_field_pic_order_in_frame_present_flag")?;
        let num_slice_groups = r.ue_max("num_slice_groups_minus1", 7)? + 1;
        if num_slice_groups > 1 {
            return Err(BitstreamError::Unsupported(
                "H.264 flexible macroblock ordering (slice groups)".into(),
            ));
        }
        let num_ref_idx_l0_default_active =
            r.ue_max("num_ref_idx_l0_default_active_minus1", 31)? as u8 + 1;
        let num_ref_idx_l1_default_active =
            r.ue_max("num_ref_idx_l1_default_active_minus1", 31)? as u8 + 1;
        let weighted_pred_flag = r.flag("weighted_pred_flag")?;
        let weighted_bipred_idc = r.f(2, "weighted_bipred_idc")? as u8;
        if weighted_bipred_idc > 2 {
            return Err(invalid("weighted_bipred_idc", weighted_bipred_idc));
        }
        let qp_bd_offset = sps(seq_parameter_set_id)
            .map(|(depth, _)| 6 * (i32::from(depth) - 8))
            .unwrap_or(36);
        let mut rest = PpsRest {
            pic_init_qp_minus26: r.se_range("pic_init_qp_minus26", -26 - qp_bd_offset, 25)?,
            pic_init_qs_minus26: r.se_range("pic_init_qs_minus26", -26, 25)?,
            chroma_qp_index_offset: r.se_range("chroma_qp_index_offset", -12, 12)?,
            ..PpsRest::default()
        };
        rest.deblocking_filter_control_present_flag =
            r.flag("deblocking_filter_control_present_flag")?;
        rest.constrained_intra_pred_flag = r.flag("constrained_intra_pred_flag")?;
        let redundant_pic_cnt_present_flag = r.flag("redundant_pic_cnt_present_flag")?;
        let mut transform_8x8_mode_flag = false;
        rest.second_chroma_qp_index_offset = rest.chroma_qp_index_offset;
        if r.more_rbsp_data() {
            transform_8x8_mode_flag = r.flag("transform_8x8_mode_flag")?;
            rest.pic_scaling_matrix_present_flag = r.flag("pic_scaling_matrix_present_flag")?;
            if rest.pic_scaling_matrix_present_flag {
                let chroma_format_idc = sps(seq_parameter_set_id).map(|(_, chroma)| chroma).ok_or(
                    BitstreamError::MissingParameterSet {
                        kind: "SPS",
                        id: u32::from(seq_parameter_set_id),
                    },
                )?;
                let count = 6 + if chroma_format_idc != 3 { 2 } else { 6 }
                    * usize::from(transform_8x8_mode_flag);
                for i in 0..count {
                    if r.flag_i("pic_scaling_list_present_flag", &[i as u32])? {
                        rest.scaling.present |= 1 << i;
                        scaling_list(r, &mut rest.scaling, i)?;
                    }
                }
            }
            rest.second_chroma_qp_index_offset =
                r.se_range("second_chroma_qp_index_offset", -12, 12)?;
        }
        Ok(Pps {
            pic_parameter_set_id,
            seq_parameter_set_id,
            entropy_coding_mode_flag,
            bottom_field_pic_order_in_frame_present_flag,
            num_slice_groups,
            num_ref_idx_l0_default_active,
            num_ref_idx_l1_default_active,
            weighted_pred_flag,
            weighted_bipred_idc,
            redundant_pic_cnt_present_flag,
            transform_8x8_mode_flag,
            rest,
        })
    }

    /// The std structure owner (`StdVideoH264PictureParameterSet` with its
    /// scaling lists, resolved with the fall-back rules of table 7-2
    /// against `sps`).
    pub fn to_std(&self, sps: &Sps) -> PpsStd {
        let mut p: StdVideoH264PictureParameterSet = zeroed();
        let f = &mut p.flags;
        f.set_transform_8x8_mode_flag(self.transform_8x8_mode_flag.into());
        f.set_redundant_pic_cnt_present_flag(self.redundant_pic_cnt_present_flag.into());
        f.set_constrained_intra_pred_flag(self.rest.constrained_intra_pred_flag.into());
        f.set_deblocking_filter_control_present_flag(
            self.rest.deblocking_filter_control_present_flag.into(),
        );
        f.set_weighted_pred_flag(self.weighted_pred_flag.into());
        f.set_bottom_field_pic_order_in_frame_present_flag(
            self.bottom_field_pic_order_in_frame_present_flag.into(),
        );
        f.set_entropy_coding_mode_flag(self.entropy_coding_mode_flag.into());
        p.seq_parameter_set_id = self.seq_parameter_set_id;
        p.pic_parameter_set_id = self.pic_parameter_set_id;
        p.num_ref_idx_l0_default_active_minus1 = self.num_ref_idx_l0_default_active - 1;
        p.num_ref_idx_l1_default_active_minus1 = self.num_ref_idx_l1_default_active - 1;
        p.weighted_bipred_idc = u32::from(self.weighted_bipred_idc);
        p.pic_init_qp_minus26 = self.rest.pic_init_qp_minus26 as i8;
        p.pic_init_qs_minus26 = self.rest.pic_init_qs_minus26 as i8;
        p.chroma_qp_index_offset = self.rest.chroma_qp_index_offset as i8;
        p.second_chroma_qp_index_offset = self.rest.second_chroma_qp_index_offset as i8;
        // Resolved lists (table 7-2): the PPS's own over the SPS's (rule B)
        // or the defaults (rule A); flat lists need none.
        let sps_lists = sps.resolved_scaling();
        let scaling = if self.rest.pic_scaling_matrix_present_flag {
            Some(self.rest.scaling.resolve(sps_lists.as_ref()))
        } else {
            sps_lists
        };
        p.flags
            .set_pic_scaling_matrix_present_flag(scaling.is_some().into());
        let mut inner = Box::new(PpsStdInner {
            pps: p,
            has_scaling: scaling.is_some(),
            scaling: scaling.map(|m| m.to_std()).unwrap_or_else(zeroed),
        });
        inner.link();
        PpsStd { inner }
    }
}

/// `memory_management_control_operation` (7.3.3.3).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Mmco {
    /// 1: mark a short-term picture unused.
    ForgetShortTerm {
        /// `difference_of_pic_nums_minus1`.
        difference_of_pic_nums_minus1: u32,
    },
    /// 2: mark a long-term picture unused.
    ForgetLongTerm {
        /// `long_term_pic_num`.
        long_term_pic_num: u32,
    },
    /// 3: turn a short-term picture into a long-term one.
    ShortTermToLongTerm {
        /// `difference_of_pic_nums_minus1`.
        difference_of_pic_nums_minus1: u32,
        /// `long_term_frame_idx`.
        long_term_frame_idx: u32,
    },
    /// 4: set the maximum long-term frame index.
    MaxLongTermFrameIdx {
        /// `max_long_term_frame_idx_plus1`.
        max_long_term_frame_idx_plus1: u32,
    },
    /// 5: mark every reference picture unused.
    ForgetAll,
    /// 6: mark the current picture long-term.
    CurrentToLongTerm {
        /// `long_term_frame_idx`.
        long_term_frame_idx: u32,
    },
}

/// `dec_ref_pic_marking()` (7.3.3.3).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct DecRefPicMarking {
    /// `no_output_of_prior_pics_flag` (IDR).
    pub no_output_of_prior_pics_flag: bool,
    /// `long_term_reference_flag` (IDR).
    pub long_term_reference_flag: bool,
    /// `adaptive_ref_pic_marking_mode_flag` (non-IDR).
    pub adaptive_ref_pic_marking_mode_flag: bool,
    /// The operations in order (without the terminating 0).
    pub operations: Vec<Mmco>,
}

/// A slice header (7.3.3). The decoders use the public fields; the rest
/// (reference list modification, prediction weights, QP, deblocking) is
/// parsed to reach the end of the header and recorded in the [`Trace`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SliceHeader {
    /// The NAL unit's header.
    pub nal: NalHeader,
    /// `first_mb_in_slice`.
    pub first_mb_in_slice: u32,
    /// `slice_type` (0 to 9).
    pub slice_type: u8,
    /// `pic_parameter_set_id`.
    pub pic_parameter_set_id: u8,
    /// The SPS id of that PPS.
    pub seq_parameter_set_id: u8,
    /// `frame_num`.
    pub frame_num: u32,
    /// `field_pic_flag`.
    pub field_pic_flag: bool,
    /// `bottom_field_flag`.
    pub bottom_field_flag: bool,
    /// `idr_pic_id` (IDR).
    pub idr_pic_id: u32,
    /// `pic_order_cnt_lsb` (POC type 0).
    pub pic_order_cnt_lsb: u32,
    /// `delta_pic_order_cnt_bottom` (POC type 0).
    pub delta_pic_order_cnt_bottom: i32,
    /// `delta_pic_order_cnt[0]`, `[1]` (POC type 1).
    pub delta_pic_order_cnt: [i32; 2],
    /// `redundant_pic_cnt`.
    pub redundant_pic_cnt: u32,
    /// `dec_ref_pic_marking()` (when `nal_ref_idc` ≠ 0).
    pub dec_ref_pic_marking: DecRefPicMarking,
}

impl SliceHeader {
    /// `nal_unit_type` 5.
    pub fn is_idr(&self) -> bool {
        self.nal.nal_unit_type == NAL_IDR
    }

    /// I or SI slice (`slice_type % 5` is 2 or 4).
    pub fn is_intra(&self) -> bool {
        matches!(self.slice_type % 5, 2 | 4)
    }

    /// Whether `nal_ref_idc` ≠ 0.
    pub fn is_reference(&self) -> bool {
        self.nal.nal_ref_idc != 0
    }

    /// Parses a slice header RBSP after the NAL unit header.
    fn parse(
        r: &mut BitReader<'_, '_>,
        nal: NalHeader,
        sets: &ParameterSets,
    ) -> Result<SliceHeader, BitstreamError> {
        let first_mb_in_slice = r.ue("first_mb_in_slice")?;
        let slice_type = r.ue_max("slice_type", 9)? as u8;
        let pic_parameter_set_id = r.ue_max("pic_parameter_set_id", 255)? as u8;
        let pps = sets
            .pps(pic_parameter_set_id)
            .ok_or(BitstreamError::MissingParameterSet {
                kind: "PPS",
                id: u32::from(pic_parameter_set_id),
            })?;
        let sps =
            sets.sps(pps.seq_parameter_set_id)
                .ok_or(BitstreamError::MissingParameterSet {
                    kind: "SPS",
                    id: u32::from(pps.seq_parameter_set_id),
                })?;
        let mbs = sps.pic_width_in_mbs * sps.coded_size().1 / 16;
        if first_mb_in_slice >= mbs {
            return Err(invalid("first_mb_in_slice", first_mb_in_slice));
        }
        let idr = nal.nal_unit_type == NAL_IDR;
        if idr && !matches!(slice_type % 5, 2 | 4) {
            return Err(invalid("slice_type", slice_type));
        }
        if sps.separate_colour_plane_flag {
            r.f(2, "colour_plane_id")?;
        }
        let frame_num = r.f(u32::from(sps.log2_max_frame_num), "frame_num")?;
        let mut field_pic_flag = false;
        let mut bottom_field_flag = false;
        if !sps.frame_mbs_only_flag {
            field_pic_flag = r.flag("field_pic_flag")?;
            if field_pic_flag {
                bottom_field_flag = r.flag("bottom_field_flag")?;
            }
        }
        let idr_pic_id = if idr {
            r.ue_max("idr_pic_id", 65535)?
        } else {
            0
        };
        let mut pic_order_cnt_lsb = 0;
        let mut delta_pic_order_cnt_bottom = 0;
        let mut delta_pic_order_cnt = [0; 2];
        if sps.pic_order_cnt_type == 0 {
            pic_order_cnt_lsb = r.f(
                u32::from(sps.log2_max_pic_order_cnt_lsb),
                "pic_order_cnt_lsb",
            )?;
            if pps.bottom_field_pic_order_in_frame_present_flag && !field_pic_flag {
                delta_pic_order_cnt_bottom = r.se("delta_pic_order_cnt_bottom")?;
            }
        }
        if sps.pic_order_cnt_type == 1 && !sps.delta_pic_order_always_zero_flag {
            delta_pic_order_cnt[0] = r.se_i("delta_pic_order_cnt", &[0])?;
            if pps.bottom_field_pic_order_in_frame_present_flag && !field_pic_flag {
                delta_pic_order_cnt[1] = r.se_i("delta_pic_order_cnt", &[1])?;
            }
        }
        let redundant_pic_cnt = if pps.redundant_pic_cnt_present_flag {
            r.ue_max("redundant_pic_cnt", 127)?
        } else {
            0
        };
        let kind = slice_type % 5; // 0 P, 1 B, 2 I, 3 SP, 4 SI
        if kind == 1 {
            r.flag("direct_spatial_mv_pred_flag")?;
        }
        let max_refs = if field_pic_flag { 31 } else { 15 };
        let mut num_ref_idx_l0 = u32::from(pps.num_ref_idx_l0_default_active) - 1;
        let mut num_ref_idx_l1 = u32::from(pps.num_ref_idx_l1_default_active) - 1;
        if matches!(kind, 0 | 1 | 3) && r.flag("num_ref_idx_active_override_flag")? {
            num_ref_idx_l0 = r.ue_max("num_ref_idx_l0_active_minus1", max_refs)?;
            if kind == 1 {
                num_ref_idx_l1 = r.ue_max("num_ref_idx_l1_active_minus1", max_refs)?;
            }
        }
        // ref_pic_list_modification() (7.3.3.1); MVC units are not parsed.
        for list in 0..2u32 {
            let present = if list == 0 {
                !matches!(kind, 2 | 4)
            } else {
                kind == 1
            };
            if !present {
                continue;
            }
            let flag_name = if list == 0 {
                "ref_pic_list_modification_flag_l0"
            } else {
                "ref_pic_list_modification_flag_l1"
            };
            if r.flag(flag_name)? {
                let mut count = 0;
                loop {
                    let idc = r.ue_max("modification_of_pic_nums_idc", 3)?;
                    match idc {
                        0 | 1 => {
                            r.ue("abs_diff_pic_num_minus1")?;
                        }
                        2 => {
                            r.ue("long_term_pic_num")?;
                        }
                        _ => break,
                    }
                    count += 1;
                    if count > 32 {
                        return Err(invalid("modification_of_pic_nums_idc", "too many entries"));
                    }
                }
            }
        }
        let chroma_array_type = sps.chroma_array_type();
        if (pps.weighted_pred_flag && matches!(kind, 0 | 3))
            || (pps.weighted_bipred_idc == 1 && kind == 1)
        {
            // pred_weight_table() (7.3.3.2).
            r.ue_max("luma_log2_weight_denom", 7)?;
            if chroma_array_type != 0 {
                r.ue_max("chroma_log2_weight_denom", 7)?;
            }
            let lists: &[(u32, &str, &str, &str, &str, &str, &str)] = &[
                (
                    num_ref_idx_l0,
                    "luma_weight_l0_flag",
                    "luma_weight_l0",
                    "luma_offset_l0",
                    "chroma_weight_l0_flag",
                    "chroma_weight_l0",
                    "chroma_offset_l0",
                ),
                (
                    num_ref_idx_l1,
                    "luma_weight_l1_flag",
                    "luma_weight_l1",
                    "luma_offset_l1",
                    "chroma_weight_l1_flag",
                    "chroma_weight_l1",
                    "chroma_offset_l1",
                ),
            ];
            let count = if kind == 1 { 2 } else { 1 };
            for &(n, lwf, lw, lo, cwf, cw, co) in &lists[..count] {
                for i in 0..=n {
                    if r.flag_i(lwf, &[i])? {
                        r.se_range_i(lw, &[i], -128, 127)?;
                        r.se_range_i(lo, &[i], -128, 127)?;
                    }
                    if chroma_array_type != 0 && r.flag_i(cwf, &[i])? {
                        for j in 0..2 {
                            r.se_range_i(cw, &[i, j], -128, 127)?;
                            r.se_range_i(co, &[i, j], -128, 127)?;
                        }
                    }
                }
            }
        }
        let mut dec_ref_pic_marking = DecRefPicMarking::default();
        if nal.nal_ref_idc != 0 {
            let m = &mut dec_ref_pic_marking;
            if idr {
                m.no_output_of_prior_pics_flag = r.flag("no_output_of_prior_pics_flag")?;
                m.long_term_reference_flag = r.flag("long_term_reference_flag")?;
            } else {
                m.adaptive_ref_pic_marking_mode_flag =
                    r.flag("adaptive_ref_pic_marking_mode_flag")?;
                if m.adaptive_ref_pic_marking_mode_flag {
                    loop {
                        let op = r.ue_max("memory_management_control_operation", 6)?;
                        let mmco = match op {
                            0 => break,
                            1 => Mmco::ForgetShortTerm {
                                difference_of_pic_nums_minus1: r
                                    .ue("difference_of_pic_nums_minus1")?,
                            },
                            2 => Mmco::ForgetLongTerm {
                                long_term_pic_num: r.ue("long_term_pic_num")?,
                            },
                            3 => Mmco::ShortTermToLongTerm {
                                difference_of_pic_nums_minus1: r
                                    .ue("difference_of_pic_nums_minus1")?,
                                long_term_frame_idx: r.ue("long_term_frame_idx")?,
                            },
                            4 => Mmco::MaxLongTermFrameIdx {
                                max_long_term_frame_idx_plus1: r
                                    .ue("max_long_term_frame_idx_plus1")?,
                            },
                            5 => Mmco::ForgetAll,
                            _ => Mmco::CurrentToLongTerm {
                                long_term_frame_idx: r.ue("long_term_frame_idx")?,
                            },
                        };
                        m.operations.push(mmco);
                        if m.operations.len() > 66 {
                            return Err(invalid(
                                "memory_management_control_operation",
                                "too many operations",
                            ));
                        }
                    }
                }
            }
        }
        if pps.entropy_coding_mode_flag && !matches!(kind, 2 | 4) {
            r.ue_max("cabac_init_idc", 2)?;
        }
        let qp_bd_offset = 6 * (i32::from(sps.bit_depth_luma) - 8);
        let pic_init_qp = 26 + pps.rest.pic_init_qp_minus26;
        r.se_range(
            "slice_qp_delta",
            -qp_bd_offset - pic_init_qp,
            51 - pic_init_qp,
        )?;
        if matches!(kind, 3 | 4) {
            if kind == 3 {
                r.flag("sp_for_switch_flag")?;
            }
            r.se_range("slice_qs_delta", -51, 51)?;
        }
        if pps.rest.deblocking_filter_control_present_flag {
            let idc = r.ue_max("disable_deblocking_filter_idc", 2)?;
            if idc != 1 {
                r.se_range("slice_alpha_c0_offset_div2", -6, 6)?;
                r.se_range("slice_beta_offset_div2", -6, 6)?;
            }
        }
        Ok(SliceHeader {
            nal,
            first_mb_in_slice,
            slice_type,
            pic_parameter_set_id,
            seq_parameter_set_id: pps.seq_parameter_set_id,
            frame_num,
            field_pic_flag,
            bottom_field_flag,
            idr_pic_id,
            pic_order_cnt_lsb,
            delta_pic_order_cnt_bottom,
            delta_pic_order_cnt,
            redundant_pic_cnt,
            dec_ref_pic_marking,
        })
    }
}

/// An SEI message (annex D) the crate uses.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SeiMessage {
    /// Payload type 137 (D.2.29), raw values: chromaticities in 0.00002
    /// units in the bitstream's order (index 0, 1, 2 as coded; encoders put
    /// green, blue, red), luminances in 0.0001 cd/m².
    MasteringDisplayColourVolume {
        /// `display_primaries_x[c]`.
        display_primaries_x: [u16; 3],
        /// `display_primaries_y[c]`.
        display_primaries_y: [u16; 3],
        /// `white_point_x`.
        white_point_x: u16,
        /// `white_point_y`.
        white_point_y: u16,
        /// `max_display_mastering_luminance`.
        max_display_mastering_luminance: u32,
        /// `min_display_mastering_luminance`.
        min_display_mastering_luminance: u32,
    },
    /// Payload type 144 (D.2.35).
    ContentLightLevel {
        /// `max_content_light_level`.
        max_content_light_level: u16,
        /// `max_pic_average_light_level`.
        max_pic_average_light_level: u16,
    },
    /// Payload type 6 (D.2.8).
    RecoveryPoint {
        /// `recovery_frame_cnt`.
        recovery_frame_cnt: u32,
        /// `exact_match_flag`.
        exact_match_flag: bool,
        /// `broken_link_flag`.
        broken_link_flag: bool,
    },
    /// Any other payload, skipped.
    Other {
        /// `payloadType`.
        payload_type: u32,
    },
}

impl SeiMessage {
    fn from_payload(payload: Payload) -> SeiMessage {
        match payload {
            Payload::Mdcv {
                x,
                y,
                white,
                max,
                min,
            } => SeiMessage::MasteringDisplayColourVolume {
                display_primaries_x: x,
                display_primaries_y: y,
                white_point_x: white.0,
                white_point_y: white.1,
                max_display_mastering_luminance: max,
                min_display_mastering_luminance: min,
            },
            Payload::Cll { max_cll, max_fall } => SeiMessage::ContentLightLevel {
                max_content_light_level: max_cll,
                max_pic_average_light_level: max_fall,
            },
            Payload::RecoveryPoint {
                recovery_frame_cnt,
                exact_match_flag,
                broken_link_flag,
            } => SeiMessage::RecoveryPoint {
                recovery_frame_cnt,
                exact_match_flag,
                broken_link_flag,
            },
            Payload::Other(payload_type) => SeiMessage::Other { payload_type },
        }
    }

    fn to_payload(&self) -> Payload {
        match *self {
            SeiMessage::MasteringDisplayColourVolume {
                display_primaries_x,
                display_primaries_y,
                white_point_x,
                white_point_y,
                max_display_mastering_luminance,
                min_display_mastering_luminance,
            } => Payload::Mdcv {
                x: display_primaries_x,
                y: display_primaries_y,
                white: (white_point_x, white_point_y),
                max: max_display_mastering_luminance,
                min: min_display_mastering_luminance,
            },
            SeiMessage::ContentLightLevel {
                max_content_light_level,
                max_pic_average_light_level,
            } => Payload::Cll {
                max_cll: max_content_light_level,
                max_fall: max_pic_average_light_level,
            },
            SeiMessage::RecoveryPoint {
                recovery_frame_cnt,
                exact_match_flag,
                broken_link_flag,
            } => Payload::RecoveryPoint {
                recovery_frame_cnt,
                exact_match_flag,
                broken_link_flag,
            },
            SeiMessage::Other { payload_type } => Payload::Other(payload_type),
        }
    }
}

/// The HDR metadata of a list of SEI messages (the first MDCV and CLL
/// messages; the primaries reordered to red, green, blue by their x
/// coordinate being largest for red and their y largest for green, as
/// ffmpeg does; units converted).
pub fn sei_hdr_metadata(messages: &[SeiMessage]) -> HdrMetadata {
    sei::hdr_metadata(messages.iter().map(SeiMessage::to_payload))
}

/// A parsed NAL unit.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Unit {
    /// An SPS was stored under this id (replacing an earlier one).
    Sps(u8),
    /// A PPS was stored under this id.
    Pps(u8),
    /// A slice of a picture (types 1 and 5; type 2 partitions are
    /// [`BitstreamError::Unsupported`]).
    Slice(SliceHeader),
    /// SEI messages.
    Sei(Vec<SeiMessage>),
    /// Access unit delimiter.
    AccessUnitDelimiter,
    /// End of sequence: the next picture is an IDR.
    EndOfSequence,
    /// End of stream.
    EndOfStream,
    /// Any other NAL unit type, ignored.
    Other(u8),
}

/// Bytes of a slice NAL unit unescaped before parsing its header; the
/// whole unit is unescaped when the header runs past them.
const SLICE_HEADER_PREFIX: usize = 4096;

/// The parameter sets received so far (32 SPS, 256 PPS slots) and the
/// parser of NAL units that refer to them.
#[derive(Clone, Debug, Default)]
pub struct ParameterSets {
    sps: Vec<Option<Sps>>,
    pps: Vec<Option<Pps>>,
}

impl ParameterSets {
    /// No parameter sets.
    pub fn new() -> ParameterSets {
        ParameterSets::default()
    }

    /// Parses one NAL unit (header byte included, emulation prevention
    /// bytes still in place), stores parameter sets, and returns what it
    /// was. `trace` records the syntax elements, header included.
    pub fn parse_nal(
        &mut self,
        nal: &[u8],
        mut trace: Option<&mut Trace>,
    ) -> Result<Unit, BitstreamError> {
        let header = NalHeader::parse(nal)?;
        let kind = header.nal_unit_type;
        if matches!(kind, NAL_SLICE | NAL_IDR) && nal.len() > SLICE_HEADER_PREFIX {
            // Slice data is not needed: unescape the start first.
            let mark = trace.as_ref().map_or(0, |t| t.elements.len());
            let prefix = unescape_rbsp(&nal[..SLICE_HEADER_PREFIX]);
            match self.parse_rbsp(&prefix, header, trace.as_deref_mut()) {
                Err(BitstreamError::Truncated) => {
                    if let Some(t) = trace.as_deref_mut() {
                        t.elements.truncate(mark);
                    }
                }
                other => return other,
            }
        }
        let rbsp = unescape_rbsp(nal);
        self.parse_rbsp(&rbsp, header, trace)
    }

    fn parse_rbsp(
        &mut self,
        rbsp: &[u8],
        header: NalHeader,
        trace: Option<&mut Trace>,
    ) -> Result<Unit, BitstreamError> {
        let mut r = BitReader::new(rbsp, trace);
        r.f(1, "forbidden_zero_bit")?;
        r.f(2, "nal_ref_idc")?;
        r.f(5, "nal_unit_type")?;
        match header.nal_unit_type {
            NAL_SPS => {
                let sps = Sps::parse(&mut r)?;
                let id = sps.seq_parameter_set_id;
                store(&mut self.sps, 32, usize::from(id), sps);
                Ok(Unit::Sps(id))
            }
            NAL_PPS => {
                let pps = Pps::parse(&mut r, |id| {
                    self.sps(id)
                        .map(|s| (s.bit_depth_luma, s.chroma_format_idc))
                })?;
                let id = pps.pic_parameter_set_id;
                store(&mut self.pps, 256, usize::from(id), pps);
                Ok(Unit::Pps(id))
            }
            NAL_SLICE | NAL_IDR => Ok(Unit::Slice(SliceHeader::parse(&mut r, header, self)?)),
            NAL_SLICE_DPA | 3 | 4 => Err(BitstreamError::Unsupported(
                "H.264 data partitioning".into(),
            )),
            NAL_SEI => {
                let payloads = sei::parse_messages(&mut r, true)?;
                Ok(Unit::Sei(
                    payloads.into_iter().map(SeiMessage::from_payload).collect(),
                ))
            }
            NAL_AUD => {
                r.f(3, "primary_pic_type")?;
                Ok(Unit::AccessUnitDelimiter)
            }
            NAL_END_OF_SEQUENCE => Ok(Unit::EndOfSequence),
            NAL_END_OF_STREAM => Ok(Unit::EndOfStream),
            other => Ok(Unit::Other(other)),
        }
    }

    /// The SPS with this id.
    pub fn sps(&self, id: u8) -> Option<&Sps> {
        self.sps.get(usize::from(id)).and_then(Option::as_ref)
    }

    /// The PPS with this id.
    pub fn pps(&self, id: u8) -> Option<&Pps> {
        self.pps.get(usize::from(id)).and_then(Option::as_ref)
    }

    /// Every stored SPS.
    pub fn all_sps(&self) -> Vec<&Sps> {
        self.sps.iter().flatten().collect()
    }

    /// Every stored PPS.
    pub fn all_pps(&self) -> Vec<&Pps> {
        self.pps.iter().flatten().collect()
    }
}

/// Stores `value` in slot `id` of a table with `slots` entries.
pub(crate) fn store<T>(table: &mut Vec<Option<T>>, slots: usize, id: usize, value: T) {
    if table.len() < slots {
        table.resize_with(slots, || None);
    }
    table[id] = Some(value);
}

/// The std structures of an SPS, at fixed addresses (boxed) so that the
/// pointers between them stay valid when the owner moves.
#[derive(Debug)]
struct SpsStdInner {
    sps: StdVideoH264SequenceParameterSet,
    offsets: Vec<i32>,
    scaling: StdVideoH264ScalingLists,
    has_scaling: bool,
    vui: StdVideoH264SequenceParameterSetVui,
    has_vui: bool,
    hrd: StdVideoH264HrdParameters,
    has_hrd: bool,
}

impl SpsStdInner {
    /// Points the structures at each other.
    fn link(&mut self) {
        self.vui.pHrdParameters = if self.has_hrd {
            &self.hrd
        } else {
            std::ptr::null()
        };
        self.sps.pOffsetForRefFrame = if self.offsets.is_empty() {
            std::ptr::null()
        } else {
            self.offsets.as_ptr()
        };
        self.sps.pScalingLists = if self.has_scaling {
            &self.scaling
        } else {
            std::ptr::null()
        };
        self.sps.pSequenceParameterSetVui = if self.has_vui {
            &self.vui
        } else {
            std::ptr::null()
        };
    }
}

/// Owner of a `StdVideoH264SequenceParameterSet` and what it points to.
/// `Send`; [`SpsStd::raw`] builds the structure.
#[derive(Debug)]
pub struct SpsStd {
    inner: Box<SpsStdInner>,
}

// SAFETY: the raw pointers inside point only into the owner's own box (and
// its `Vec`), which is never shared mutably; the data is plain integers.
unsafe impl Send for SpsStd {}
// SAFETY: as above; `&SpsStd` gives read-only access.
unsafe impl Sync for SpsStd {}

impl Clone for SpsStd {
    fn clone(&self) -> SpsStd {
        let mut inner = Box::new(SpsStdInner {
            sps: self.inner.sps,
            offsets: self.inner.offsets.clone(),
            scaling: self.inner.scaling,
            has_scaling: self.inner.has_scaling,
            vui: self.inner.vui,
            has_vui: self.inner.has_vui,
            hrd: self.inner.hrd,
            has_hrd: self.inner.has_hrd,
        });
        inner.link();
        SpsStd { inner }
    }
}

impl SpsStd {
    /// The structure, pointing into `self`.
    pub fn raw(&self) -> Std<'_, StdVideoH264SequenceParameterSet> {
        // SAFETY: the pointers point into `self.inner`, which lives (and is
        // not modified) as long as `&self`.
        unsafe { Std::new(self.inner.sps) }
    }
}

/// The std structures of a PPS (boxed, see [`SpsStdInner`]).
#[derive(Debug)]
struct PpsStdInner {
    pps: StdVideoH264PictureParameterSet,
    scaling: StdVideoH264ScalingLists,
    has_scaling: bool,
}

impl PpsStdInner {
    fn link(&mut self) {
        self.pps.pScalingLists = if self.has_scaling {
            &self.scaling
        } else {
            std::ptr::null()
        };
    }
}

/// Owner of a `StdVideoH264PictureParameterSet` and its scaling lists.
#[derive(Debug)]
pub struct PpsStd {
    inner: Box<PpsStdInner>,
}

// SAFETY: see `SpsStd`.
unsafe impl Send for PpsStd {}
// SAFETY: see `SpsStd`.
unsafe impl Sync for PpsStd {}

impl Clone for PpsStd {
    fn clone(&self) -> PpsStd {
        let mut inner = Box::new(PpsStdInner {
            pps: self.inner.pps,
            scaling: self.inner.scaling,
            has_scaling: self.inner.has_scaling,
        });
        inner.link();
        PpsStd { inner }
    }
}

impl PpsStd {
    /// The structure, pointing into `self`.
    pub fn raw(&self) -> Std<'_, StdVideoH264PictureParameterSet> {
        // SAFETY: as `SpsStd::raw`.
        unsafe { Std::new(self.inner.pps) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nal_header() {
        assert_eq!(
            NalHeader::parse(&[0x67]).unwrap(),
            NalHeader {
                nal_ref_idc: 3,
                nal_unit_type: 7
            }
        );
        assert_eq!(NalHeader::parse(&[]), Err(BitstreamError::Truncated));
        assert!(matches!(
            NalHeader::parse(&[0x80]),
            Err(BitstreamError::Invalid(_))
        ));
    }

    #[test]
    fn scaling_fall_back_rules() {
        // Rule A: nothing present gives the defaults, copied down.
        let resolved = ScalingMatrix::default().resolve(None);
        assert_eq!(resolved.list4x4[0], DEFAULT_4X4_INTRA);
        assert_eq!(resolved.list4x4[2], DEFAULT_4X4_INTRA);
        assert_eq!(resolved.list4x4[5], DEFAULT_4X4_INTER);
        assert_eq!(resolved.list8x8[0], DEFAULT_8X8_INTRA);
        assert_eq!(resolved.list8x8[5], DEFAULT_8X8_INTER);
        // Rule B: lists 0, 3, 6, 7 from the SPS.
        let mut sps = ScalingMatrix::default();
        sps.list4x4[0] = [7; 16];
        sps.list8x8[1] = [9; 64];
        let mut pps = ScalingMatrix {
            present: 1 << 1,
            ..ScalingMatrix::default()
        };
        pps.list4x4[1] = [5; 16];
        let resolved = pps.resolve(Some(&sps));
        assert_eq!(resolved.list4x4[0], [7; 16]);
        assert_eq!(resolved.list4x4[1], [5; 16]);
        assert_eq!(resolved.list4x4[2], [5; 16]);
        assert_eq!(resolved.list8x8[1], [9; 64]);
        assert_eq!(resolved.list8x8[3], [9; 64]);
    }

    #[test]
    fn std_owner_survives_moves_and_clones() {
        let mut sets = ParameterSets::new();
        // A Baseline SPS: 176×144, POC type 2, no VUI.
        let sps = [0x67, 0x42, 0xc0, 0x0b, 0xda, 0x0b, 0x13, 0x10];
        let unit = sets.parse_nal(&sps, None);
        assert_eq!(unit, Ok(Unit::Sps(0)));
        let std = sets.sps(0).unwrap().to_std();
        let moved = vec![std.clone(), std];
        for owner in &moved {
            let raw = owner.raw();
            assert_eq!(raw.pic_width_in_mbs_minus1, 10);
            assert_eq!(raw.pic_height_in_map_units_minus1, 8);
            assert!(raw.pScalingLists.is_null());
        }
    }
}
