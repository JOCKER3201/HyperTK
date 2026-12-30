// HyperTK, no upstream counterpart: H.265 syntax written from ITU-T H.265
// (09/2023) sections 7.3 and 7.4 (NAL units, VPS, SPS, PPS, slice segment
// header, st_ref_pic_set), annex D (SEI) and annex E (VUI), and ISO/IEC
// 14496-15 section 8.3 (HEVCDecoderConfigurationRecord). Owner:
// video-bitstream.
//! H.265: NAL headers, parameter sets, slice segment headers, SEI, `hvcC`.
//!
//! Only the base layer (`nuh_layer_id` 0) is parsed; units of other layers
//! are [`Unit::Other`].

use ash::vk::native::{
    StdVideoH265DecPicBufMgr, StdVideoH265HrdParameters, StdVideoH265LongTermRefPicsSps,
    StdVideoH265PictureParameterSet, StdVideoH265PredictorPaletteEntries,
    StdVideoH265ProfileTierLevel, StdVideoH265ScalingLists, StdVideoH265SequenceParameterSet,
    StdVideoH265SequenceParameterSetVui, StdVideoH265ShortTermRefPicSet,
    StdVideoH265SubLayerHrdParameters, StdVideoH265VideoParameterSet,
};
use hyperwm_vulkan::ash;

use crate::bitstream::h264::{sample_aspect_ratio, store};
use crate::bitstream::reader::{BitReader, ceil_log2, invalid, plain_std, zeroed};
use crate::bitstream::sei::{self, Payload};
use crate::bitstream::{Trace, unescape_rbsp};
use crate::error::BitstreamError;
use crate::types::{
    ChromaFormat, ChromaLocation, Codec, ColorInfo, ColorPrimaries, HdrMetadata,
    MatrixCoefficients, Std, StreamFormat, TransferCharacteristics,
};

plain_std!(
    StdVideoH265DecPicBufMgr,
    StdVideoH265HrdParameters,
    StdVideoH265LongTermRefPicsSps,
    StdVideoH265PictureParameterSet,
    StdVideoH265PredictorPaletteEntries,
    StdVideoH265ProfileTierLevel,
    StdVideoH265ScalingLists,
    StdVideoH265SequenceParameterSet,
    StdVideoH265SequenceParameterSetVui,
    StdVideoH265ShortTermRefPicSet,
    StdVideoH265SubLayerHrdParameters,
    StdVideoH265VideoParameterSet,
);

/// `TRAIL_N`.
pub const NAL_TRAIL_N: u8 = 0;
/// `TRAIL_R`.
pub const NAL_TRAIL_R: u8 = 1;
/// `RADL_N`.
pub const NAL_RADL_N: u8 = 6;
/// `RADL_R`.
pub const NAL_RADL_R: u8 = 7;
/// `RASL_N`.
pub const NAL_RASL_N: u8 = 8;
/// `RASL_R`.
pub const NAL_RASL_R: u8 = 9;
/// `BLA_W_LP`.
pub const NAL_BLA_W_LP: u8 = 16;
/// `BLA_W_RADL`.
pub const NAL_BLA_W_RADL: u8 = 17;
/// `BLA_N_LP`.
pub const NAL_BLA_N_LP: u8 = 18;
/// `IDR_W_RADL`.
pub const NAL_IDR_W_RADL: u8 = 19;
/// `IDR_N_LP`.
pub const NAL_IDR_N_LP: u8 = 20;
/// `CRA_NUT`.
pub const NAL_CRA: u8 = 21;
/// `VPS_NUT`.
pub const NAL_VPS: u8 = 32;
/// `SPS_NUT`.
pub const NAL_SPS: u8 = 33;
/// `PPS_NUT`.
pub const NAL_PPS: u8 = 34;
/// `AUD_NUT`.
pub const NAL_AUD: u8 = 35;
/// `EOS_NUT`.
pub const NAL_EOS: u8 = 36;
/// `EOB_NUT`.
pub const NAL_EOB: u8 = 37;
/// `FD_NUT`.
pub const NAL_FD: u8 = 38;
/// `PREFIX_SEI_NUT`.
pub const NAL_PREFIX_SEI: u8 = 39;
/// `SUFFIX_SEI_NUT`.
pub const NAL_SUFFIX_SEI: u8 = 40;

/// The two-byte NAL unit header.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct NalHeader {
    /// `nal_unit_type`.
    pub nal_unit_type: u8,
    /// `nuh_layer_id`.
    pub nuh_layer_id: u8,
    /// `nuh_temporal_id_plus1` − 1.
    pub temporal_id: u8,
}

impl NalHeader {
    /// From the first two bytes; [`BitstreamError::Invalid`] for a set
    /// `forbidden_zero_bit` or `nuh_temporal_id_plus1` 0.
    pub fn parse(nal: &[u8]) -> Result<NalHeader, BitstreamError> {
        let [a, b, ..] = *nal else {
            return Err(BitstreamError::Truncated);
        };
        if a & 0x80 != 0 {
            return Err(invalid("forbidden_zero_bit", 1));
        }
        let temporal_id_plus1 = b & 7;
        if temporal_id_plus1 == 0 {
            return Err(invalid("nuh_temporal_id_plus1", 0));
        }
        Ok(NalHeader {
            nal_unit_type: (a >> 1) & 0x3f,
            nuh_layer_id: ((a & 1) << 5) | (b >> 3),
            temporal_id: temporal_id_plus1 - 1,
        })
    }

    /// An IRAP picture (types 16 to 23).
    pub fn is_irap(&self) -> bool {
        (16..=23).contains(&self.nal_unit_type)
    }

    /// An IDR picture (types 19, 20).
    pub fn is_idr(&self) -> bool {
        matches!(self.nal_unit_type, NAL_IDR_W_RADL | NAL_IDR_N_LP)
    }

    /// A BLA picture (types 16 to 18).
    pub fn is_bla(&self) -> bool {
        (16..=18).contains(&self.nal_unit_type)
    }

    /// A CRA picture.
    pub fn is_cra(&self) -> bool {
        self.nal_unit_type == NAL_CRA
    }

    /// A RASL picture (types 8, 9).
    pub fn is_rasl(&self) -> bool {
        matches!(self.nal_unit_type, NAL_RASL_N | NAL_RASL_R)
    }

    /// A sub-layer non-reference picture (types 0, 2, 4, ..., 14).
    pub fn is_sub_layer_non_reference(&self) -> bool {
        self.nal_unit_type <= 14 && self.nal_unit_type.is_multiple_of(2)
    }
}

/// One array of the `hvcC` record.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HevcConfigArray {
    /// `NAL_unit_type` of the units (VPS, SPS, PPS, SEI).
    pub nal_unit_type: u8,
    /// The NAL units (header bytes included).
    pub nal_units: Vec<Vec<u8>>,
}

/// `hvcC`: the HEVCDecoderConfigurationRecord.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HevcConfig {
    /// `general_profile_idc`.
    pub general_profile_idc: u8,
    /// `general_level_idc`.
    pub general_level_idc: u8,
    /// `chroma_format_idc`.
    pub chroma_format_idc: u8,
    /// `bit_depth_luma_minus8` + 8.
    pub bit_depth_luma: u8,
    /// `lengthSizeMinusOne` + 1 (1, 2 or 4).
    pub length_size: u8,
    /// The parameter set (and SEI) arrays.
    pub arrays: Vec<HevcConfigArray>,
}

impl HevcConfig {
    /// Parses the record.
    pub fn parse(record: &[u8]) -> Result<HevcConfig, BitstreamError> {
        if record.len() < 23 {
            return Err(BitstreamError::Truncated);
        }
        if record[0] != 1 {
            return Err(invalid("configurationVersion", record[0]));
        }
        let general_profile_idc = record[1] & 0x1f;
        let general_level_idc = record[12];
        let chroma_format_idc = record[16] & 3;
        let bit_depth_luma = (record[17] & 7) + 8;
        let length_size = (record[21] & 3) + 1;
        if length_size == 3 {
            return Err(invalid("lengthSizeMinusOne", 2));
        }
        let count = record[22];
        let mut rest = &record[23..];
        let mut take = |n: usize| -> Result<&[u8], BitstreamError> {
            if n > rest.len() {
                return Err(BitstreamError::Truncated);
            }
            let (head, tail) = rest.split_at(n);
            rest = tail;
            Ok(head)
        };
        let mut arrays = Vec::with_capacity(usize::from(count));
        for _ in 0..count {
            let nal_unit_type = take(1)?[0] & 0x3f;
            let n = take(2)?;
            let units = usize::from(u16::from_be_bytes([n[0], n[1]]));
            let mut nal_units = Vec::with_capacity(units.min(64));
            for _ in 0..units {
                let l = take(2)?;
                let len = usize::from(u16::from_be_bytes([l[0], l[1]]));
                nal_units.push(take(len)?.to_vec());
            }
            arrays.push(HevcConfigArray {
                nal_unit_type,
                nal_units,
            });
        }
        Ok(HevcConfig {
            general_profile_idc,
            general_level_idc,
            chroma_format_idc,
            bit_depth_luma,
            length_size,
            arrays,
        })
    }
}

/// The VUI fields the decoders and the player use (annex E).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Vui {
    /// Sample aspect ratio (table E-1 or `sar_width`/`sar_height`).
    pub sample_aspect_ratio: Option<(u16, u16)>,
    /// `video_full_range_flag`.
    pub video_full_range_flag: bool,
    /// `colour_primaries` (2 when absent).
    pub colour_primaries: u8,
    /// `transfer_characteristics` (2 when absent).
    pub transfer_characteristics: u8,
    /// `matrix_coeffs` (2 when absent).
    pub matrix_coeffs: u8,
    /// `chroma_sample_loc_type_top_field` (0 when absent).
    pub chroma_sample_loc_type_top_field: u32,
    /// `field_seq_flag` (field pictures: unsupported by the decoders).
    pub field_seq_flag: bool,
    /// `vui_num_units_in_tick`, `vui_time_scale`.
    pub timing: Option<(u32, u32)>,
}

/// `st_ref_pic_set(stRpsIdx)` with its derived lists (7.4.8): inter RPS
/// prediction is resolved, so the lists are always explicit.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct ShortTermRps {
    /// `inter_ref_pic_set_prediction_flag` as coded.
    pub inter_ref_pic_set_prediction_flag: bool,
    /// `NumNegativePics`.
    pub num_negative_pics: u32,
    /// `NumPositivePics`.
    pub num_positive_pics: u32,
    /// `DeltaPocS0[i]` (negative, decreasing).
    pub delta_poc_s0: Vec<i32>,
    /// `UsedByCurrPicS0[i]`.
    pub used_by_curr_pic_s0: Vec<bool>,
    /// `DeltaPocS1[i]` (positive, increasing).
    pub delta_poc_s1: Vec<i32>,
    /// `UsedByCurrPicS1[i]`.
    pub used_by_curr_pic_s1: Vec<bool>,
}

impl ShortTermRps {
    /// `NumDeltaPocs` = `NumNegativePics` + `NumPositivePics`.
    pub fn num_delta_pocs(&self) -> u32 {
        self.num_negative_pics + self.num_positive_pics
    }

    /// The number of pictures it marks as used by the current picture.
    fn used_count(&self) -> u32 {
        self.used_by_curr_pic_s0
            .iter()
            .chain(&self.used_by_curr_pic_s1)
            .filter(|&&u| u)
            .count() as u32
    }
}

/// The inter RPS prediction syntax of an `st_ref_pic_set()` (what
/// `StdVideoH265ShortTermRefPicSet` keeps besides the derived lists).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct RpsSyntax {
    delta_idx_minus1: u32,
    delta_rps_sign: bool,
    abs_delta_rps_minus1: u32,
    used_by_curr_pic_flag: u32,
    use_delta_flag: u32,
}

/// `st_ref_pic_set(stRpsIdx)` (7.3.7) with 7-61 and 7-62. `candidates`
/// are the SPS's sets before `idx`; `num_sets` is
/// `num_short_term_ref_pic_sets`. Returns the set, its syntax, and
/// `NumDeltaPocs[RefRpsIdx]` (0 without prediction).
fn parse_st_rps(
    r: &mut BitReader<'_, '_>,
    idx: u32,
    num_sets: u32,
    candidates: &[ShortTermRps],
    max_dec_pic_buffering_minus1: u32,
) -> Result<(ShortTermRps, RpsSyntax, u32), BitstreamError> {
    let mut rps = ShortTermRps::default();
    let mut syntax = RpsSyntax::default();
    if idx != 0 {
        rps.inter_ref_pic_set_prediction_flag = r.flag("inter_ref_pic_set_prediction_flag")?;
    }
    if rps.inter_ref_pic_set_prediction_flag {
        if idx == num_sets {
            syntax.delta_idx_minus1 = r.ue_max("delta_idx_minus1", idx - 1)?;
        }
        syntax.delta_rps_sign = r.flag("delta_rps_sign")?;
        syntax.abs_delta_rps_minus1 = r.ue_max("abs_delta_rps_minus1", (1 << 15) - 1)?;
        let ref_idx = idx - (syntax.delta_idx_minus1 + 1);
        let reference = candidates
            .get(ref_idx as usize)
            .ok_or_else(|| invalid("delta_idx_minus1", syntax.delta_idx_minus1))?;
        let delta_rps =
            (1 - 2 * i32::from(syntax.delta_rps_sign)) * (syntax.abs_delta_rps_minus1 as i32 + 1);
        let n = reference.num_delta_pocs();
        let mut used = vec![false; n as usize + 1];
        let mut use_delta = vec![true; n as usize + 1];
        for j in 0..=n {
            used[j as usize] = r.flag_i("used_by_curr_pic_flag", &[j])?;
            if used[j as usize] {
                syntax.used_by_curr_pic_flag |= 1 << j;
            } else {
                use_delta[j as usize] = r.flag_i("use_delta_flag", &[j])?;
            }
            if use_delta[j as usize] {
                syntax.use_delta_flag |= 1 << j;
            }
        }
        let neg = reference.num_negative_pics as usize;
        let pos = reference.num_positive_pics as usize;
        // 7-61.
        for j in (0..pos).rev() {
            let d = reference.delta_poc_s1[j] + delta_rps;
            if d < 0 && use_delta[neg + j] {
                rps.delta_poc_s0.push(d);
                rps.used_by_curr_pic_s0.push(used[neg + j]);
            }
        }
        if delta_rps < 0 && use_delta[n as usize] {
            rps.delta_poc_s0.push(delta_rps);
            rps.used_by_curr_pic_s0.push(used[n as usize]);
        }
        for j in 0..neg {
            let d = reference.delta_poc_s0[j] + delta_rps;
            if d < 0 && use_delta[j] {
                rps.delta_poc_s0.push(d);
                rps.used_by_curr_pic_s0.push(used[j]);
            }
        }
        // 7-62.
        for j in (0..neg).rev() {
            let d = reference.delta_poc_s0[j] + delta_rps;
            if d > 0 && use_delta[j] {
                rps.delta_poc_s1.push(d);
                rps.used_by_curr_pic_s1.push(used[j]);
            }
        }
        if delta_rps > 0 && use_delta[n as usize] {
            rps.delta_poc_s1.push(delta_rps);
            rps.used_by_curr_pic_s1.push(used[n as usize]);
        }
        for j in 0..pos {
            let d = reference.delta_poc_s1[j] + delta_rps;
            if d > 0 && use_delta[neg + j] {
                rps.delta_poc_s1.push(d);
                rps.used_by_curr_pic_s1.push(used[neg + j]);
            }
        }
        rps.num_negative_pics = rps.delta_poc_s0.len() as u32;
        rps.num_positive_pics = rps.delta_poc_s1.len() as u32;
        if rps.num_delta_pocs() > 16 {
            return Err(invalid("NumDeltaPocs", rps.num_delta_pocs()));
        }
        Ok((rps, syntax, n))
    } else {
        let max = max_dec_pic_buffering_minus1.min(15);
        rps.num_negative_pics = r.ue_max("num_negative_pics", max)?;
        rps.num_positive_pics = r.ue_max("num_positive_pics", max - rps.num_negative_pics)?;
        let mut poc = 0i32;
        for i in 0..rps.num_negative_pics {
            poc -= r.ue_max_i("delta_poc_s0_minus1", &[i], (1 << 15) - 1)? as i32 + 1;
            rps.delta_poc_s0.push(poc);
            rps.used_by_curr_pic_s0
                .push(r.flag_i("used_by_curr_pic_s0_flag", &[i])?);
        }
        poc = 0;
        for i in 0..rps.num_positive_pics {
            poc += r.ue_max_i("delta_poc_s1_minus1", &[i], (1 << 15) - 1)? as i32 + 1;
            rps.delta_poc_s1.push(poc);
            rps.used_by_curr_pic_s1
                .push(r.flag_i("used_by_curr_pic_s1_flag", &[i])?);
        }
        Ok((rps, syntax, 0))
    }
}

/// `profile_tier_level()`'s general part.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct ProfileTierLevel {
    general_tier_flag: bool,
    general_profile_idc: u8,
    progressive_source_flag: bool,
    interlaced_source_flag: bool,
    non_packed_constraint_flag: bool,
    frame_only_constraint_flag: bool,
    general_level_idc: u8,
}

impl ProfileTierLevel {
    fn to_std(self) -> StdVideoH265ProfileTierLevel {
        let mut p: StdVideoH265ProfileTierLevel = zeroed();
        p.flags.set_general_tier_flag(self.general_tier_flag.into());
        p.flags
            .set_general_progressive_source_flag(self.progressive_source_flag.into());
        p.flags
            .set_general_interlaced_source_flag(self.interlaced_source_flag.into());
        p.flags
            .set_general_non_packed_constraint_flag(self.non_packed_constraint_flag.into());
        p.flags
            .set_general_frame_only_constraint_flag(self.frame_only_constraint_flag.into());
        p.general_profile_idc = u32::from(self.general_profile_idc);
        p.general_level_idc = std_level(self.general_level_idc);
        p
    }
}

/// `StdVideoH265LevelIdc` of `general_level_idc` (30 × level; unknown
/// levels as 6.2).
fn std_level(level_idc: u8) -> u32 {
    match level_idc {
        30 => 0,
        60 => 1,
        63 => 2,
        90 => 3,
        93 => 4,
        120 => 5,
        123 => 6,
        150 => 7,
        153 => 8,
        156 => 9,
        180 => 10,
        183 => 11,
        _ => 12,
    }
}

/// Reads a reserved field longer than 32 bits as ffmpeg's trace splits it
/// (24 bits, then the rest).
fn reserved_bits(r: &mut BitReader<'_, '_>, bits: u32, name: &str) -> Result<(), BitstreamError> {
    r.f(24, name)?;
    r.f(bits - 24, name)?;
    Ok(())
}

/// The profile part of `profile_tier_level()` for the general profile
/// (`prefix` "general_") or a sub-layer ("sub_layer_", `idx` [i]).
fn profile_part(
    r: &mut BitReader<'_, '_>,
    prefix: &str,
    idx: &[u32],
    ptl: &mut ProfileTierLevel,
) -> Result<(), BitstreamError> {
    let name = |n: &str| format!("{prefix}{n}");
    r.fi(2, &name("profile_space"), idx)?;
    ptl.general_tier_flag = r.flag_i(&name("tier_flag"), idx)?;
    ptl.general_profile_idc = r.fi(5, &name("profile_idc"), idx)? as u8;
    let mut compat = 0u32;
    for j in 0..32 {
        let mut full = idx.to_vec();
        full.push(j);
        if r.flag_i(&name("profile_compatibility_flag"), &full)? {
            compat |= 1 << j;
        }
    }
    ptl.progressive_source_flag = r.flag_i(&name("progressive_source_flag"), idx)?;
    ptl.interlaced_source_flag = r.flag_i(&name("interlaced_source_flag"), idx)?;
    ptl.non_packed_constraint_flag = r.flag_i(&name("non_packed_constraint_flag"), idx)?;
    ptl.frame_only_constraint_flag = r.flag_i(&name("frame_only_constraint_flag"), idx)?;
    let profile = u32::from(ptl.general_profile_idc);
    let has = |p: u32| profile == p || compat & (1 << p) != 0;
    if (4..=11).any(has) {
        for flag in [
            "max_12bit_constraint_flag",
            "max_10bit_constraint_flag",
            "max_8bit_constraint_flag",
            "max_422chroma_constraint_flag",
            "max_420chroma_constraint_flag",
            "max_monochrome_constraint_flag",
            "intra_constraint_flag",
            "one_picture_only_constraint_flag",
            "lower_bit_rate_constraint_flag",
        ] {
            r.flag_i(&name(flag), idx)?;
        }
        if [5, 9, 10, 11].into_iter().any(has) {
            r.flag_i(&name("max_14bit_constraint_flag"), idx)?;
            reserved_bits(r, 33, &name("reserved_zero_33bits"))?;
        } else {
            reserved_bits(r, 34, &name("reserved_zero_34bits"))?;
        }
    } else if has(2) {
        r.fi(7, &name("reserved_zero_7bits"), idx)?;
        r.flag_i(&name("one_picture_only_constraint_flag"), idx)?;
        reserved_bits(r, 35, &name("reserved_zero_35bits"))?;
    } else {
        reserved_bits(r, 43, &name("reserved_zero_43bits"))?;
    }
    if [1, 2, 3, 4, 5, 9, 11].into_iter().any(has) {
        r.flag_i(&name("inbld_flag"), idx)?;
    } else {
        r.flag_i(&name("reserved_zero_bit"), idx)?;
    }
    Ok(())
}

/// `profile_tier_level(1, maxNumSubLayersMinus1)` (7.3.3).
fn parse_ptl(
    r: &mut BitReader<'_, '_>,
    max_sub_layers_minus1: u32,
) -> Result<ProfileTierLevel, BitstreamError> {
    let mut ptl = ProfileTierLevel::default();
    profile_part(r, "general_", &[], &mut ptl)?;
    ptl.general_level_idc = r.f(8, "general_level_idc")? as u8;
    let mut profile_present = [false; 8];
    let mut level_present = [false; 8];
    for i in 0..max_sub_layers_minus1 {
        profile_present[i as usize] = r.flag_i("sub_layer_profile_present_flag", &[i])?;
        level_present[i as usize] = r.flag_i("sub_layer_level_present_flag", &[i])?;
    }
    if max_sub_layers_minus1 > 0 {
        for i in max_sub_layers_minus1..8 {
            r.fi(2, "reserved_zero_2bits", &[i])?;
        }
    }
    for i in 0..max_sub_layers_minus1 {
        if profile_present[i as usize] {
            let mut sub = ProfileTierLevel::default();
            profile_part(r, "sub_layer_", &[i], &mut sub)?;
        }
        if level_present[i as usize] {
            r.fi(8, "sub_layer_level_idc", &[i])?;
        }
    }
    Ok(ptl)
}

/// `sub_layer_hrd_parameters()` (E.2.3).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
struct SubLayerHrd {
    bit_rate_value_minus1: Vec<u32>,
    cpb_size_value_minus1: Vec<u32>,
    cpb_size_du_value_minus1: Vec<u32>,
    bit_rate_du_value_minus1: Vec<u32>,
    cbr_flag: u32,
}

impl SubLayerHrd {
    fn to_std(&self) -> StdVideoH265SubLayerHrdParameters {
        let mut s: StdVideoH265SubLayerHrdParameters = zeroed();
        for (i, &v) in self.bit_rate_value_minus1.iter().enumerate().take(32) {
            s.bit_rate_value_minus1[i] = v;
        }
        for (i, &v) in self.cpb_size_value_minus1.iter().enumerate().take(32) {
            s.cpb_size_value_minus1[i] = v;
        }
        for (i, &v) in self.cpb_size_du_value_minus1.iter().enumerate().take(32) {
            s.cpb_size_du_value_minus1[i] = v;
        }
        for (i, &v) in self.bit_rate_du_value_minus1.iter().enumerate().take(32) {
            s.bit_rate_du_value_minus1[i] = v;
        }
        s.cbr_flag = self.cbr_flag;
        s
    }
}

/// `hrd_parameters()` (E.2.2).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
struct Hrd {
    nal_present: bool,
    vcl_present: bool,
    sub_pic_hrd_params_present_flag: bool,
    sub_pic_cpb_params_in_pic_timing_sei_flag: bool,
    tick_divisor_minus2: u8,
    du_cpb_removal_delay_increment_length_minus1: u8,
    dpb_output_delay_du_length_minus1: u8,
    bit_rate_scale: u8,
    cpb_size_scale: u8,
    cpb_size_du_scale: u8,
    initial_cpb_removal_delay_length_minus1: u8,
    au_cpb_removal_delay_length_minus1: u8,
    dpb_output_delay_length_minus1: u8,
    fixed_pic_rate_general_flag: u8,
    fixed_pic_rate_within_cvs_flag: u8,
    low_delay_hrd_flag: u8,
    cpb_cnt_minus1: [u8; 7],
    elemental_duration_in_tc_minus1: [u16; 7],
    nal: Vec<SubLayerHrd>,
    vcl: Vec<SubLayerHrd>,
}

fn parse_sub_layer_hrd(
    r: &mut BitReader<'_, '_>,
    cpb_cnt: u32,
    sub_pic: bool,
) -> Result<SubLayerHrd, BitstreamError> {
    let mut s = SubLayerHrd::default();
    for i in 0..cpb_cnt {
        s.bit_rate_value_minus1
            .push(r.ue_max_i("bit_rate_value_minus1", &[i], u32::MAX - 1)?);
        s.cpb_size_value_minus1
            .push(r.ue_max_i("cpb_size_value_minus1", &[i], u32::MAX - 1)?);
        if sub_pic {
            s.cpb_size_du_value_minus1.push(r.ue_max_i(
                "cpb_size_du_value_minus1",
                &[i],
                u32::MAX - 1,
            )?);
            s.bit_rate_du_value_minus1.push(r.ue_max_i(
                "bit_rate_du_value_minus1",
                &[i],
                u32::MAX - 1,
            )?);
        }
        if r.flag_i("cbr_flag", &[i])? {
            s.cbr_flag |= 1 << i;
        }
    }
    Ok(s)
}

fn parse_hrd(
    r: &mut BitReader<'_, '_>,
    common: bool,
    max_sub_layers_minus1: u32,
) -> Result<Hrd, BitstreamError> {
    let mut h = Hrd::default();
    if common {
        h.nal_present = r.flag("nal_hrd_parameters_present_flag")?;
        h.vcl_present = r.flag("vcl_hrd_parameters_present_flag")?;
        if h.nal_present || h.vcl_present {
            h.sub_pic_hrd_params_present_flag = r.flag("sub_pic_hrd_params_present_flag")?;
            if h.sub_pic_hrd_params_present_flag {
                h.tick_divisor_minus2 = r.f(8, "tick_divisor_minus2")? as u8;
                h.du_cpb_removal_delay_increment_length_minus1 =
                    r.f(5, "du_cpb_removal_delay_increment_length_minus1")? as u8;
                h.sub_pic_cpb_params_in_pic_timing_sei_flag =
                    r.flag("sub_pic_cpb_params_in_pic_timing_sei_flag")?;
                h.dpb_output_delay_du_length_minus1 =
                    r.f(5, "dpb_output_delay_du_length_minus1")? as u8;
            }
            h.bit_rate_scale = r.f(4, "bit_rate_scale")? as u8;
            h.cpb_size_scale = r.f(4, "cpb_size_scale")? as u8;
            if h.sub_pic_hrd_params_present_flag {
                h.cpb_size_du_scale = r.f(4, "cpb_size_du_scale")? as u8;
            }
            h.initial_cpb_removal_delay_length_minus1 =
                r.f(5, "initial_cpb_removal_delay_length_minus1")? as u8;
            h.au_cpb_removal_delay_length_minus1 =
                r.f(5, "au_cpb_removal_delay_length_minus1")? as u8;
            h.dpb_output_delay_length_minus1 = r.f(5, "dpb_output_delay_length_minus1")? as u8;
        }
    }
    for i in 0..=max_sub_layers_minus1 {
        let general = r.flag_i("fixed_pic_rate_general_flag", &[i])?;
        let within = if general {
            true
        } else {
            r.flag_i("fixed_pic_rate_within_cvs_flag", &[i])?
        };
        let mut low_delay = false;
        if within {
            h.elemental_duration_in_tc_minus1[i as usize] =
                r.ue_max_i("elemental_duration_in_tc_minus1", &[i], 2047)? as u16;
        } else {
            low_delay = r.flag_i("low_delay_hrd_flag", &[i])?;
        }
        let mut cpb_cnt_minus1 = 0;
        if !low_delay {
            cpb_cnt_minus1 = r.ue_max_i("cpb_cnt_minus1", &[i], 31)?;
        }
        h.fixed_pic_rate_general_flag |= u8::from(general) << i;
        h.fixed_pic_rate_within_cvs_flag |= u8::from(within) << i;
        h.low_delay_hrd_flag |= u8::from(low_delay) << i;
        h.cpb_cnt_minus1[i as usize] = cpb_cnt_minus1 as u8;
        if h.nal_present {
            h.nal.push(parse_sub_layer_hrd(
                r,
                cpb_cnt_minus1 + 1,
                h.sub_pic_hrd_params_present_flag,
            )?);
        }
        if h.vcl_present {
            h.vcl.push(parse_sub_layer_hrd(
                r,
                cpb_cnt_minus1 + 1,
                h.sub_pic_hrd_params_present_flag,
            )?);
        }
    }
    Ok(h)
}

/// Std structures of one HRD: the parameters and the sub-layer arrays.
#[derive(Clone, Debug)]
struct HrdStd {
    hrd: StdVideoH265HrdParameters,
    nal: Vec<StdVideoH265SubLayerHrdParameters>,
    vcl: Vec<StdVideoH265SubLayerHrdParameters>,
}

impl HrdStd {
    fn new(h: &Hrd) -> HrdStd {
        let mut s: StdVideoH265HrdParameters = zeroed();
        let f = &mut s.flags;
        f.set_nal_hrd_parameters_present_flag(h.nal_present.into());
        f.set_vcl_hrd_parameters_present_flag(h.vcl_present.into());
        f.set_sub_pic_hrd_params_present_flag(h.sub_pic_hrd_params_present_flag.into());
        f.set_sub_pic_cpb_params_in_pic_timing_sei_flag(
            h.sub_pic_cpb_params_in_pic_timing_sei_flag.into(),
        );
        f.set_fixed_pic_rate_general_flag(h.fixed_pic_rate_general_flag.into());
        f.set_fixed_pic_rate_within_cvs_flag(h.fixed_pic_rate_within_cvs_flag.into());
        f.set_low_delay_hrd_flag(h.low_delay_hrd_flag.into());
        s.tick_divisor_minus2 = h.tick_divisor_minus2;
        s.du_cpb_removal_delay_increment_length_minus1 =
            h.du_cpb_removal_delay_increment_length_minus1;
        s.dpb_output_delay_du_length_minus1 = h.dpb_output_delay_du_length_minus1;
        s.bit_rate_scale = h.bit_rate_scale;
        s.cpb_size_scale = h.cpb_size_scale;
        s.cpb_size_du_scale = h.cpb_size_du_scale;
        s.initial_cpb_removal_delay_length_minus1 = h.initial_cpb_removal_delay_length_minus1;
        s.au_cpb_removal_delay_length_minus1 = h.au_cpb_removal_delay_length_minus1;
        s.dpb_output_delay_length_minus1 = h.dpb_output_delay_length_minus1;
        s.cpb_cnt_minus1 = h.cpb_cnt_minus1;
        s.elemental_duration_in_tc_minus1 = h.elemental_duration_in_tc_minus1;
        HrdStd {
            hrd: s,
            nal: h.nal.iter().map(SubLayerHrd::to_std).collect(),
            vcl: h.vcl.iter().map(SubLayerHrd::to_std).collect(),
        }
    }

    fn link(&mut self) {
        self.hrd.pSubLayerHrdParametersNal = if self.nal.is_empty() {
            std::ptr::null()
        } else {
            self.nal.as_ptr()
        };
        self.hrd.pSubLayerHrdParametersVcl = if self.vcl.is_empty() {
            std::ptr::null()
        } else {
            self.vcl.as_ptr()
        };
    }
}

/// `sps_max_dec_pic_buffering_minus1` and friends for every sub-layer.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct DpbSizes {
    max_dec_pic_buffering_minus1: [u8; 7],
    max_num_reorder_pics: [u8; 7],
    max_latency_increase_plus1: [u32; 7],
}

impl DpbSizes {
    fn to_std(self) -> StdVideoH265DecPicBufMgr {
        let mut d: StdVideoH265DecPicBufMgr = zeroed();
        d.max_dec_pic_buffering_minus1 = self.max_dec_pic_buffering_minus1;
        d.max_num_reorder_pics = self.max_num_reorder_pics;
        d.max_latency_increase_plus1 = self.max_latency_increase_plus1;
        d
    }
}

/// The sub-layer ordering loop of the VPS and the SPS (prefix "vps_" or
/// "sps_"), with the inference of 7.4.3.1 / 7.4.3.2.1 for the entries
/// not coded (and the entries above the highest sub-layer).
fn parse_ordering(
    r: &mut BitReader<'_, '_>,
    prefix: &str,
    max_sub_layers_minus1: u32,
) -> Result<(bool, DpbSizes), BitstreamError> {
    let present = r.flag(&format!("{prefix}sub_layer_ordering_info_present_flag"))?;
    let mut d = DpbSizes::default();
    let first = if present { 0 } else { max_sub_layers_minus1 };
    for i in first..=max_sub_layers_minus1 {
        let buffering = r.ue_max_i(&format!("{prefix}max_dec_pic_buffering_minus1"), &[i], 15)?;
        let reorder = r.ue_max_i(&format!("{prefix}max_num_reorder_pics"), &[i], buffering)?;
        let latency = r.ue_max_i(
            &format!("{prefix}max_latency_increase_plus1"),
            &[i],
            u32::MAX - 1,
        )?;
        d.max_dec_pic_buffering_minus1[i as usize] = buffering as u8;
        d.max_num_reorder_pics[i as usize] = reorder as u8;
        d.max_latency_increase_plus1[i as usize] = latency;
    }
    let top = max_sub_layers_minus1 as usize;
    for i in 0..7 {
        if (!present && i < top) || i > top {
            d.max_dec_pic_buffering_minus1[i] = d.max_dec_pic_buffering_minus1[top];
            d.max_num_reorder_pics[i] = d.max_num_reorder_pics[top];
            d.max_latency_increase_plus1[i] = d.max_latency_increase_plus1[top];
        }
    }
    Ok((present, d))
}

/// Private parts of a VPS.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
struct VpsRest {
    temporal_id_nesting_flag: bool,
    sub_layer_ordering_info_present_flag: bool,
    ptl: ProfileTierLevel,
    dpb: DpbSizes,
    timing: Option<(u32, u32)>,
    poc_proportional_to_timing_flag: bool,
    num_ticks_poc_diff_one_minus1: u32,
    hrd: Vec<Hrd>,
}

/// A video parameter set (7.3.2.1); the decoders need only its id and the
/// std structure.
#[derive(Clone, PartialEq, Debug)]
pub struct Vps {
    /// `vps_video_parameter_set_id`.
    pub vps_video_parameter_set_id: u8,
    /// `vps_max_sub_layers_minus1` + 1.
    pub vps_max_sub_layers: u8,
    rest: VpsRest,
}

impl Vps {
    fn parse(r: &mut BitReader<'_, '_>) -> Result<Vps, BitstreamError> {
        let vps_video_parameter_set_id = r.f(4, "vps_video_parameter_set_id")? as u8;
        let base_layer_internal = r.flag("vps_base_layer_internal_flag")?;
        r.flag("vps_base_layer_available_flag")?;
        r.f(6, "vps_max_layers_minus1")?;
        let max_sub_layers_minus1 = r.f(3, "vps_max_sub_layers_minus1")?;
        if max_sub_layers_minus1 > 6 {
            return Err(invalid("vps_max_sub_layers_minus1", max_sub_layers_minus1));
        }
        let mut rest = VpsRest {
            temporal_id_nesting_flag: r.flag("vps_temporal_id_nesting_flag")?,
            ..VpsRest::default()
        };
        r.f(16, "vps_reserved_0xffff_16bits")?;
        rest.ptl = parse_ptl(r, max_sub_layers_minus1)?;
        let (present, dpb) = parse_ordering(r, "vps_", max_sub_layers_minus1)?;
        rest.sub_layer_ordering_info_present_flag = present;
        rest.dpb = dpb;
        let max_layer_id = r.f(6, "vps_max_layer_id")?;
        let num_layer_sets_minus1 = r.ue_max("vps_num_layer_sets_minus1", 1023)?;
        for i in 1..=num_layer_sets_minus1 {
            for j in 0..=max_layer_id {
                r.flag_i("layer_id_included_flag", &[i, j])?;
            }
        }
        if r.flag("vps_timing_info_present_flag")? {
            let num = r.f(32, "vps_num_units_in_tick")?;
            let scale = r.f(32, "vps_time_scale")?;
            rest.timing = Some((num, scale));
            rest.poc_proportional_to_timing_flag = r.flag("vps_poc_proportional_to_timing_flag")?;
            if rest.poc_proportional_to_timing_flag {
                rest.num_ticks_poc_diff_one_minus1 =
                    r.ue_max("vps_num_ticks_poc_diff_one_minus1", u32::MAX - 1)?;
            }
            let num_hrd = r.ue_max("vps_num_hrd_parameters", num_layer_sets_minus1 + 1)?;
            for i in 0..num_hrd {
                let min_set = u32::from(!base_layer_internal);
                let set = r.ue_max_i("hrd_layer_set_idx", &[i], num_layer_sets_minus1)?;
                if set < min_set {
                    return Err(invalid("hrd_layer_set_idx", set));
                }
                let common = if i > 0 {
                    r.flag_i("cprms_present_flag", &[i])?
                } else {
                    true
                };
                rest.hrd.push(parse_hrd(r, common, max_sub_layers_minus1)?);
            }
        }
        r.flag("vps_extension_flag")?;
        Ok(Vps {
            vps_video_parameter_set_id,
            vps_max_sub_layers: max_sub_layers_minus1 as u8 + 1,
            rest,
        })
    }

    /// The std structure owner (`StdVideoH265VideoParameterSet` with its
    /// profile-tier-level, DPB management and HRD).
    pub fn to_std(&self) -> VpsStd {
        let rest = &self.rest;
        let mut v: StdVideoH265VideoParameterSet = zeroed();
        v.flags
            .set_vps_temporal_id_nesting_flag(rest.temporal_id_nesting_flag.into());
        v.flags.set_vps_sub_layer_ordering_info_present_flag(
            rest.sub_layer_ordering_info_present_flag.into(),
        );
        v.flags
            .set_vps_timing_info_present_flag(rest.timing.is_some().into());
        v.flags
            .set_vps_poc_proportional_to_timing_flag(rest.poc_proportional_to_timing_flag.into());
        v.vps_video_parameter_set_id = self.vps_video_parameter_set_id;
        v.vps_max_sub_layers_minus1 = self.vps_max_sub_layers - 1;
        if let Some((num, scale)) = rest.timing {
            v.vps_num_units_in_tick = num;
            v.vps_time_scale = scale;
        }
        v.vps_num_ticks_poc_diff_one_minus1 = rest.num_ticks_poc_diff_one_minus1;
        let mut inner = Box::new(VpsStdInner {
            vps: v,
            dpb: rest.dpb.to_std(),
            ptl: rest.ptl.to_std(),
            hrd_params: Vec::new(),
            hrd: rest.hrd.iter().map(HrdStd::new).collect(),
        });
        inner.link();
        VpsStd { inner }
    }
}

/// `scaling_list_data()` results (7.3.4 with 7.4.5): every list resolved,
/// in coded (up-right diagonal) order, as `StdVideoH265ScalingLists`
/// keeps them.
#[derive(Clone, PartialEq, Eq, Debug)]
struct ScalingLists {
    /// `[sizeId][matrixId]`, 16 or 64 entries used.
    lists: [[[u8; 64]; 6]; 4],
    /// DC coefficients of sizeId 2 and 3.
    dc: [[u8; 6]; 2],
}

/// Table 7-6: the default 8×8 lists (intra, inter), coded order.
const DEFAULT_INTRA: [u8; 64] = [
    16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 17, 16, 17, 16, 17, 18, 17, 18, 18, 17, 18, 21, 19, 20,
    21, 20, 19, 21, 24, 22, 22, 24, 24, 22, 22, 24, 25, 25, 27, 30, 27, 25, 25, 29, 31, 35, 35, 31,
    29, 36, 41, 44, 41, 36, 47, 54, 54, 47, 65, 70, 65, 88, 88, 115,
];
const DEFAULT_INTER: [u8; 64] = [
    16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 17, 17, 17, 17, 17, 18, 18, 18, 18, 18, 18, 20, 20, 20,
    20, 20, 20, 20, 24, 24, 24, 24, 24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 28, 28, 28, 28, 28,
    28, 33, 33, 33, 33, 33, 41, 41, 41, 41, 54, 54, 54, 71, 71, 91,
];

impl Default for ScalingLists {
    /// The default lists (table 7-5 and 7-6).
    fn default() -> ScalingLists {
        let mut lists = [[[16u8; 64]; 6]; 4];
        for list in lists.iter_mut().skip(1) {
            for (matrix, l) in list.iter_mut().enumerate() {
                *l = if matrix < 3 {
                    DEFAULT_INTRA
                } else {
                    DEFAULT_INTER
                };
            }
        }
        ScalingLists {
            lists,
            dc: [[16; 6]; 2],
        }
    }
}

impl ScalingLists {
    fn parse(r: &mut BitReader<'_, '_>) -> Result<ScalingLists, BitstreamError> {
        let mut s = ScalingLists::default();
        for size in 0..4u32 {
            let step = if size == 3 { 3 } else { 1 };
            let mut matrix = 0u32;
            while matrix < 6 {
                let (si, mi) = (size as usize, matrix as usize);
                if !r.flag_i("scaling_list_pred_mode_flag", &[size, matrix])? {
                    let max = if size == 3 { matrix / 3 } else { matrix };
                    let delta =
                        r.ue_max_i("scaling_list_pred_matrix_id_delta", &[size, matrix], max)?;
                    if delta == 0 {
                        // The default list (already in place) and DC 16.
                        s.lists[si][mi] = ScalingLists::default().lists[si][mi];
                        if size > 1 {
                            s.dc[si - 2][mi] = 16;
                        }
                    } else {
                        let reference = (matrix - delta * step) as usize;
                        s.lists[si][mi] = s.lists[si][reference];
                        if size > 1 {
                            s.dc[si - 2][mi] = s.dc[si - 2][reference];
                        }
                    }
                } else {
                    let mut next: i32 = 8;
                    let count = if size == 0 { 16 } else { 64 };
                    if size > 1 {
                        let dc = r.se_range_i(
                            "scaling_list_dc_coef_minus8",
                            &[size - 2, matrix],
                            -7,
                            247,
                        )?;
                        next = dc + 8;
                        s.dc[si - 2][mi] = next as u8;
                    }
                    for i in 0..count {
                        let delta = r.se_range_i(
                            "scaling_list_delta_coeff",
                            &[size, matrix, i as u32],
                            -128,
                            127,
                        )?;
                        next = (next + delta + 256) % 256;
                        if next == 0 {
                            return Err(invalid("ScalingList", 0));
                        }
                        s.lists[si][mi][i] = next as u8;
                    }
                }
                matrix += step;
            }
        }
        Ok(s)
    }

    fn to_std(&self) -> StdVideoH265ScalingLists {
        let mut s: StdVideoH265ScalingLists = zeroed();
        for m in 0..6 {
            s.ScalingList4x4[m].copy_from_slice(&self.lists[0][m][..16]);
            s.ScalingList8x8[m] = self.lists[1][m];
            s.ScalingList16x16[m] = self.lists[2][m];
            s.ScalingListDCCoef16x16[m] = self.dc[0][m];
        }
        s.ScalingList32x32[0] = self.lists[3][0];
        s.ScalingList32x32[1] = self.lists[3][3];
        s.ScalingListDCCoef32x32[0] = self.dc[1][0];
        s.ScalingListDCCoef32x32[1] = self.dc[1][3];
        s
    }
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
    neutral_chroma_indication_flag: bool,
    frame_field_info_present_flag: bool,
    default_display_window: Option<[u32; 4]>,
    poc_proportional_to_timing_flag: bool,
    num_ticks_poc_diff_one_minus1: u32,
    hrd: Option<Hrd>,
    bitstream_restriction: Option<BitstreamRestriction>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct BitstreamRestriction {
    tiles_fixed_structure_flag: bool,
    motion_vectors_over_pic_boundaries_flag: bool,
    restricted_ref_pic_lists_flag: bool,
    min_spatial_segmentation_idc: u16,
    max_bytes_per_pic_denom: u8,
    max_bits_per_min_cu_denom: u8,
    log2_max_mv_length_horizontal: u8,
    log2_max_mv_length_vertical: u8,
}

/// `vui_parameters()` (E.2.1).
fn parse_vui(
    r: &mut BitReader<'_, '_>,
    rest: &mut VuiRest,
    max_sub_layers_minus1: u32,
) -> Result<Vui, BitstreamError> {
    let mut vui = Vui {
        colour_primaries: 2,
        transfer_characteristics: 2,
        matrix_coeffs: 2,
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
            vui.matrix_coeffs = r.f(8, "matrix_coefficients")? as u8;
        }
    }
    rest.chroma_loc_info_present_flag = r.flag("chroma_loc_info_present_flag")?;
    if rest.chroma_loc_info_present_flag {
        vui.chroma_sample_loc_type_top_field = r.ue_max("chroma_sample_loc_type_top_field", 5)?;
        rest.chroma_sample_loc_type_bottom_field =
            r.ue_max("chroma_sample_loc_type_bottom_field", 5)?;
    }
    rest.neutral_chroma_indication_flag = r.flag("neutral_chroma_indication_flag")?;
    vui.field_seq_flag = r.flag("field_seq_flag")?;
    rest.frame_field_info_present_flag = r.flag("frame_field_info_present_flag")?;
    if r.flag("default_display_window_flag")? {
        rest.default_display_window = Some([
            r.ue("def_disp_win_left_offset")?,
            r.ue("def_disp_win_right_offset")?,
            r.ue("def_disp_win_top_offset")?,
            r.ue("def_disp_win_bottom_offset")?,
        ]);
    }
    if r.flag("vui_timing_info_present_flag")? {
        let num = r.f(32, "vui_num_units_in_tick")?;
        let scale = r.f(32, "vui_time_scale")?;
        vui.timing = Some((num, scale));
        rest.poc_proportional_to_timing_flag = r.flag("vui_poc_proportional_to_timing_flag")?;
        if rest.poc_proportional_to_timing_flag {
            rest.num_ticks_poc_diff_one_minus1 =
                r.ue_max("vui_num_ticks_poc_diff_one_minus1", u32::MAX - 1)?;
        }
        if r.flag("vui_hrd_parameters_present_flag")? {
            rest.hrd = Some(parse_hrd(r, true, max_sub_layers_minus1)?);
        }
    }
    if r.flag("bitstream_restriction_flag")? {
        rest.bitstream_restriction = Some(BitstreamRestriction {
            tiles_fixed_structure_flag: r.flag("tiles_fixed_structure_flag")?,
            motion_vectors_over_pic_boundaries_flag: r
                .flag("motion_vectors_over_pic_boundaries_flag")?,
            restricted_ref_pic_lists_flag: r.flag("restricted_ref_pic_lists_flag")?,
            min_spatial_segmentation_idc: r.ue_max("min_spatial_segmentation_idc", 4095)? as u16,
            max_bytes_per_pic_denom: r.ue_max("max_bytes_per_pic_denom", 16)? as u8,
            max_bits_per_min_cu_denom: r.ue_max("max_bits_per_min_cu_denom", 16)? as u8,
            log2_max_mv_length_horizontal: r.ue_max("log2_max_mv_length_horizontal", 15)? as u8,
            log2_max_mv_length_vertical: r.ue_max("log2_max_mv_length_vertical", 15)? as u8,
        });
    }
    Ok(vui)
}

/// SPS extension flags and fields (range and screen content).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
struct SpsExtensions {
    present: bool,
    range: bool,
    scc: bool,
    range_flags: [bool; 9],
    sps_curr_pic_ref_enabled_flag: bool,
    palette_mode_enabled_flag: bool,
    palette_max_size: u8,
    delta_palette_max_predictor_size: u8,
    palette_predictor: Option<Vec<Vec<u16>>>,
    motion_vector_resolution_control_idc: u8,
    intra_boundary_filtering_disabled_flag: bool,
}

/// Private parts of an SPS.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
struct SpsRest {
    temporal_id_nesting_flag: bool,
    ptl: ProfileTierLevel,
    sub_layer_ordering_info_present_flag: bool,
    log2_min_luma_coding_block_size_minus3: u8,
    log2_diff_max_min_luma_coding_block_size: u8,
    log2_min_luma_transform_block_size_minus2: u8,
    log2_diff_max_min_luma_transform_block_size: u8,
    max_transform_hierarchy_depth_inter: u8,
    max_transform_hierarchy_depth_intra: u8,
    scaling_list_enabled_flag: bool,
    sps_scaling_list_data_present_flag: bool,
    scaling: ScalingLists,
    amp_enabled_flag: bool,
    sample_adaptive_offset_enabled_flag: bool,
    pcm: Option<[u8; 4]>,
    pcm_loop_filter_disabled_flag: bool,
    st_rps_syntax: Vec<RpsSyntax>,
    strong_intra_smoothing_enabled_flag: bool,
    vui: VuiRest,
    ext: SpsExtensions,
}

/// A sequence parameter set (7.3.2.2).
#[derive(Clone, PartialEq, Debug)]
pub struct Sps {
    /// `sps_video_parameter_set_id`.
    pub sps_video_parameter_set_id: u8,
    /// `sps_max_sub_layers_minus1` + 1.
    pub sps_max_sub_layers: u8,
    /// `sps_seq_parameter_set_id` (0 to 15).
    pub sps_seq_parameter_set_id: u8,
    /// `general_profile_idc`.
    pub general_profile_idc: u8,
    /// `general_level_idc`.
    pub general_level_idc: u8,
    /// `chroma_format_idc`.
    pub chroma_format_idc: u8,
    /// `separate_colour_plane_flag`.
    pub separate_colour_plane_flag: bool,
    /// `pic_width_in_luma_samples`.
    pub pic_width_in_luma_samples: u32,
    /// `pic_height_in_luma_samples`.
    pub pic_height_in_luma_samples: u32,
    /// `conf_win_left_offset`, `right`, `top`, `bottom` (chroma units);
    /// `None` without `conformance_window_flag`.
    pub conformance_window: Option<[u32; 4]>,
    /// `bit_depth_luma_minus8` + 8.
    pub bit_depth_luma: u8,
    /// `bit_depth_chroma_minus8` + 8.
    pub bit_depth_chroma: u8,
    /// `log2_max_pic_order_cnt_lsb_minus4` + 4.
    pub log2_max_pic_order_cnt_lsb: u8,
    /// `sps_max_dec_pic_buffering_minus1[i]` + 1 for every sub-layer
    /// (entries below the coded ones inferred as 7.4.3.2.1 says).
    pub sps_max_dec_pic_buffering: [u32; 7],
    /// `sps_max_num_reorder_pics[i]`.
    pub sps_max_num_reorder_pics: [u32; 7],
    /// `sps_max_latency_increase_plus1[i]`.
    pub sps_max_latency_increase_plus1: [u32; 7],
    /// The SPS's short-term RPS candidates (`num_short_term_ref_pic_sets`
    /// entries).
    pub short_term_ref_pic_sets: Vec<ShortTermRps>,
    /// `long_term_ref_pics_present_flag`.
    pub long_term_ref_pics_present_flag: bool,
    /// `lt_ref_pic_poc_lsb_sps[i]`.
    pub lt_ref_pic_poc_lsb_sps: Vec<u32>,
    /// `used_by_curr_pic_lt_sps_flag[i]`.
    pub used_by_curr_pic_lt_sps_flag: Vec<bool>,
    /// `sps_temporal_mvp_enabled_flag`.
    pub sps_temporal_mvp_enabled_flag: bool,
    /// The VUI, when `vui_parameters_present_flag`.
    pub vui: Option<Vui>,
    rest: SpsRest,
}

impl Sps {
    fn parse(r: &mut BitReader<'_, '_>) -> Result<Sps, BitstreamError> {
        let sps_video_parameter_set_id = r.f(4, "sps_video_parameter_set_id")? as u8;
        let max_sub_layers_minus1 = r.f(3, "sps_max_sub_layers_minus1")?;
        if max_sub_layers_minus1 > 6 {
            return Err(invalid("sps_max_sub_layers_minus1", max_sub_layers_minus1));
        }
        let mut rest = SpsRest {
            temporal_id_nesting_flag: r.flag("sps_temporal_id_nesting_flag")?,
            ..SpsRest::default()
        };
        rest.ptl = parse_ptl(r, max_sub_layers_minus1)?;
        let sps_seq_parameter_set_id = r.ue_max("sps_seq_parameter_set_id", 15)? as u8;
        let chroma_format_idc = r.ue_max("chroma_format_idc", 3)? as u8;
        let separate_colour_plane_flag = if chroma_format_idc == 3 {
            r.flag("separate_colour_plane_flag")?
        } else {
            false
        };
        let pic_width_in_luma_samples = r.ue_max("pic_width_in_luma_samples", 16888)?;
        let pic_height_in_luma_samples = r.ue_max("pic_height_in_luma_samples", 16888)?;
        let conformance_window = if r.flag("conformance_window_flag")? {
            Some([
                r.ue("conf_win_left_offset")?,
                r.ue("conf_win_right_offset")?,
                r.ue("conf_win_top_offset")?,
                r.ue("conf_win_bottom_offset")?,
            ])
        } else {
            None
        };
        let bit_depth_luma = r.ue_max("bit_depth_luma_minus8", 8)? as u8 + 8;
        let bit_depth_chroma = r.ue_max("bit_depth_chroma_minus8", 8)? as u8 + 8;
        let log2_max_pic_order_cnt_lsb =
            r.ue_max("log2_max_pic_order_cnt_lsb_minus4", 12)? as u8 + 4;
        let (present, dpb) = parse_ordering(r, "sps_", max_sub_layers_minus1)?;
        rest.sub_layer_ordering_info_present_flag = present;
        rest.log2_min_luma_coding_block_size_minus3 =
            r.ue_max("log2_min_luma_coding_block_size_minus3", 3)? as u8;
        let min_cb = u32::from(rest.log2_min_luma_coding_block_size_minus3) + 3;
        rest.log2_diff_max_min_luma_coding_block_size =
            r.ue_max("log2_diff_max_min_luma_coding_block_size", 6 - min_cb)? as u8;
        let ctb = min_cb + u32::from(rest.log2_diff_max_min_luma_coding_block_size);
        rest.log2_min_luma_transform_block_size_minus2 =
            r.ue_max("log2_min_luma_transform_block_size_minus2", min_cb - 3)? as u8;
        let min_tb = u32::from(rest.log2_min_luma_transform_block_size_minus2) + 2;
        rest.log2_diff_max_min_luma_transform_block_size = r.ue_max(
            "log2_diff_max_min_luma_transform_block_size",
            ctb.min(5) - min_tb,
        )? as u8;
        rest.max_transform_hierarchy_depth_inter =
            r.ue_max("max_transform_hierarchy_depth_inter", ctb - min_tb)? as u8;
        rest.max_transform_hierarchy_depth_intra =
            r.ue_max("max_transform_hierarchy_depth_intra", ctb - min_tb)? as u8;
        let min_cb_size = 1u32 << min_cb;
        if pic_width_in_luma_samples == 0
            || pic_height_in_luma_samples == 0
            || !pic_width_in_luma_samples.is_multiple_of(min_cb_size)
            || !pic_height_in_luma_samples.is_multiple_of(min_cb_size)
        {
            return Err(invalid(
                "pic_width_in_luma_samples",
                format!("{pic_width_in_luma_samples}x{pic_height_in_luma_samples}"),
            ));
        }
        rest.scaling_list_enabled_flag = r.flag("scaling_list_enabled_flag")?;
        if rest.scaling_list_enabled_flag {
            rest.sps_scaling_list_data_present_flag =
                r.flag("sps_scaling_list_data_present_flag")?;
            if rest.sps_scaling_list_data_present_flag {
                rest.scaling = ScalingLists::parse(r)?;
            }
        }
        rest.amp_enabled_flag = r.flag("amp_enabled_flag")?;
        rest.sample_adaptive_offset_enabled_flag = r.flag("sample_adaptive_offset_enabled_flag")?;
        if r.flag("pcm_enabled_flag")? {
            let luma = r.f(4, "pcm_sample_bit_depth_luma_minus1")? as u8;
            let chroma = r.f(4, "pcm_sample_bit_depth_chroma_minus1")? as u8;
            let min = r.ue_max("log2_min_pcm_luma_coding_block_size_minus3", 2)? as u8;
            let diff = r.ue_max("log2_diff_max_min_pcm_luma_coding_block_size", 2)? as u8;
            rest.pcm = Some([luma, chroma, min, diff]);
            rest.pcm_loop_filter_disabled_flag = r.flag("pcm_loop_filter_disabled_flag")?;
        }
        let num_sets = r.ue_max("num_short_term_ref_pic_sets", 64)?;
        let top_buffering =
            u32::from(dpb.max_dec_pic_buffering_minus1[max_sub_layers_minus1 as usize]);
        let mut short_term_ref_pic_sets = Vec::with_capacity(num_sets as usize);
        for i in 0..num_sets {
            let (rps, syntax, _) =
                parse_st_rps(r, i, num_sets, &short_term_ref_pic_sets, top_buffering)?;
            short_term_ref_pic_sets.push(rps);
            rest.st_rps_syntax.push(syntax);
        }
        let long_term_ref_pics_present_flag = r.flag("long_term_ref_pics_present_flag")?;
        let mut lt_ref_pic_poc_lsb_sps = Vec::new();
        let mut used_by_curr_pic_lt_sps_flag = Vec::new();
        if long_term_ref_pics_present_flag {
            let n = r.ue_max("num_long_term_ref_pics_sps", 32)?;
            for i in 0..n {
                lt_ref_pic_poc_lsb_sps.push(r.fi(
                    u32::from(log2_max_pic_order_cnt_lsb),
                    "lt_ref_pic_poc_lsb_sps",
                    &[i],
                )?);
                used_by_curr_pic_lt_sps_flag.push(r.flag_i("used_by_curr_pic_lt_sps_flag", &[i])?);
            }
        }
        let sps_temporal_mvp_enabled_flag = r.flag("sps_temporal_mvp_enabled_flag")?;
        rest.strong_intra_smoothing_enabled_flag = r.flag("strong_intra_smoothing_enabled_flag")?;
        let vui = if r.flag("vui_parameters_present_flag")? {
            Some(parse_vui(r, &mut rest.vui, max_sub_layers_minus1)?)
        } else {
            None
        };
        let ext = &mut rest.ext;
        ext.present = r.flag("sps_extension_present_flag")?;
        if ext.present {
            ext.range = r.flag("sps_range_extension_flag")?;
            let multilayer = r.flag("sps_multilayer_extension_flag")?;
            let three_d = r.flag("sps_3d_extension_flag")?;
            ext.scc = r.flag("sps_scc_extension_flag")?;
            r.f(4, "sps_extension_4bits")?;
            if ext.range {
                for (i, name) in [
                    "transform_skip_rotation_enabled_flag",
                    "transform_skip_context_enabled_flag",
                    "implicit_rdpcm_enabled_flag",
                    "explicit_rdpcm_enabled_flag",
                    "extended_precision_processing_flag",
                    "intra_smoothing_disabled_flag",
                    "high_precision_offsets_enabled_flag",
                    "persistent_rice_adaptation_enabled_flag",
                    "cabac_bypass_alignment_enabled_flag",
                ]
                .into_iter()
                .enumerate()
                {
                    ext.range_flags[i] = r.flag(name)?;
                }
            }
            // The multilayer and 3D extensions belong to other layers; the
            // screen content extension after them is then not reached.
            if ext.scc && !multilayer && !three_d {
                ext.sps_curr_pic_ref_enabled_flag = r.flag("sps_curr_pic_ref_enabled_flag")?;
                ext.palette_mode_enabled_flag = r.flag("palette_mode_enabled_flag")?;
                if ext.palette_mode_enabled_flag {
                    ext.palette_max_size = r.ue_max("palette_max_size", 64)? as u8;
                    ext.delta_palette_max_predictor_size =
                        r.ue_max("delta_palette_max_predictor_size", 128)? as u8;
                    if r.flag("sps_palette_predictor_initializers_present_flag")? {
                        let n = r.ue_max("sps_num_palette_predictor_initializers_minus1", 127)? + 1;
                        let comps = if chroma_format_idc == 0 { 1 } else { 3 };
                        let mut table = Vec::with_capacity(comps);
                        for comp in 0..comps as u32 {
                            let depth = if comp == 0 {
                                bit_depth_luma
                            } else {
                                bit_depth_chroma
                            };
                            let mut entries = Vec::with_capacity(n as usize);
                            for i in 0..n {
                                entries.push(r.fi(
                                    u32::from(depth),
                                    "sps_palette_predictor_initializer",
                                    &[comp, i],
                                )? as u16);
                            }
                            table.push(entries);
                        }
                        ext.palette_predictor = Some(table);
                    }
                }
                ext.motion_vector_resolution_control_idc =
                    r.f(2, "motion_vector_resolution_control_idc")? as u8;
                ext.intra_boundary_filtering_disabled_flag =
                    r.flag("intra_boundary_filtering_disabled_flag")?;
            }
        }
        let mut sps_max_dec_pic_buffering = [0; 7];
        let mut sps_max_num_reorder_pics = [0; 7];
        let mut sps_max_latency_increase_plus1 = [0; 7];
        for i in 0..7 {
            sps_max_dec_pic_buffering[i] = u32::from(dpb.max_dec_pic_buffering_minus1[i]) + 1;
            sps_max_num_reorder_pics[i] = u32::from(dpb.max_num_reorder_pics[i]);
            sps_max_latency_increase_plus1[i] = dpb.max_latency_increase_plus1[i];
        }
        let sps = Sps {
            sps_video_parameter_set_id,
            sps_max_sub_layers: max_sub_layers_minus1 as u8 + 1,
            sps_seq_parameter_set_id,
            general_profile_idc: rest.ptl.general_profile_idc,
            general_level_idc: rest.ptl.general_level_idc,
            chroma_format_idc,
            separate_colour_plane_flag,
            pic_width_in_luma_samples,
            pic_height_in_luma_samples,
            conformance_window,
            bit_depth_luma,
            bit_depth_chroma,
            log2_max_pic_order_cnt_lsb,
            sps_max_dec_pic_buffering,
            sps_max_num_reorder_pics,
            sps_max_latency_increase_plus1,
            short_term_ref_pic_sets,
            long_term_ref_pics_present_flag,
            lt_ref_pic_poc_lsb_sps,
            used_by_curr_pic_lt_sps_flag,
            sps_temporal_mvp_enabled_flag,
            vui,
            rest,
        };
        if let Some([l, rgt, t, b]) = sps.conformance_window {
            let (sx, sy) = sps.sub_wh();
            let x = u64::from(l) + u64::from(rgt);
            let y = u64::from(t) + u64::from(b);
            if x * u64::from(sx) >= u64::from(pic_width_in_luma_samples)
                || y * u64::from(sy) >= u64::from(pic_height_in_luma_samples)
            {
                return Err(invalid("conf_win_offset", format!("{l},{rgt},{t},{b}")));
            }
        }
        Ok(sps)
    }

    /// `SubWidthC`, `SubHeightC` (table 6-1).
    fn sub_wh(&self) -> (u32, u32) {
        if self.separate_colour_plane_flag {
            return (1, 1);
        }
        match self.chroma_format_idc {
            1 => (2, 2),
            2 => (2, 1),
            _ => (1, 1),
        }
    }

    /// `ChromaArrayType`.
    fn chroma_array_type(&self) -> u8 {
        if self.separate_colour_plane_flag {
            0
        } else {
            self.chroma_format_idc
        }
    }

    /// `CtbLog2SizeY`.
    fn ctb_log2(&self) -> u32 {
        u32::from(self.rest.log2_min_luma_coding_block_size_minus3)
            + 3
            + u32::from(self.rest.log2_diff_max_min_luma_coding_block_size)
    }

    /// `PicWidthInCtbsY`, `PicHeightInCtbsY`.
    fn pic_size_in_ctbs(&self) -> (u32, u32) {
        let ctb = 1u32 << self.ctb_log2();
        (
            self.pic_width_in_luma_samples.div_ceil(ctb),
            self.pic_height_in_luma_samples.div_ceil(ctb),
        )
    }

    /// The visible rectangle `(x, y, width, height)` after the conformance
    /// window (scaled by `SubWidthC`/`SubHeightC`).
    pub fn visible_rect(&self) -> (u32, u32, u32, u32) {
        let (w, h) = (
            self.pic_width_in_luma_samples,
            self.pic_height_in_luma_samples,
        );
        let Some([l, r, t, b]) = self.conformance_window else {
            return (0, 0, w, h);
        };
        let (sx, sy) = self.sub_wh();
        (
            l.saturating_mul(sx).min(w),
            t.saturating_mul(sy).min(h),
            w.saturating_sub(l.saturating_add(r).saturating_mul(sx)),
            h.saturating_sub(t.saturating_add(b).saturating_mul(sy)),
        )
    }

    /// `sps_max_dec_pic_buffering` of the highest sub-layer.
    pub fn max_dec_pic_buffering(&self) -> u32 {
        self.sps_max_dec_pic_buffering[usize::from(self.sps_max_sub_layers - 1)]
    }

    /// `sps_max_num_reorder_pics` of the highest sub-layer.
    pub fn max_num_reorder_pics(&self) -> u32 {
        self.sps_max_num_reorder_pics[usize::from(self.sps_max_sub_layers - 1)]
    }

    /// `SpsMaxLatencyPictures` of the highest sub-layer
    /// (`sps_max_num_reorder_pics + sps_max_latency_increase_plus1 − 1`),
    /// `None` when `sps_max_latency_increase_plus1` is 0.
    pub fn max_latency_pictures(&self) -> Option<u32> {
        let top = usize::from(self.sps_max_sub_layers - 1);
        let plus1 = self.sps_max_latency_increase_plus1[top];
        (plus1 != 0).then(|| self.sps_max_num_reorder_pics[top] + plus1 - 1)
    }

    /// The colour description from the VUI.
    pub fn color(&self) -> ColorInfo {
        let Some(vui) = self.vui else {
            return ColorInfo::UNSPECIFIED;
        };
        ColorInfo {
            primaries: ColorPrimaries::from_h273(vui.colour_primaries),
            transfer: TransferCharacteristics::from_h273(vui.transfer_characteristics),
            matrix: MatrixCoefficients::from_h273(vui.matrix_coeffs),
            full_range: vui.video_full_range_flag,
            chroma_location: ChromaLocation::from_sample_loc_type(
                vui.chroma_sample_loc_type_top_field,
            )
            .unwrap_or_default(),
        }
    }

    /// The stream format (`interlaced` = the VUI's `field_seq_flag`).
    pub fn format(&self) -> StreamFormat {
        StreamFormat {
            codec: Codec::H265,
            profile: self.general_profile_idc,
            level: self.general_level_idc,
            bit_depth: self.bit_depth_luma,
            chroma_format: match self.chroma_format_idc {
                0 => ChromaFormat::Monochrome,
                1 => ChromaFormat::Yuv420,
                2 => ChromaFormat::Yuv422,
                _ => ChromaFormat::Yuv444,
            },
            coded_width: self.pic_width_in_luma_samples,
            coded_height: self.pic_height_in_luma_samples,
            interlaced: self.vui.is_some_and(|v| v.field_seq_flag),
        }
    }

    /// The std structure owner (`StdVideoH265SequenceParameterSet` with
    /// profile-tier-level, DPB management, scaling lists, short-term RPS
    /// candidates, long-term pictures, VUI).
    pub fn to_std(&self) -> SpsStd {
        let rest = &self.rest;
        let mut s: StdVideoH265SequenceParameterSet = zeroed();
        let f = &mut s.flags;
        f.set_sps_temporal_id_nesting_flag(rest.temporal_id_nesting_flag.into());
        f.set_separate_colour_plane_flag(self.separate_colour_plane_flag.into());
        f.set_conformance_window_flag(self.conformance_window.is_some().into());
        f.set_sps_sub_layer_ordering_info_present_flag(
            rest.sub_layer_ordering_info_present_flag.into(),
        );
        f.set_scaling_list_enabled_flag(rest.scaling_list_enabled_flag.into());
        f.set_sps_scaling_list_data_present_flag(rest.sps_scaling_list_data_present_flag.into());
        f.set_amp_enabled_flag(rest.amp_enabled_flag.into());
        f.set_sample_adaptive_offset_enabled_flag(rest.sample_adaptive_offset_enabled_flag.into());
        f.set_pcm_enabled_flag(rest.pcm.is_some().into());
        f.set_pcm_loop_filter_disabled_flag(rest.pcm_loop_filter_disabled_flag.into());
        f.set_long_term_ref_pics_present_flag(self.long_term_ref_pics_present_flag.into());
        f.set_sps_temporal_mvp_enabled_flag(self.sps_temporal_mvp_enabled_flag.into());
        f.set_strong_intra_smoothing_enabled_flag(rest.strong_intra_smoothing_enabled_flag.into());
        f.set_vui_parameters_present_flag(self.vui.is_some().into());
        let ext = &rest.ext;
        f.set_sps_extension_present_flag(ext.present.into());
        f.set_sps_range_extension_flag(ext.range.into());
        let rf = ext.range_flags.map(u32::from);
        f.set_transform_skip_rotation_enabled_flag(rf[0]);
        f.set_transform_skip_context_enabled_flag(rf[1]);
        f.set_implicit_rdpcm_enabled_flag(rf[2]);
        f.set_explicit_rdpcm_enabled_flag(rf[3]);
        f.set_extended_precision_processing_flag(rf[4]);
        f.set_intra_smoothing_disabled_flag(rf[5]);
        f.set_high_precision_offsets_enabled_flag(rf[6]);
        f.set_persistent_rice_adaptation_enabled_flag(rf[7]);
        f.set_cabac_bypass_alignment_enabled_flag(rf[8]);
        f.set_sps_scc_extension_flag(ext.scc.into());
        f.set_sps_curr_pic_ref_enabled_flag(ext.sps_curr_pic_ref_enabled_flag.into());
        f.set_palette_mode_enabled_flag(ext.palette_mode_enabled_flag.into());
        f.set_sps_palette_predictor_initializers_present_flag(
            ext.palette_predictor.is_some().into(),
        );
        f.set_intra_boundary_filtering_disabled_flag(
            ext.intra_boundary_filtering_disabled_flag.into(),
        );
        s.chroma_format_idc = u32::from(self.chroma_format_idc);
        s.pic_width_in_luma_samples = self.pic_width_in_luma_samples;
        s.pic_height_in_luma_samples = self.pic_height_in_luma_samples;
        s.sps_video_parameter_set_id = self.sps_video_parameter_set_id;
        s.sps_max_sub_layers_minus1 = self.sps_max_sub_layers - 1;
        s.sps_seq_parameter_set_id = self.sps_seq_parameter_set_id;
        s.bit_depth_luma_minus8 = self.bit_depth_luma - 8;
        s.bit_depth_chroma_minus8 = self.bit_depth_chroma - 8;
        s.log2_max_pic_order_cnt_lsb_minus4 = self.log2_max_pic_order_cnt_lsb - 4;
        s.log2_min_luma_coding_block_size_minus3 = rest.log2_min_luma_coding_block_size_minus3;
        s.log2_diff_max_min_luma_coding_block_size = rest.log2_diff_max_min_luma_coding_block_size;
        s.log2_min_luma_transform_block_size_minus2 =
            rest.log2_min_luma_transform_block_size_minus2;
        s.log2_diff_max_min_luma_transform_block_size =
            rest.log2_diff_max_min_luma_transform_block_size;
        s.max_transform_hierarchy_depth_inter = rest.max_transform_hierarchy_depth_inter;
        s.max_transform_hierarchy_depth_intra = rest.max_transform_hierarchy_depth_intra;
        s.num_short_term_ref_pic_sets = self.short_term_ref_pic_sets.len() as u8;
        s.num_long_term_ref_pics_sps = self.lt_ref_pic_poc_lsb_sps.len() as u8;
        if let Some([luma, chroma, min, diff]) = rest.pcm {
            s.pcm_sample_bit_depth_luma_minus1 = luma;
            s.pcm_sample_bit_depth_chroma_minus1 = chroma;
            s.log2_min_pcm_luma_coding_block_size_minus3 = min;
            s.log2_diff_max_min_pcm_luma_coding_block_size = diff;
        }
        s.palette_max_size = ext.palette_max_size;
        s.delta_palette_max_predictor_size = ext.delta_palette_max_predictor_size;
        s.motion_vector_resolution_control_idc = ext.motion_vector_resolution_control_idc;
        if let Some(table) = &ext.palette_predictor {
            s.sps_num_palette_predictor_initializers_minus1 =
                table.first().map_or(0, |e| e.len().saturating_sub(1)) as u8;
        }
        if let Some([l, r, t, b]) = self.conformance_window {
            s.conf_win_left_offset = l;
            s.conf_win_right_offset = r;
            s.conf_win_top_offset = t;
            s.conf_win_bottom_offset = b;
        }
        let mut dpb = DpbSizes::default();
        for i in 0..7 {
            dpb.max_dec_pic_buffering_minus1[i] = (self.sps_max_dec_pic_buffering[i] - 1) as u8;
            dpb.max_num_reorder_pics[i] = self.sps_max_num_reorder_pics[i] as u8;
            dpb.max_latency_increase_plus1[i] = self.sps_max_latency_increase_plus1[i];
        }
        let st_rps = self
            .short_term_ref_pic_sets
            .iter()
            .zip(&rest.st_rps_syntax)
            .map(|(rps, syntax)| st_rps_std(rps, syntax))
            .collect();
        let mut lt: StdVideoH265LongTermRefPicsSps = zeroed();
        for (i, (&lsb, &used)) in self
            .lt_ref_pic_poc_lsb_sps
            .iter()
            .zip(&self.used_by_curr_pic_lt_sps_flag)
            .enumerate()
        {
            lt.lt_ref_pic_poc_lsb_sps[i] = lsb;
            if used {
                lt.used_by_curr_pic_lt_sps_flag |= 1 << i;
            }
        }
        let (vui, hrd) = match &self.vui {
            Some(v) => {
                let (vui, hrd) = self.vui_std(v);
                (Some(vui), hrd)
            }
            None => (None, None),
        };
        let scaling = rest
            .scaling_list_enabled_flag
            .then(|| rest.scaling.to_std());
        let mut inner = Box::new(SpsStdInner {
            sps: s,
            ptl: rest.ptl.to_std(),
            dpb: dpb.to_std(),
            has_scaling: scaling.is_some(),
            scaling: scaling.unwrap_or_else(zeroed),
            st_rps,
            has_lt: self.long_term_ref_pics_present_flag,
            lt,
            has_vui: vui.is_some(),
            vui: vui.unwrap_or_else(zeroed),
            hrd,
            palette: ext.palette_predictor.as_ref().map(|t| palette_std(t)),
        });
        inner.link();
        SpsStd { inner }
    }

    fn vui_std(&self, vui: &Vui) -> (StdVideoH265SequenceParameterSetVui, Option<HrdStd>) {
        let rest = &self.rest.vui;
        let mut v: StdVideoH265SequenceParameterSetVui = zeroed();
        let f = &mut v.flags;
        f.set_aspect_ratio_info_present_flag(rest.aspect_ratio_info_present_flag.into());
        f.set_overscan_info_present_flag(rest.overscan_info_present_flag.into());
        f.set_overscan_appropriate_flag(rest.overscan_appropriate_flag.into());
        f.set_video_signal_type_present_flag(rest.video_signal_type_present_flag.into());
        f.set_video_full_range_flag(vui.video_full_range_flag.into());
        f.set_colour_description_present_flag(rest.colour_description_present_flag.into());
        f.set_chroma_loc_info_present_flag(rest.chroma_loc_info_present_flag.into());
        f.set_neutral_chroma_indication_flag(rest.neutral_chroma_indication_flag.into());
        f.set_field_seq_flag(vui.field_seq_flag.into());
        f.set_frame_field_info_present_flag(rest.frame_field_info_present_flag.into());
        f.set_default_display_window_flag(rest.default_display_window.is_some().into());
        f.set_vui_timing_info_present_flag(vui.timing.is_some().into());
        f.set_vui_poc_proportional_to_timing_flag(rest.poc_proportional_to_timing_flag.into());
        f.set_vui_hrd_parameters_present_flag(rest.hrd.is_some().into());
        f.set_bitstream_restriction_flag(rest.bitstream_restriction.is_some().into());
        if let Some(b) = rest.bitstream_restriction {
            f.set_tiles_fixed_structure_flag(b.tiles_fixed_structure_flag.into());
            f.set_motion_vectors_over_pic_boundaries_flag(
                b.motion_vectors_over_pic_boundaries_flag.into(),
            );
            f.set_restricted_ref_pic_lists_flag(b.restricted_ref_pic_lists_flag.into());
            v.min_spatial_segmentation_idc = b.min_spatial_segmentation_idc;
            v.max_bytes_per_pic_denom = b.max_bytes_per_pic_denom;
            v.max_bits_per_min_cu_denom = b.max_bits_per_min_cu_denom;
            v.log2_max_mv_length_horizontal = b.log2_max_mv_length_horizontal;
            v.log2_max_mv_length_vertical = b.log2_max_mv_length_vertical;
        }
        v.aspect_ratio_idc = u32::from(rest.aspect_ratio_idc);
        v.sar_width = rest.sar.0;
        v.sar_height = rest.sar.1;
        v.video_format = rest.video_format;
        v.colour_primaries = vui.colour_primaries;
        v.transfer_characteristics = vui.transfer_characteristics;
        v.matrix_coeffs = vui.matrix_coeffs;
        v.chroma_sample_loc_type_top_field = vui.chroma_sample_loc_type_top_field as u8;
        v.chroma_sample_loc_type_bottom_field = rest.chroma_sample_loc_type_bottom_field as u8;
        if let Some([l, r, t, b]) = rest.default_display_window {
            v.def_disp_win_left_offset = l.min(0xffff) as u16;
            v.def_disp_win_right_offset = r.min(0xffff) as u16;
            v.def_disp_win_top_offset = t.min(0xffff) as u16;
            v.def_disp_win_bottom_offset = b.min(0xffff) as u16;
        }
        if let Some((num, scale)) = vui.timing {
            v.vui_num_units_in_tick = num;
            v.vui_time_scale = scale;
        }
        v.vui_num_ticks_poc_diff_one_minus1 = rest.num_ticks_poc_diff_one_minus1;
        (v, rest.hrd.as_ref().map(HrdStd::new))
    }
}

/// `StdVideoH265ShortTermRefPicSet` of a set: the inter prediction syntax
/// and the derived explicit lists.
fn st_rps_std(rps: &ShortTermRps, syntax: &RpsSyntax) -> StdVideoH265ShortTermRefPicSet {
    let mut s: StdVideoH265ShortTermRefPicSet = zeroed();
    s.flags
        .set_inter_ref_pic_set_prediction_flag(rps.inter_ref_pic_set_prediction_flag.into());
    s.flags.set_delta_rps_sign(syntax.delta_rps_sign.into());
    s.delta_idx_minus1 = syntax.delta_idx_minus1;
    s.use_delta_flag = syntax.use_delta_flag as u16;
    s.abs_delta_rps_minus1 = syntax.abs_delta_rps_minus1 as u16;
    s.used_by_curr_pic_flag = syntax.used_by_curr_pic_flag as u16;
    s.num_negative_pics = rps.num_negative_pics as u8;
    s.num_positive_pics = rps.num_positive_pics as u8;
    let mut previous = 0;
    for (i, (&d, &used)) in rps
        .delta_poc_s0
        .iter()
        .zip(&rps.used_by_curr_pic_s0)
        .enumerate()
        .take(16)
    {
        s.delta_poc_s0_minus1[i] = (previous - d - 1) as u16;
        previous = d;
        if used {
            s.used_by_curr_pic_s0_flag |= 1 << i;
        }
    }
    previous = 0;
    for (i, (&d, &used)) in rps
        .delta_poc_s1
        .iter()
        .zip(&rps.used_by_curr_pic_s1)
        .enumerate()
        .take(16)
    {
        s.delta_poc_s1_minus1[i] = (d - previous - 1) as u16;
        previous = d;
        if used {
            s.used_by_curr_pic_s1_flag |= 1 << i;
        }
    }
    s
}

/// `StdVideoH265PredictorPaletteEntries` of a predictor table.
fn palette_std(table: &[Vec<u16>]) -> StdVideoH265PredictorPaletteEntries {
    let mut p: StdVideoH265PredictorPaletteEntries = zeroed();
    for (comp, entries) in table.iter().enumerate().take(3) {
        for (i, &e) in entries.iter().enumerate().take(128) {
            p.PredictorPaletteEntries[comp][i] = e;
        }
    }
    p
}

/// Private parts of a PPS.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
struct PpsRest {
    sign_data_hiding_enabled_flag: bool,
    cabac_init_present_flag: bool,
    num_ref_idx_l0_default_active_minus1: u8,
    num_ref_idx_l1_default_active_minus1: u8,
    init_qp_minus26: i32,
    constrained_intra_pred_flag: bool,
    transform_skip_enabled_flag: bool,
    cu_qp_delta_enabled_flag: bool,
    diff_cu_qp_delta_depth: u8,
    pps_cb_qp_offset: i32,
    pps_cr_qp_offset: i32,
    pps_slice_chroma_qp_offsets_present_flag: bool,
    weighted_pred_flag: bool,
    weighted_bipred_flag: bool,
    transquant_bypass_enabled_flag: bool,
    num_tile_columns_minus1: u8,
    num_tile_rows_minus1: u8,
    uniform_spacing_flag: bool,
    column_width_minus1: Vec<u16>,
    row_height_minus1: Vec<u16>,
    loop_filter_across_tiles_enabled_flag: bool,
    pps_loop_filter_across_slices_enabled_flag: bool,
    deblocking_filter_control_present_flag: bool,
    deblocking_filter_override_enabled_flag: bool,
    pps_deblocking_filter_disabled_flag: bool,
    pps_beta_offset_div2: i32,
    pps_tc_offset_div2: i32,
    pps_scaling_list_data_present_flag: bool,
    scaling: ScalingLists,
    lists_modification_present_flag: bool,
    log2_parallel_merge_level_minus2: u8,
    slice_segment_header_extension_present_flag: bool,
    pps_extension_present_flag: bool,
    range: bool,
    log2_max_transform_skip_block_size_minus2: u8,
    cross_component_prediction_enabled_flag: bool,
    chroma_qp_offset_list_enabled_flag: bool,
    diff_cu_chroma_qp_offset_depth: u8,
    chroma_qp_offset_list_len_minus1: u8,
    cb_qp_offset_list: [i8; 6],
    cr_qp_offset_list: [i8; 6],
    log2_sao_offset_scale_luma: u8,
    log2_sao_offset_scale_chroma: u8,
    pps_curr_pic_ref_enabled_flag: bool,
    residual_adaptive_colour_transform_enabled_flag: bool,
    pps_slice_act_qp_offsets_present_flag: bool,
    act_offsets: [i8; 3],
    palette: Option<PpsPalette>,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
struct PpsPalette {
    monochrome_palette_flag: bool,
    luma_bit_depth_entry_minus8: u8,
    chroma_bit_depth_entry_minus8: u8,
    entries: Vec<Vec<u16>>,
}

/// A picture parameter set (7.3.2.3).
#[derive(Clone, PartialEq, Debug)]
pub struct Pps {
    /// `pps_pic_parameter_set_id` (0 to 63).
    pub pps_pic_parameter_set_id: u8,
    /// `pps_seq_parameter_set_id`.
    pub pps_seq_parameter_set_id: u8,
    /// `dependent_slice_segments_enabled_flag`.
    pub dependent_slice_segments_enabled_flag: bool,
    /// `output_flag_present_flag`.
    pub output_flag_present_flag: bool,
    /// `num_extra_slice_header_bits`.
    pub num_extra_slice_header_bits: u8,
    /// `tiles_enabled_flag`.
    pub tiles_enabled_flag: bool,
    /// `entropy_coding_sync_enabled_flag`.
    pub entropy_coding_sync_enabled_flag: bool,
    rest: PpsRest,
}

impl Pps {
    fn parse(r: &mut BitReader<'_, '_>, sets: &ParameterSets) -> Result<Pps, BitstreamError> {
        let pps_pic_parameter_set_id = r.ue_max("pps_pic_parameter_set_id", 63)? as u8;
        let pps_seq_parameter_set_id = r.ue_max("pps_seq_parameter_set_id", 15)? as u8;
        let sps = sets.sps(pps_seq_parameter_set_id);
        let dependent_slice_segments_enabled_flag =
            r.flag("dependent_slice_segments_enabled_flag")?;
        let output_flag_present_flag = r.flag("output_flag_present_flag")?;
        let num_extra_slice_header_bits = r.f(3, "num_extra_slice_header_bits")? as u8;
        let mut p = PpsRest {
            sign_data_hiding_enabled_flag: r.flag("sign_data_hiding_enabled_flag")?,
            cabac_init_present_flag: r.flag("cabac_init_present_flag")?,
            num_ref_idx_l0_default_active_minus1: r
                .ue_max("num_ref_idx_l0_default_active_minus1", 14)?
                as u8,
            num_ref_idx_l1_default_active_minus1: r
                .ue_max("num_ref_idx_l1_default_active_minus1", 14)?
                as u8,
            ..PpsRest::default()
        };
        let qp_bd_offset = sps.map_or(48, |s| 6 * (i32::from(s.bit_depth_luma) - 8));
        p.init_qp_minus26 = r.se_range("init_qp_minus26", -(26 + qp_bd_offset), 25)?;
        p.constrained_intra_pred_flag = r.flag("constrained_intra_pred_flag")?;
        p.transform_skip_enabled_flag = r.flag("transform_skip_enabled_flag")?;
        p.cu_qp_delta_enabled_flag = r.flag("cu_qp_delta_enabled_flag")?;
        if p.cu_qp_delta_enabled_flag {
            let max = sps.map_or(3, |s| {
                u32::from(s.rest.log2_diff_max_min_luma_coding_block_size)
            });
            p.diff_cu_qp_delta_depth = r.ue_max("diff_cu_qp_delta_depth", max)? as u8;
        }
        p.pps_cb_qp_offset = r.se_range("pps_cb_qp_offset", -12, 12)?;
        p.pps_cr_qp_offset = r.se_range("pps_cr_qp_offset", -12, 12)?;
        p.pps_slice_chroma_qp_offsets_present_flag =
            r.flag("pps_slice_chroma_qp_offsets_present_flag")?;
        p.weighted_pred_flag = r.flag("weighted_pred_flag")?;
        p.weighted_bipred_flag = r.flag("weighted_bipred_flag")?;
        p.transquant_bypass_enabled_flag = r.flag("transquant_bypass_enabled_flag")?;
        let tiles_enabled_flag = r.flag("tiles_enabled_flag")?;
        let entropy_coding_sync_enabled_flag = r.flag("entropy_coding_sync_enabled_flag")?;
        if tiles_enabled_flag {
            let (ctb_w, ctb_h) = sps.map_or((1024, 1024), Sps::pic_size_in_ctbs);
            let cols = r.ue_max("num_tile_columns_minus1", ctb_w.saturating_sub(1))?;
            let rows = r.ue_max("num_tile_rows_minus1", ctb_h.saturating_sub(1))?;
            if cols == 0 && rows == 0 {
                return Err(invalid("num_tile_columns_minus1", 0));
            }
            if cols > 19 || rows > 21 {
                return Err(BitstreamError::Unsupported(format!(
                    "{} × {} H.265 tiles",
                    cols + 1,
                    rows + 1
                )));
            }
            p.num_tile_columns_minus1 = cols as u8;
            p.num_tile_rows_minus1 = rows as u8;
            p.uniform_spacing_flag = r.flag("uniform_spacing_flag")?;
            if !p.uniform_spacing_flag {
                for i in 0..cols {
                    p.column_width_minus1
                        .push(r.ue_max_i("column_width_minus1", &[i], ctb_w)? as u16);
                }
                for i in 0..rows {
                    p.row_height_minus1
                        .push(r.ue_max_i("row_height_minus1", &[i], ctb_h)? as u16);
                }
            }
            p.loop_filter_across_tiles_enabled_flag =
                r.flag("loop_filter_across_tiles_enabled_flag")?;
        }
        p.pps_loop_filter_across_slices_enabled_flag =
            r.flag("pps_loop_filter_across_slices_enabled_flag")?;
        p.deblocking_filter_control_present_flag =
            r.flag("deblocking_filter_control_present_flag")?;
        if p.deblocking_filter_control_present_flag {
            p.deblocking_filter_override_enabled_flag =
                r.flag("deblocking_filter_override_enabled_flag")?;
            p.pps_deblocking_filter_disabled_flag =
                r.flag("pps_deblocking_filter_disabled_flag")?;
            if !p.pps_deblocking_filter_disabled_flag {
                p.pps_beta_offset_div2 = r.se_range("pps_beta_offset_div2", -6, 6)?;
                p.pps_tc_offset_div2 = r.se_range("pps_tc_offset_div2", -6, 6)?;
            }
        }
        p.pps_scaling_list_data_present_flag = r.flag("pps_scaling_list_data_present_flag")?;
        if p.pps_scaling_list_data_present_flag {
            p.scaling = ScalingLists::parse(r)?;
        }
        p.lists_modification_present_flag = r.flag("lists_modification_present_flag")?;
        let max_merge = sps.map_or(4, |s| s.ctb_log2() - 2);
        p.log2_parallel_merge_level_minus2 =
            r.ue_max("log2_parallel_merge_level_minus2", max_merge)? as u8;
        p.slice_segment_header_extension_present_flag =
            r.flag("slice_segment_header_extension_present_flag")?;
        p.pps_extension_present_flag = r.flag("pps_extension_present_flag")?;
        if p.pps_extension_present_flag {
            p.range = r.flag("pps_range_extension_flag")?;
            let multilayer = r.flag("pps_multilayer_extension_flag")?;
            let three_d = r.flag("pps_3d_extension_flag")?;
            let scc = r.flag("pps_scc_extension_flag")?;
            r.f(4, "pps_extension_4bits")?;
            if p.range {
                if p.transform_skip_enabled_flag {
                    p.log2_max_transform_skip_block_size_minus2 =
                        r.ue_max("log2_max_transform_skip_block_size_minus2", 3)? as u8;
                }
                p.cross_component_prediction_enabled_flag =
                    r.flag("cross_component_prediction_enabled_flag")?;
                p.chroma_qp_offset_list_enabled_flag =
                    r.flag("chroma_qp_offset_list_enabled_flag")?;
                if p.chroma_qp_offset_list_enabled_flag {
                    p.diff_cu_chroma_qp_offset_depth =
                        r.ue_max("diff_cu_chroma_qp_offset_depth", 3)? as u8;
                    p.chroma_qp_offset_list_len_minus1 =
                        r.ue_max("chroma_qp_offset_list_len_minus1", 5)? as u8;
                    for i in 0..=u32::from(p.chroma_qp_offset_list_len_minus1) {
                        p.cb_qp_offset_list[i as usize] =
                            r.se_range_i("cb_qp_offset_list", &[i], -12, 12)? as i8;
                        p.cr_qp_offset_list[i as usize] =
                            r.se_range_i("cr_qp_offset_list", &[i], -12, 12)? as i8;
                    }
                }
                p.log2_sao_offset_scale_luma = r.ue_max("log2_sao_offset_scale_luma", 6)? as u8;
                p.log2_sao_offset_scale_chroma = r.ue_max("log2_sao_offset_scale_chroma", 6)? as u8;
            }
            if scc && !multilayer && !three_d {
                p.pps_curr_pic_ref_enabled_flag = r.flag("pps_curr_pic_ref_enabled_flag")?;
                p.residual_adaptive_colour_transform_enabled_flag =
                    r.flag("residual_adaptive_colour_transform_enabled_flag")?;
                if p.residual_adaptive_colour_transform_enabled_flag {
                    p.pps_slice_act_qp_offsets_present_flag =
                        r.flag("pps_slice_act_qp_offsets_present_flag")?;
                    p.act_offsets[0] = r.se_range("pps_act_y_qp_offset_plus5", -7, 17)? as i8;
                    p.act_offsets[1] = r.se_range("pps_act_cb_qp_offset_plus5", -7, 17)? as i8;
                    p.act_offsets[2] = r.se_range("pps_act_cr_qp_offset_plus3", -9, 15)? as i8;
                }
                if r.flag("pps_palette_predictor_initializers_present_flag")? {
                    let n = r.ue_max("pps_num_palette_predictor_initializers", 128)?;
                    let mut palette = PpsPalette::default();
                    if n > 0 {
                        palette.monochrome_palette_flag = r.flag("monochrome_palette_flag")?;
                        palette.luma_bit_depth_entry_minus8 =
                            r.ue_max("luma_bit_depth_entry_minus8", 8)? as u8;
                        if !palette.monochrome_palette_flag {
                            palette.chroma_bit_depth_entry_minus8 =
                                r.ue_max("chroma_bit_depth_entry_minus8", 8)? as u8;
                        }
                        let comps = if palette.monochrome_palette_flag {
                            1
                        } else {
                            3
                        };
                        for comp in 0..comps {
                            let depth = 8 + u32::from(if comp == 0 {
                                palette.luma_bit_depth_entry_minus8
                            } else {
                                palette.chroma_bit_depth_entry_minus8
                            });
                            let mut entries = Vec::with_capacity(n as usize);
                            for i in 0..n {
                                entries.push(r.fi(
                                    depth,
                                    "pps_palette_predictor_initializer",
                                    &[comp, i],
                                )? as u16);
                            }
                            palette.entries.push(entries);
                        }
                    }
                    p.palette = Some(palette);
                }
            }
        }
        Ok(Pps {
            pps_pic_parameter_set_id,
            pps_seq_parameter_set_id,
            dependent_slice_segments_enabled_flag,
            output_flag_present_flag,
            num_extra_slice_header_bits,
            tiles_enabled_flag,
            entropy_coding_sync_enabled_flag,
            rest: p,
        })
    }

    /// The std structure owner (`StdVideoH265PictureParameterSet` with its
    /// scaling lists, tiles and range extension fields), against `sps`.
    pub fn to_std(&self, sps: &Sps) -> PpsStd {
        let p = &self.rest;
        let mut s: StdVideoH265PictureParameterSet = zeroed();
        let f = &mut s.flags;
        f.set_dependent_slice_segments_enabled_flag(
            self.dependent_slice_segments_enabled_flag.into(),
        );
        f.set_output_flag_present_flag(self.output_flag_present_flag.into());
        f.set_sign_data_hiding_enabled_flag(p.sign_data_hiding_enabled_flag.into());
        f.set_cabac_init_present_flag(p.cabac_init_present_flag.into());
        f.set_constrained_intra_pred_flag(p.constrained_intra_pred_flag.into());
        f.set_transform_skip_enabled_flag(p.transform_skip_enabled_flag.into());
        f.set_cu_qp_delta_enabled_flag(p.cu_qp_delta_enabled_flag.into());
        f.set_pps_slice_chroma_qp_offsets_present_flag(
            p.pps_slice_chroma_qp_offsets_present_flag.into(),
        );
        f.set_weighted_pred_flag(p.weighted_pred_flag.into());
        f.set_weighted_bipred_flag(p.weighted_bipred_flag.into());
        f.set_transquant_bypass_enabled_flag(p.transquant_bypass_enabled_flag.into());
        f.set_tiles_enabled_flag(self.tiles_enabled_flag.into());
        f.set_entropy_coding_sync_enabled_flag(self.entropy_coding_sync_enabled_flag.into());
        f.set_uniform_spacing_flag(p.uniform_spacing_flag.into());
        f.set_loop_filter_across_tiles_enabled_flag(p.loop_filter_across_tiles_enabled_flag.into());
        f.set_pps_loop_filter_across_slices_enabled_flag(
            p.pps_loop_filter_across_slices_enabled_flag.into(),
        );
        f.set_deblocking_filter_control_present_flag(
            p.deblocking_filter_control_present_flag.into(),
        );
        f.set_deblocking_filter_override_enabled_flag(
            p.deblocking_filter_override_enabled_flag.into(),
        );
        f.set_pps_deblocking_filter_disabled_flag(p.pps_deblocking_filter_disabled_flag.into());
        f.set_pps_scaling_list_data_present_flag(p.pps_scaling_list_data_present_flag.into());
        f.set_lists_modification_present_flag(p.lists_modification_present_flag.into());
        f.set_slice_segment_header_extension_present_flag(
            p.slice_segment_header_extension_present_flag.into(),
        );
        f.set_pps_extension_present_flag(p.pps_extension_present_flag.into());
        f.set_cross_component_prediction_enabled_flag(
            p.cross_component_prediction_enabled_flag.into(),
        );
        f.set_chroma_qp_offset_list_enabled_flag(p.chroma_qp_offset_list_enabled_flag.into());
        f.set_pps_curr_pic_ref_enabled_flag(p.pps_curr_pic_ref_enabled_flag.into());
        f.set_residual_adaptive_colour_transform_enabled_flag(
            p.residual_adaptive_colour_transform_enabled_flag.into(),
        );
        f.set_pps_slice_act_qp_offsets_present_flag(p.pps_slice_act_qp_offsets_present_flag.into());
        f.set_pps_palette_predictor_initializers_present_flag(p.palette.is_some().into());
        f.set_monochrome_palette_flag(
            p.palette
                .as_ref()
                .is_some_and(|x| x.monochrome_palette_flag)
                .into(),
        );
        f.set_pps_range_extension_flag(p.range.into());
        s.pps_pic_parameter_set_id = self.pps_pic_parameter_set_id;
        s.pps_seq_parameter_set_id = self.pps_seq_parameter_set_id;
        s.sps_video_parameter_set_id = sps.sps_video_parameter_set_id;
        s.num_extra_slice_header_bits = self.num_extra_slice_header_bits;
        s.num_ref_idx_l0_default_active_minus1 = p.num_ref_idx_l0_default_active_minus1;
        s.num_ref_idx_l1_default_active_minus1 = p.num_ref_idx_l1_default_active_minus1;
        s.init_qp_minus26 = p.init_qp_minus26 as i8;
        s.diff_cu_qp_delta_depth = p.diff_cu_qp_delta_depth;
        s.pps_cb_qp_offset = p.pps_cb_qp_offset as i8;
        s.pps_cr_qp_offset = p.pps_cr_qp_offset as i8;
        s.pps_beta_offset_div2 = p.pps_beta_offset_div2 as i8;
        s.pps_tc_offset_div2 = p.pps_tc_offset_div2 as i8;
        s.log2_parallel_merge_level_minus2 = p.log2_parallel_merge_level_minus2;
        s.log2_max_transform_skip_block_size_minus2 = p.log2_max_transform_skip_block_size_minus2;
        s.diff_cu_chroma_qp_offset_depth = p.diff_cu_chroma_qp_offset_depth;
        s.chroma_qp_offset_list_len_minus1 = p.chroma_qp_offset_list_len_minus1;
        s.cb_qp_offset_list = p.cb_qp_offset_list;
        s.cr_qp_offset_list = p.cr_qp_offset_list;
        s.log2_sao_offset_scale_luma = p.log2_sao_offset_scale_luma;
        s.log2_sao_offset_scale_chroma = p.log2_sao_offset_scale_chroma;
        s.pps_act_y_qp_offset_plus5 = p.act_offsets[0];
        s.pps_act_cb_qp_offset_plus5 = p.act_offsets[1];
        s.pps_act_cr_qp_offset_plus3 = p.act_offsets[2];
        if let Some(palette) = &p.palette {
            s.pps_num_palette_predictor_initializers =
                palette.entries.first().map_or(0, Vec::len).min(255) as u8;
            s.luma_bit_depth_entry_minus8 = palette.luma_bit_depth_entry_minus8;
            s.chroma_bit_depth_entry_minus8 = palette.chroma_bit_depth_entry_minus8;
        }
        s.num_tile_columns_minus1 = p.num_tile_columns_minus1;
        s.num_tile_rows_minus1 = p.num_tile_rows_minus1;
        for (i, &w) in p.column_width_minus1.iter().enumerate().take(19) {
            s.column_width_minus1[i] = w;
        }
        for (i, &h) in p.row_height_minus1.iter().enumerate().take(21) {
            s.row_height_minus1[i] = h;
        }
        let mut inner = Box::new(PpsStdInner {
            pps: s,
            has_scaling: p.pps_scaling_list_data_present_flag,
            scaling: p.scaling.to_std(),
            palette: p.palette.as_ref().map(|x| palette_std(&x.entries)),
        });
        inner.link();
        PpsStd { inner }
    }
}

/// One long-term picture entry of a slice segment header.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct LongTermPicture {
    /// `PocLsbLt[i]` (from `lt_idx_sps` or `poc_lsb_lt`).
    pub poc_lsb_lt: u32,
    /// `UsedByCurrPicLt[i]`.
    pub used_by_curr_pic_lt: bool,
    /// `delta_poc_msb_present_flag[i]`.
    pub delta_poc_msb_present_flag: bool,
    /// `DeltaPocMsbCycleLt[i]` (7-52: accumulated).
    pub delta_poc_msb_cycle_lt: u32,
}

/// A slice segment header (7.3.6.1). Dependent slice segments carry only
/// the fields up to `slice_segment_address`; the decoders take the rest
/// from the picture's first independent segment.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SliceSegmentHeader {
    /// The NAL unit's header.
    pub nal: NalHeader,
    /// `first_slice_segment_in_pic_flag`.
    pub first_slice_segment_in_pic_flag: bool,
    /// `no_output_of_prior_pics_flag` (IRAP).
    pub no_output_of_prior_pics_flag: bool,
    /// `slice_pic_parameter_set_id`.
    pub slice_pic_parameter_set_id: u8,
    /// The SPS id of that PPS.
    pub seq_parameter_set_id: u8,
    /// The VPS id of that SPS.
    pub video_parameter_set_id: u8,
    /// `dependent_slice_segment_flag`.
    pub dependent_slice_segment_flag: bool,
    /// `slice_segment_address`.
    pub slice_segment_address: u32,
    /// `slice_type` (0 B, 1 P, 2 I).
    pub slice_type: u8,
    /// `pic_output_flag` (1 when absent).
    pub pic_output_flag: bool,
    /// `slice_pic_order_cnt_lsb` (0 for IDR).
    pub slice_pic_order_cnt_lsb: u32,
    /// `short_term_ref_pic_set_sps_flag`.
    pub short_term_ref_pic_set_sps_flag: bool,
    /// `short_term_ref_pic_set_idx` (with the SPS flag).
    pub short_term_ref_pic_set_idx: u32,
    /// The slice's own `st_ref_pic_set(num_short_term_ref_pic_sets)`
    /// (without the SPS flag).
    pub short_term_ref_pic_set: Option<ShortTermRps>,
    /// Bits the slice's own `st_ref_pic_set` took (Vulkan's
    /// `NumBitsForSTRefPicSetInSlice`; 0 with the SPS flag).
    pub st_rps_bits: u32,
    /// `NumDeltaPocs[RefRpsIdx]` of the candidate the slice's RPS was
    /// predicted from (Vulkan's `NumDeltaPocsOfRefRpsIdx`; 0 without inter
    /// RPS prediction).
    pub num_delta_pocs_of_ref_rps_idx: u32,
    /// `num_long_term_sps`.
    pub num_long_term_sps: u32,
    /// `num_long_term_pics`.
    pub num_long_term_pics: u32,
    /// The long-term entries (`num_long_term_sps + num_long_term_pics`).
    pub long_term_pictures: Vec<LongTermPicture>,
    /// `slice_temporal_mvp_enabled_flag`.
    pub slice_temporal_mvp_enabled_flag: bool,
}

impl SliceSegmentHeader {
    /// The RPS in effect: the SPS candidate `short_term_ref_pic_set_idx`
    /// or the slice's own (`None` for IDR pictures).
    pub fn short_term_rps<'a>(&'a self, sps: &'a Sps) -> Option<&'a ShortTermRps> {
        if self.nal.is_idr() {
            return None;
        }
        if self.short_term_ref_pic_set_sps_flag {
            sps.short_term_ref_pic_sets
                .get(self.short_term_ref_pic_set_idx as usize)
        } else {
            self.short_term_ref_pic_set.as_ref()
        }
    }

    fn parse(
        r: &mut BitReader<'_, '_>,
        nal: NalHeader,
        sets: &ParameterSets,
    ) -> Result<SliceSegmentHeader, BitstreamError> {
        let first_slice_segment_in_pic_flag = r.flag("first_slice_segment_in_pic_flag")?;
        let no_output_of_prior_pics_flag = if nal.is_irap() {
            r.flag("no_output_of_prior_pics_flag")?
        } else {
            false
        };
        let slice_pic_parameter_set_id = r.ue_max("slice_pic_parameter_set_id", 63)? as u8;
        let pps =
            sets.pps(slice_pic_parameter_set_id)
                .ok_or(BitstreamError::MissingParameterSet {
                    kind: "PPS",
                    id: u32::from(slice_pic_parameter_set_id),
                })?;
        let sps =
            sets.sps(pps.pps_seq_parameter_set_id)
                .ok_or(BitstreamError::MissingParameterSet {
                    kind: "SPS",
                    id: u32::from(pps.pps_seq_parameter_set_id),
                })?;
        let p = &pps.rest;
        let (ctb_w, ctb_h) = sps.pic_size_in_ctbs();
        let pic_size_in_ctbs = ctb_w * ctb_h;
        let mut h = SliceSegmentHeader {
            nal,
            first_slice_segment_in_pic_flag,
            no_output_of_prior_pics_flag,
            slice_pic_parameter_set_id,
            seq_parameter_set_id: pps.pps_seq_parameter_set_id,
            video_parameter_set_id: sps.sps_video_parameter_set_id,
            dependent_slice_segment_flag: false,
            slice_segment_address: 0,
            slice_type: 2,
            pic_output_flag: true,
            slice_pic_order_cnt_lsb: 0,
            short_term_ref_pic_set_sps_flag: false,
            short_term_ref_pic_set_idx: 0,
            short_term_ref_pic_set: None,
            st_rps_bits: 0,
            num_delta_pocs_of_ref_rps_idx: 0,
            num_long_term_sps: 0,
            num_long_term_pics: 0,
            long_term_pictures: Vec::new(),
            slice_temporal_mvp_enabled_flag: false,
        };
        if !first_slice_segment_in_pic_flag {
            if pps.dependent_slice_segments_enabled_flag {
                h.dependent_slice_segment_flag = r.flag("dependent_slice_segment_flag")?;
            }
            h.slice_segment_address = r.f(ceil_log2(pic_size_in_ctbs), "slice_segment_address")?;
            if h.slice_segment_address >= pic_size_in_ctbs {
                return Err(invalid("slice_segment_address", h.slice_segment_address));
            }
        }
        let mut slice_sao_luma_flag = false;
        let mut slice_sao_chroma_flag = false;
        let mut slice_deblocking_filter_disabled_flag = p.pps_deblocking_filter_disabled_flag;
        if !h.dependent_slice_segment_flag {
            for i in 0..u32::from(pps.num_extra_slice_header_bits) {
                r.flag_i("slice_reserved_flag", &[i])?;
            }
            h.slice_type = r.ue_max("slice_type", 2)? as u8;
            if pps.output_flag_present_flag {
                h.pic_output_flag = r.flag("pic_output_flag")?;
            }
            if sps.separate_colour_plane_flag {
                r.f(2, "colour_plane_id")?;
            }
            let mut num_pic_total_curr = 0u32;
            if !nal.is_idr() {
                h.slice_pic_order_cnt_lsb = r.f(
                    u32::from(sps.log2_max_pic_order_cnt_lsb),
                    "slice_pic_order_cnt_lsb",
                )?;
                h.short_term_ref_pic_set_sps_flag = r.flag("short_term_ref_pic_set_sps_flag")?;
                let num_sets = sps.short_term_ref_pic_sets.len() as u32;
                if !h.short_term_ref_pic_set_sps_flag {
                    let start = r.position();
                    let (rps, _, ref_count) = parse_st_rps(
                        r,
                        num_sets,
                        num_sets,
                        &sps.short_term_ref_pic_sets,
                        sps.max_dec_pic_buffering() - 1,
                    )?;
                    h.st_rps_bits = (r.position() - start) as u32;
                    h.num_delta_pocs_of_ref_rps_idx = ref_count;
                    h.short_term_ref_pic_set = Some(rps);
                } else {
                    if num_sets == 0 {
                        return Err(invalid("short_term_ref_pic_set_sps_flag", 1));
                    }
                    if num_sets > 1 {
                        h.short_term_ref_pic_set_idx =
                            r.f(ceil_log2(num_sets), "short_term_ref_pic_set_idx")?;
                        if h.short_term_ref_pic_set_idx >= num_sets {
                            return Err(invalid(
                                "short_term_ref_pic_set_idx",
                                h.short_term_ref_pic_set_idx,
                            ));
                        }
                    }
                }
                if let Some(rps) = h.short_term_rps(sps) {
                    num_pic_total_curr += rps.used_count();
                }
                if sps.long_term_ref_pics_present_flag {
                    let num_lt_sps = sps.lt_ref_pic_poc_lsb_sps.len() as u32;
                    if num_lt_sps > 0 {
                        h.num_long_term_sps = r.ue_max("num_long_term_sps", num_lt_sps)?;
                    }
                    h.num_long_term_pics = r.ue_max("num_long_term_pics", 16)?;
                    let total = h.num_long_term_sps + h.num_long_term_pics;
                    if total > 16 {
                        return Err(invalid("num_long_term_pics", h.num_long_term_pics));
                    }
                    let mut cycle = 0u32;
                    for i in 0..total {
                        let (lsb, used) = if i < h.num_long_term_sps {
                            let idx = if num_lt_sps > 1 {
                                r.fi(ceil_log2(num_lt_sps), "lt_idx_sps", &[i])?
                            } else {
                                0
                            };
                            let lsb = *sps
                                .lt_ref_pic_poc_lsb_sps
                                .get(idx as usize)
                                .ok_or_else(|| invalid("lt_idx_sps", idx))?;
                            (lsb, sps.used_by_curr_pic_lt_sps_flag[idx as usize])
                        } else {
                            let lsb = r.fi(
                                u32::from(sps.log2_max_pic_order_cnt_lsb),
                                "poc_lsb_lt",
                                &[i],
                            )?;
                            (lsb, r.flag_i("used_by_curr_pic_lt_flag", &[i])?)
                        };
                        let present = r.flag_i("delta_poc_msb_present_flag", &[i])?;
                        let delta = if present {
                            r.ue_max_i("delta_poc_msb_cycle_lt", &[i], u32::MAX - 1)?
                        } else {
                            0
                        };
                        // 7-52.
                        cycle = if i == 0 || i == h.num_long_term_sps {
                            delta
                        } else {
                            cycle.saturating_add(delta)
                        };
                        if used {
                            num_pic_total_curr += 1;
                        }
                        h.long_term_pictures.push(LongTermPicture {
                            poc_lsb_lt: lsb,
                            used_by_curr_pic_lt: used,
                            delta_poc_msb_present_flag: present,
                            delta_poc_msb_cycle_lt: cycle,
                        });
                    }
                }
                if sps.sps_temporal_mvp_enabled_flag {
                    h.slice_temporal_mvp_enabled_flag =
                        r.flag("slice_temporal_mvp_enabled_flag")?;
                }
            }
            if p.pps_curr_pic_ref_enabled_flag {
                num_pic_total_curr += 1;
            }
            if sps.rest.sample_adaptive_offset_enabled_flag {
                slice_sao_luma_flag = r.flag("slice_sao_luma_flag")?;
                if sps.chroma_array_type() != 0 {
                    slice_sao_chroma_flag = r.flag("slice_sao_chroma_flag")?;
                }
            }
            if h.slice_type != 2 {
                let b = h.slice_type == 0;
                let mut l0 = u32::from(p.num_ref_idx_l0_default_active_minus1);
                let mut l1 = u32::from(p.num_ref_idx_l1_default_active_minus1);
                if r.flag("num_ref_idx_active_override_flag")? {
                    l0 = r.ue_max("num_ref_idx_l0_active_minus1", 14)?;
                    if b {
                        l1 = r.ue_max("num_ref_idx_l1_active_minus1", 14)?;
                    }
                }
                if p.lists_modification_present_flag && num_pic_total_curr > 1 {
                    let bits = ceil_log2(num_pic_total_curr);
                    if r.flag("ref_pic_list_modification_flag_l0")? {
                        for i in 0..=l0 {
                            r.fi(bits, "list_entry_l0", &[i])?;
                        }
                    }
                    if b && r.flag("ref_pic_list_modification_flag_l1")? {
                        for i in 0..=l1 {
                            r.fi(bits, "list_entry_l1", &[i])?;
                        }
                    }
                }
                if b {
                    r.flag("mvd_l1_zero_flag")?;
                }
                if p.cabac_init_present_flag {
                    r.flag("cabac_init_flag")?;
                }
                if h.slice_temporal_mvp_enabled_flag {
                    let from_l0 = if b {
                        r.flag("collocated_from_l0_flag")?
                    } else {
                        true
                    };
                    let max = if from_l0 { l0 } else { l1 };
                    if max > 0 {
                        r.ue_max("collocated_ref_idx", max)?;
                    }
                }
                if (p.weighted_pred_flag && h.slice_type == 1) || (p.weighted_bipred_flag && b) {
                    pred_weight_table(r, sps, l0, if b { Some(l1) } else { None })?;
                }
                r.ue_max("five_minus_max_num_merge_cand", 4)?;
                if sps.rest.ext.motion_vector_resolution_control_idc == 2 {
                    r.flag("use_integer_mv_flag")?;
                }
            }
            let qp_bd_offset = 6 * (i32::from(sps.bit_depth_luma) - 8);
            let init_qp = 26 + p.init_qp_minus26;
            r.se_range("slice_qp_delta", -qp_bd_offset - init_qp, 51 - init_qp)?;
            if p.pps_slice_chroma_qp_offsets_present_flag {
                r.se_range("slice_cb_qp_offset", -12, 12)?;
                r.se_range("slice_cr_qp_offset", -12, 12)?;
            }
            if p.pps_slice_act_qp_offsets_present_flag {
                r.se_range("slice_act_y_qp_offset", -12, 12)?;
                r.se_range("slice_act_cb_qp_offset", -12, 12)?;
                r.se_range("slice_act_cr_qp_offset", -12, 12)?;
            }
            if p.chroma_qp_offset_list_enabled_flag {
                r.flag("cu_chroma_qp_offset_enabled_flag")?;
            }
            let override_flag = if p.deblocking_filter_override_enabled_flag {
                r.flag("deblocking_filter_override_flag")?
            } else {
                false
            };
            if override_flag {
                slice_deblocking_filter_disabled_flag =
                    r.flag("slice_deblocking_filter_disabled_flag")?;
                if !slice_deblocking_filter_disabled_flag {
                    r.se_range("slice_beta_offset_div2", -6, 6)?;
                    r.se_range("slice_tc_offset_div2", -6, 6)?;
                }
            }
            if p.pps_loop_filter_across_slices_enabled_flag
                && (slice_sao_luma_flag
                    || slice_sao_chroma_flag
                    || !slice_deblocking_filter_disabled_flag)
            {
                r.flag("slice_loop_filter_across_slices_enabled_flag")?;
            }
        }
        if pps.tiles_enabled_flag || pps.entropy_coding_sync_enabled_flag {
            let n = r.ue_max("num_entry_point_offsets", pic_size_in_ctbs)?;
            if n > 0 {
                let len = r.ue_max("offset_len_minus1", 31)? + 1;
                for i in 0..n {
                    r.fi(len, "entry_point_offset_minus1", &[i])?;
                }
            }
        }
        if p.slice_segment_header_extension_present_flag {
            let n = r.ue_max("slice_segment_header_extension_length", 256)?;
            for i in 0..n {
                r.fi(8, "slice_segment_header_extension_data_byte", &[i])?;
            }
        }
        Ok(h)
    }
}

/// `pred_weight_table()` (7.3.6.3) of H.265, read and recorded.
fn pred_weight_table(
    r: &mut BitReader<'_, '_>,
    sps: &Sps,
    l0: u32,
    l1: Option<u32>,
) -> Result<(), BitstreamError> {
    let chroma = sps.chroma_array_type() != 0;
    let luma_denom = r.ue_max("luma_log2_weight_denom", 7)? as i32;
    if chroma {
        r.se_range(
            "delta_chroma_log2_weight_denom",
            -luma_denom,
            7 - luma_denom,
        )?;
    }
    let high_precision = sps.rest.ext.range_flags[6];
    let offset_range = if high_precision {
        1 << (sps.bit_depth_luma - 1)
    } else {
        128
    };
    let lists = [(l0, 0u32), (l1.unwrap_or(0), 1)];
    let count = if l1.is_some() { 2 } else { 1 };
    for &(n, list) in &lists[..count] {
        let suffix = if list == 0 { "l0" } else { "l1" };
        let mut luma = Vec::with_capacity(n as usize + 1);
        let mut chroma_flags = Vec::with_capacity(n as usize + 1);
        for i in 0..=n {
            luma.push(r.flag_i(&format!("luma_weight_{suffix}_flag"), &[i])?);
        }
        if chroma {
            for i in 0..=n {
                chroma_flags.push(r.flag_i(&format!("chroma_weight_{suffix}_flag"), &[i])?);
            }
        }
        for i in 0..=n {
            if luma[i as usize] {
                r.se_range_i(&format!("delta_luma_weight_{suffix}"), &[i], -128, 127)?;
                r.se_range_i(
                    &format!("luma_offset_{suffix}"),
                    &[i],
                    -offset_range,
                    offset_range - 1,
                )?;
            }
            if chroma && chroma_flags[i as usize] {
                for j in 0..2 {
                    r.se_range_i(&format!("delta_chroma_weight_{suffix}"), &[i, j], -128, 127)?;
                    r.se_range_i(
                        &format!("delta_chroma_offset_{suffix}"),
                        &[i, j],
                        -4 * offset_range,
                        4 * offset_range - 1,
                    )?;
                }
            }
        }
    }
    Ok(())
}

/// An SEI message (annex D) the crate uses.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SeiMessage {
    /// Payload type 137 (D.2.28): raw values as coded (chromaticities in
    /// 0.00002 units, encoders put green, blue, red; luminances in 0.0001
    /// cd/m²).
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
            Payload::RecoveryPoint { .. } => SeiMessage::Other { payload_type: 6 },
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
            SeiMessage::Other { payload_type } => Payload::Other(payload_type),
        }
    }
}

/// The HDR metadata of a list of SEI messages (as
/// `h264::sei_hdr_metadata`).
pub fn sei_hdr_metadata(messages: &[SeiMessage]) -> HdrMetadata {
    sei::hdr_metadata(messages.iter().map(SeiMessage::to_payload))
}

/// A parsed NAL unit.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Unit {
    /// A VPS was stored under this id.
    Vps(u8),
    /// An SPS was stored under this id.
    Sps(u8),
    /// A PPS was stored under this id.
    Pps(u8),
    /// A slice segment (types 0 to 9 and 16 to 21).
    Slice(SliceSegmentHeader),
    /// Prefix or suffix SEI messages.
    Sei(Vec<SeiMessage>),
    /// Access unit delimiter.
    AccessUnitDelimiter,
    /// End of sequence: the next picture has `NoRaslOutputFlag` 1.
    EndOfSequence,
    /// End of bitstream.
    EndOfBitstream,
    /// Any other unit (or another layer), ignored.
    Other(u8),
}

/// Bytes of a slice segment NAL unit unescaped before parsing its header;
/// the whole unit is unescaped when the header runs past them.
const SLICE_HEADER_PREFIX: usize = 4096;

/// The parameter sets received so far (16 VPS, 16 SPS, 64 PPS) and the
/// parser of NAL units that refer to them.
#[derive(Clone, Debug, Default)]
pub struct ParameterSets {
    vps: Vec<Option<Vps>>,
    sps: Vec<Option<Sps>>,
    pps: Vec<Option<Pps>>,
}

impl ParameterSets {
    /// No parameter sets.
    pub fn new() -> ParameterSets {
        ParameterSets::default()
    }

    /// Parses one NAL unit (header included, emulation prevention bytes
    /// still in place), stores parameter sets, and returns what it was.
    pub fn parse_nal(
        &mut self,
        nal: &[u8],
        mut trace: Option<&mut Trace>,
    ) -> Result<Unit, BitstreamError> {
        let header = NalHeader::parse(nal)?;
        let kind = header.nal_unit_type;
        let is_slice = kind <= 9 || (16..=21).contains(&kind);
        if header.nuh_layer_id == 0 && is_slice && nal.len() > SLICE_HEADER_PREFIX {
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
        r.f(6, "nal_unit_type")?;
        r.f(6, "nuh_layer_id")?;
        r.f(3, "nuh_temporal_id_plus1")?;
        let kind = header.nal_unit_type;
        if header.nuh_layer_id != 0 {
            return Ok(Unit::Other(kind));
        }
        match kind {
            NAL_VPS => {
                let vps = Vps::parse(&mut r)?;
                let id = vps.vps_video_parameter_set_id;
                store(&mut self.vps, 16, usize::from(id), vps);
                Ok(Unit::Vps(id))
            }
            NAL_SPS => {
                let sps = Sps::parse(&mut r)?;
                let id = sps.sps_seq_parameter_set_id;
                store(&mut self.sps, 16, usize::from(id), sps);
                Ok(Unit::Sps(id))
            }
            NAL_PPS => {
                let pps = Pps::parse(&mut r, self)?;
                let id = pps.pps_pic_parameter_set_id;
                store(&mut self.pps, 64, usize::from(id), pps);
                Ok(Unit::Pps(id))
            }
            0..=9 | 16..=21 => Ok(Unit::Slice(SliceSegmentHeader::parse(
                &mut r, header, self,
            )?)),
            NAL_PREFIX_SEI | NAL_SUFFIX_SEI => {
                let payloads = sei::parse_messages(&mut r, false)?;
                Ok(Unit::Sei(
                    payloads.into_iter().map(SeiMessage::from_payload).collect(),
                ))
            }
            NAL_AUD => {
                r.f(3, "pic_type")?;
                Ok(Unit::AccessUnitDelimiter)
            }
            NAL_EOS => Ok(Unit::EndOfSequence),
            NAL_EOB => Ok(Unit::EndOfBitstream),
            other => Ok(Unit::Other(other)),
        }
    }

    /// The VPS with this id.
    pub fn vps(&self, id: u8) -> Option<&Vps> {
        self.vps.get(usize::from(id)).and_then(Option::as_ref)
    }

    /// The SPS with this id.
    pub fn sps(&self, id: u8) -> Option<&Sps> {
        self.sps.get(usize::from(id)).and_then(Option::as_ref)
    }

    /// The PPS with this id.
    pub fn pps(&self, id: u8) -> Option<&Pps> {
        self.pps.get(usize::from(id)).and_then(Option::as_ref)
    }

    /// Every stored VPS.
    pub fn all_vps(&self) -> Vec<&Vps> {
        self.vps.iter().flatten().collect()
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

/// The std structures of a VPS (boxed so that the pointers between them
/// stay valid when the owner moves).
#[derive(Debug)]
struct VpsStdInner {
    vps: StdVideoH265VideoParameterSet,
    dpb: StdVideoH265DecPicBufMgr,
    ptl: StdVideoH265ProfileTierLevel,
    /// The HRD parameter structures, contiguous (`pHrdParameters`).
    hrd_params: Vec<StdVideoH265HrdParameters>,
    hrd: Vec<HrdStd>,
}

impl VpsStdInner {
    fn link(&mut self) {
        for h in &mut self.hrd {
            h.link();
        }
        self.hrd_params = self.hrd.iter().map(|h| h.hrd).collect();
        self.vps.pDecPicBufMgr = &self.dpb;
        self.vps.pProfileTierLevel = &self.ptl;
        self.vps.pHrdParameters = if self.hrd_params.is_empty() {
            std::ptr::null()
        } else {
            self.hrd_params.as_ptr()
        };
    }
}

/// Owner of a `StdVideoH265VideoParameterSet`.
#[derive(Debug)]
pub struct VpsStd {
    inner: Box<VpsStdInner>,
}

// SAFETY: the raw pointers inside point only into the owner's own box and
// vectors, never shared mutably; the data is plain integers.
unsafe impl Send for VpsStd {}
// SAFETY: as above; `&VpsStd` gives read-only access.
unsafe impl Sync for VpsStd {}

impl Clone for VpsStd {
    fn clone(&self) -> VpsStd {
        let mut inner = Box::new(VpsStdInner {
            vps: self.inner.vps,
            dpb: self.inner.dpb,
            ptl: self.inner.ptl,
            hrd_params: Vec::new(),
            hrd: self.inner.hrd.clone(),
        });
        inner.link();
        VpsStd { inner }
    }
}

impl VpsStd {
    /// The structure, pointing into `self`.
    pub fn raw(&self) -> Std<'_, StdVideoH265VideoParameterSet> {
        // SAFETY: the pointers point into `self.inner`, alive and unmodified
        // as long as `&self`.
        unsafe { Std::new(self.inner.vps) }
    }
}

/// The std structures of an SPS (boxed, see [`VpsStdInner`]).
#[derive(Debug)]
struct SpsStdInner {
    sps: StdVideoH265SequenceParameterSet,
    ptl: StdVideoH265ProfileTierLevel,
    dpb: StdVideoH265DecPicBufMgr,
    scaling: StdVideoH265ScalingLists,
    has_scaling: bool,
    st_rps: Vec<StdVideoH265ShortTermRefPicSet>,
    lt: StdVideoH265LongTermRefPicsSps,
    has_lt: bool,
    vui: StdVideoH265SequenceParameterSetVui,
    has_vui: bool,
    hrd: Option<HrdStd>,
    palette: Option<StdVideoH265PredictorPaletteEntries>,
}

impl SpsStdInner {
    fn link(&mut self) {
        if let Some(h) = &mut self.hrd {
            h.link();
        }
        self.vui.pHrdParameters = self
            .hrd
            .as_ref()
            .map_or(std::ptr::null(), |h| &h.hrd as *const _);
        let s = &mut self.sps;
        s.pProfileTierLevel = &self.ptl;
        s.pDecPicBufMgr = &self.dpb;
        s.pScalingLists = if self.has_scaling {
            &self.scaling
        } else {
            std::ptr::null()
        };
        s.pShortTermRefPicSet = if self.st_rps.is_empty() {
            std::ptr::null()
        } else {
            self.st_rps.as_ptr()
        };
        s.pLongTermRefPicsSps = if self.has_lt {
            &self.lt
        } else {
            std::ptr::null()
        };
        s.pSequenceParameterSetVui = if self.has_vui {
            &self.vui
        } else {
            std::ptr::null()
        };
        s.pPredictorPaletteEntries = self
            .palette
            .as_ref()
            .map_or(std::ptr::null(), |p| p as *const _);
    }
}

/// Owner of a `StdVideoH265SequenceParameterSet`.
#[derive(Debug)]
pub struct SpsStd {
    inner: Box<SpsStdInner>,
}

// SAFETY: see `VpsStd`.
unsafe impl Send for SpsStd {}
// SAFETY: see `VpsStd`.
unsafe impl Sync for SpsStd {}

impl Clone for SpsStd {
    fn clone(&self) -> SpsStd {
        let i = &self.inner;
        let mut inner = Box::new(SpsStdInner {
            sps: i.sps,
            ptl: i.ptl,
            dpb: i.dpb,
            scaling: i.scaling,
            has_scaling: i.has_scaling,
            st_rps: i.st_rps.clone(),
            lt: i.lt,
            has_lt: i.has_lt,
            vui: i.vui,
            has_vui: i.has_vui,
            hrd: i.hrd.clone(),
            palette: i.palette,
        });
        inner.link();
        SpsStd { inner }
    }
}

impl SpsStd {
    /// The structure, pointing into `self`.
    pub fn raw(&self) -> Std<'_, StdVideoH265SequenceParameterSet> {
        // SAFETY: as `VpsStd::raw`.
        unsafe { Std::new(self.inner.sps) }
    }
}

/// The std structures of a PPS (boxed, see [`VpsStdInner`]).
#[derive(Debug)]
struct PpsStdInner {
    pps: StdVideoH265PictureParameterSet,
    scaling: StdVideoH265ScalingLists,
    has_scaling: bool,
    palette: Option<StdVideoH265PredictorPaletteEntries>,
}

impl PpsStdInner {
    fn link(&mut self) {
        self.pps.pScalingLists = if self.has_scaling {
            &self.scaling
        } else {
            std::ptr::null()
        };
        self.pps.pPredictorPaletteEntries = self
            .palette
            .as_ref()
            .map_or(std::ptr::null(), |p| p as *const _);
    }
}

/// Owner of a `StdVideoH265PictureParameterSet`.
#[derive(Debug)]
pub struct PpsStd {
    inner: Box<PpsStdInner>,
}

// SAFETY: see `VpsStd`.
unsafe impl Send for PpsStd {}
// SAFETY: see `VpsStd`.
unsafe impl Sync for PpsStd {}

impl Clone for PpsStd {
    fn clone(&self) -> PpsStd {
        let mut inner = Box::new(PpsStdInner {
            pps: self.inner.pps,
            scaling: self.inner.scaling,
            has_scaling: self.inner.has_scaling,
            palette: self.inner.palette,
        });
        inner.link();
        PpsStd { inner }
    }
}

impl PpsStd {
    /// The structure, pointing into `self`.
    pub fn raw(&self) -> Std<'_, StdVideoH265PictureParameterSet> {
        // SAFETY: as `VpsStd::raw`.
        unsafe { Std::new(self.inner.pps) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nal_header() {
        // 0x40 0x01: VPS, layer 0, temporal id 0.
        let h = NalHeader::parse(&[0x40, 0x01]).unwrap();
        assert_eq!(h.nal_unit_type, NAL_VPS);
        assert_eq!(h.nuh_layer_id, 0);
        assert_eq!(h.temporal_id, 0);
        assert!(matches!(
            NalHeader::parse(&[0x40, 0x00]),
            Err(BitstreamError::Invalid(_))
        ));
        assert_eq!(NalHeader::parse(&[0x40]), Err(BitstreamError::Truncated));
        let cra = NalHeader {
            nal_unit_type: NAL_CRA,
            nuh_layer_id: 0,
            temporal_id: 0,
        };
        assert!(cra.is_irap() && cra.is_cra() && !cra.is_idr());
    }

    #[test]
    fn default_scaling_lists() {
        let d = ScalingLists::default();
        assert_eq!(d.lists[0][0][..16], [16; 16]);
        assert_eq!(d.lists[1][0], DEFAULT_INTRA);
        assert_eq!(d.lists[3][3], DEFAULT_INTER);
        let s = d.to_std();
        assert_eq!(s.ScalingList32x32[1], DEFAULT_INTER);
        assert_eq!(s.ScalingListDCCoef32x32, [16, 16]);
    }
}
