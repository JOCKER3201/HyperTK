// HyperTK, no upstream counterpart: AV1 syntax written from the AV1
// Bitstream & Decoding Process Specification (1.0.0 with Errata 1)
// sections 5 (OBU syntax), 6 (semantics) and 7.18 to 7.21 (the reference
// state the frame header parsing depends on), and the AV1 Codec ISO Media
// File Format Binding (AV1CodecConfigurationRecord). Owner: video-bitstream.
//! AV1: OBUs, the sequence header, frame headers with the parsing state,
//! tile groups, metadata, `av1C`.
//!
//! **State.** A frame header refers to the reference frames' saved values
//! (order hints, frame sizes, segmentation and loop filter parameters,
//! film grain, global motion, frame ids). [`Parser`] keeps them as the
//! specification's parsing process does: after the last tile group of a
//! frame (or a frame with `show_existing_frame`), the reference frame
//! update process (7.20) stores the frame's values in every slot of
//! `refresh_frame_flags`; `show_existing_frame` of a key frame runs the
//! reference frame loading process (7.21) and refreshes every slot. The
//! decoder mirrors the same refreshes on its DPB slots, so the parser's
//! and the decoder's slots always agree. A frame that takes its size from
//! a slot that holds no frame (after [`Parser::reset`], before the next
//! key frame) gets the sequence header's maximum size instead of an error;
//! the decoder drops such frames.
//!
//! **Scope.** Operating point 0 (OBUs outside its temporal and spatial
//! layers are dropped, 7.5); `large_scale_tile` and tile list OBUs are
//! [`BitstreamError::Unsupported`]. Offsets are byte offsets into the data
//! given to [`Parser::parse_temporal_unit`].

use ash::vk::native::{
    StdVideoAV1CDEF, StdVideoAV1ColorConfig, StdVideoAV1FilmGrain, StdVideoAV1GlobalMotion,
    StdVideoAV1LoopFilter, StdVideoAV1LoopRestoration, StdVideoAV1Quantization,
    StdVideoAV1Segmentation, StdVideoAV1SequenceHeader, StdVideoAV1TileInfo, StdVideoAV1TimingInfo,
    StdVideoDecodeAV1PictureInfo,
};
use hyperwm_vulkan::ash;

use crate::bitstream::Trace;
use crate::bitstream::reader::{BitReader, invalid, plain_std, zeroed};
use crate::error::BitstreamError;
use crate::types::{
    ChromaFormat, ChromaLocation, Codec, ColorInfo, ColorPrimaries, ContentLightLevel, HdrMetadata,
    MasteringDisplay, MatrixCoefficients, Std, StreamFormat, TransferCharacteristics,
};

plain_std!(
    StdVideoAV1CDEF,
    StdVideoAV1ColorConfig,
    StdVideoAV1FilmGrain,
    StdVideoAV1GlobalMotion,
    StdVideoAV1LoopFilter,
    StdVideoAV1LoopRestoration,
    StdVideoAV1Quantization,
    StdVideoAV1Segmentation,
    StdVideoAV1SequenceHeader,
    StdVideoAV1TileInfo,
    StdVideoAV1TimingInfo,
    StdVideoDecodeAV1PictureInfo,
);

const NUM_REF_FRAMES: usize = 8;
const REFS_PER_FRAME: usize = 7;
const PRIMARY_REF_NONE: u8 = 7;
const SELECT_SCREEN_CONTENT_TOOLS: u8 = 2;
const SELECT_INTEGER_MV: u8 = 2;
const MAX_TILE_WIDTH: u32 = 4096;
const MAX_TILE_AREA: u32 = 4096 * 2304;
const MAX_TILE_COLS: u32 = 64;
const MAX_TILE_ROWS: u32 = 64;
const SUPERRES_NUM: u32 = 8;
const SUPERRES_DENOM_MIN: u32 = 9;
const WARPEDMODEL_PREC_BITS: u32 = 16;
/// `Segmentation_Feature_Bits`, `_Signed`, `_Max` (5.9.14).
const SEG_FEATURE_BITS: [u32; 8] = [8, 6, 6, 6, 6, 3, 0, 0];
const SEG_FEATURE_SIGNED: [bool; 8] = [true, true, true, true, true, false, false, false];
const SEG_FEATURE_MAX: [i32; 8] = [255, 63, 63, 63, 63, 7, 0, 0];

/// `obu_type`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ObuType {
    /// 1.
    SequenceHeader,
    /// 2.
    TemporalDelimiter,
    /// 3.
    FrameHeader,
    /// 4.
    TileGroup,
    /// 5.
    Metadata,
    /// 6: a frame header and a tile group in one OBU.
    Frame,
    /// 7.
    RedundantFrameHeader,
    /// 8.
    TileList,
    /// 15.
    Padding,
    /// 0, 9 to 14: reserved, ignored.
    Reserved(u8),
}

impl ObuType {
    /// From the 4-bit value.
    pub fn from_raw(value: u8) -> ObuType {
        match value {
            1 => ObuType::SequenceHeader,
            2 => ObuType::TemporalDelimiter,
            3 => ObuType::FrameHeader,
            4 => ObuType::TileGroup,
            5 => ObuType::Metadata,
            6 => ObuType::Frame,
            7 => ObuType::RedundantFrameHeader,
            8 => ObuType::TileList,
            15 => ObuType::Padding,
            other => ObuType::Reserved(other),
        }
    }
}

/// `obu_header()`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ObuHeader {
    /// `obu_type`.
    pub obu_type: ObuType,
    /// `obu_extension_flag`.
    pub has_extension: bool,
    /// `temporal_id` (0 without extension).
    pub temporal_id: u8,
    /// `spatial_id` (0 without extension).
    pub spatial_id: u8,
}

/// One OBU of a buffer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Obu<'a> {
    /// The header.
    pub header: ObuHeader,
    /// The payload (`obu_size` bytes).
    pub payload: &'a [u8],
    /// Offset of the OBU's first header byte in the buffer.
    pub offset: usize,
    /// Offset of the payload in the buffer.
    pub payload_offset: usize,
}

/// Iterates over the OBUs of a buffer in the low-overhead format (every
/// OBU with `obu_has_size_field`, except that the last may omit it and run
/// to the end). An `obu_size` past the end yields
/// [`BitstreamError::Truncated`] once and ends the iteration.
pub fn obus(data: &[u8]) -> Obus<'_> {
    Obus {
        data,
        position: 0,
        done: false,
    }
}

/// The iterator of [`obus`].
#[derive(Clone, Debug)]
pub struct Obus<'a> {
    data: &'a [u8],
    position: usize,
    done: bool,
}

/// Reads one OBU header at the start of `data` (recording its elements);
/// the header, whether a size field followed, the payload size (`None`
/// without size field) and the header length in bytes.
fn obu_header(
    data: &[u8],
    trace: Option<&mut Trace>,
) -> Result<(ObuHeader, Option<usize>, usize), BitstreamError> {
    let mut r = BitReader::new(data, trace);
    if r.f(1, "obu_forbidden_bit")? != 0 {
        return Err(invalid("obu_forbidden_bit", 1));
    }
    let obu_type = ObuType::from_raw(r.f(4, "obu_type")? as u8);
    let has_extension = r.flag("obu_extension_flag")?;
    let has_size = r.flag("obu_has_size_field")?;
    r.f(1, "obu_reserved_1bit")?;
    let (mut temporal_id, mut spatial_id) = (0, 0);
    if has_extension {
        temporal_id = r.f(3, "temporal_id")? as u8;
        spatial_id = r.f(2, "spatial_id")? as u8;
        r.f(3, "extension_header_reserved_3bits")?;
    }
    let size = if has_size {
        Some(r.leb128("obu_size")? as usize)
    } else {
        None
    };
    let header = ObuHeader {
        obu_type,
        has_extension,
        temporal_id,
        spatial_id,
    };
    Ok((header, size, r.position() / 8))
}

impl<'a> Iterator for Obus<'a> {
    type Item = Result<Obu<'a>, BitstreamError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done || self.position >= self.data.len() {
            return None;
        }
        let rest = &self.data[self.position..];
        let (header, size, header_len) = match obu_header(rest, None) {
            Ok(h) => h,
            Err(e) => {
                self.done = true;
                return Some(Err(e));
            }
        };
        let available = rest.len() - header_len;
        let size = size.unwrap_or(available);
        if size > available {
            self.done = true;
            return Some(Err(BitstreamError::Truncated));
        }
        let offset = self.position;
        let payload_offset = offset + header_len;
        self.position = payload_offset + size;
        Some(Ok(Obu {
            header,
            payload: &self.data[payload_offset..payload_offset + size],
            offset,
            payload_offset,
        }))
    }
}

/// `av1C`: the AV1CodecConfigurationRecord.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Av1Config {
    /// `seq_profile`.
    pub seq_profile: u8,
    /// `seq_level_idx_0`.
    pub seq_level_idx_0: u8,
    /// `seq_tier_0`.
    pub seq_tier_0: bool,
    /// `high_bitdepth`.
    pub high_bitdepth: bool,
    /// `twelve_bit`.
    pub twelve_bit: bool,
    /// `monochrome`.
    pub monochrome: bool,
    /// `chroma_subsampling_x`.
    pub chroma_subsampling_x: bool,
    /// `chroma_subsampling_y`.
    pub chroma_subsampling_y: bool,
    /// `chroma_sample_position`.
    pub chroma_sample_position: u8,
    /// `configOBUs`: OBUs (normally the sequence header) in the
    /// low-overhead format.
    pub config_obus: Vec<u8>,
}

impl Av1Config {
    /// Parses the record (marker 1, version 1).
    pub fn parse(record: &[u8]) -> Result<Av1Config, BitstreamError> {
        if record.len() < 4 {
            return Err(BitstreamError::Truncated);
        }
        if record[0] & 0x80 == 0 {
            return Err(invalid("marker", 0));
        }
        if record[0] & 0x7f != 1 {
            return Err(invalid("version", record[0] & 0x7f));
        }
        let b1 = record[1];
        let b2 = record[2];
        Ok(Av1Config {
            seq_profile: b1 >> 5,
            seq_level_idx_0: b1 & 0x1f,
            seq_tier_0: b2 & 0x80 != 0,
            high_bitdepth: b2 & 0x40 != 0,
            twelve_bit: b2 & 0x20 != 0,
            monochrome: b2 & 0x10 != 0,
            chroma_subsampling_x: b2 & 0x08 != 0,
            chroma_subsampling_y: b2 & 0x04 != 0,
            chroma_sample_position: b2 & 3,
            config_obus: record[4..].to_vec(),
        })
    }
}

/// `timing_info()`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct TimingInfo {
    num_units_in_display_tick: u32,
    time_scale: u32,
    equal_picture_interval: bool,
    num_ticks_per_picture_minus_1: u32,
}

/// `decoder_model_info()`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct DecoderModelInfo {
    buffer_delay_length_minus_1: u8,
    buffer_removal_time_length_minus_1: u8,
    frame_presentation_time_length_minus_1: u8,
}

/// The sequence header fields only the parser and the std structure need.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
struct SequenceRest {
    timing_info: Option<TimingInfo>,
    decoder_model_info: Option<DecoderModelInfo>,
    initial_display_delay_present_flag: bool,
    operating_point_idc: Vec<u16>,
    decoder_model_present_for_this_op: Vec<bool>,
    frame_width_bits_minus_1: u8,
    frame_height_bits_minus_1: u8,
    delta_frame_id_length_minus_2: u8,
    additional_frame_id_length_minus_1: u8,
    use_128x128_superblock: bool,
    enable_filter_intra: bool,
    enable_intra_edge_filter: bool,
    enable_interintra_compound: bool,
    enable_masked_compound: bool,
    enable_warped_motion: bool,
    enable_dual_filter: bool,
    enable_jnt_comp: bool,
    enable_ref_frame_mvs: bool,
    seq_force_screen_content_tools: u8,
    seq_force_integer_mv: u8,
    enable_superres: bool,
    enable_cdef: bool,
    enable_restoration: bool,
    color_description_present_flag: bool,
    color_primaries: u8,
    transfer_characteristics: u8,
    matrix_coefficients: u8,
    color_range: bool,
    chroma_sample_position: u8,
    separate_uv_delta_q: bool,
}

/// A sequence header OBU (5.5). Public fields are what the decoder needs;
/// the rest reaches Vulkan through [`SequenceHeader::to_std`].
#[derive(Clone, PartialEq, Debug)]
pub struct SequenceHeader {
    /// `seq_profile`.
    pub seq_profile: u8,
    /// `still_picture`.
    pub still_picture: bool,
    /// `reduced_still_picture_header`.
    pub reduced_still_picture_header: bool,
    /// `seq_level_idx[0]`.
    pub seq_level_idx_0: u8,
    /// `operating_point_idc[0]`.
    pub operating_point_idc: u16,
    /// `max_frame_width_minus_1` + 1: an upper bound of every frame's
    /// width, not the frames' size ([`SequenceHeader::format`]).
    pub max_frame_width: u32,
    /// `max_frame_height_minus_1` + 1: an upper bound of every frame's
    /// height.
    pub max_frame_height: u32,
    /// `frame_id_numbers_present_flag`.
    pub frame_id_numbers_present_flag: bool,
    /// `enable_order_hint`.
    pub enable_order_hint: bool,
    /// `OrderHintBits`.
    pub order_hint_bits: u8,
    /// `film_grain_params_present`.
    pub film_grain_params_present: bool,
    /// `BitDepth` (8, 10, 12).
    pub bit_depth: u8,
    /// `mono_chrome`.
    pub mono_chrome: bool,
    /// `subsampling_x`.
    pub subsampling_x: bool,
    /// `subsampling_y`.
    pub subsampling_y: bool,
    /// The colour description from `color_config` (`color_description_present_flag`
    /// unset: unspecified; `color_range`; `chroma_sample_position` 1 →
    /// left, 2 → top-left, 0 → left).
    pub color: ColorInfo,
    rest: SequenceRest,
}

impl SequenceHeader {
    fn parse(r: &mut BitReader<'_, '_>) -> Result<SequenceHeader, BitstreamError> {
        let seq_profile = r.f(3, "seq_profile")? as u8;
        if seq_profile > 2 {
            return Err(invalid("seq_profile", seq_profile));
        }
        let still_picture = r.flag("still_picture")?;
        let reduced_still_picture_header = r.flag("reduced_still_picture_header")?;
        let mut rest = SequenceRest::default();
        let seq_level_idx_0;
        if reduced_still_picture_header {
            seq_level_idx_0 = r.fi(5, "seq_level_idx", &[0])? as u8;
            rest.operating_point_idc.push(0);
            rest.decoder_model_present_for_this_op.push(false);
        } else {
            if r.flag("timing_info_present_flag")? {
                let mut t = TimingInfo {
                    num_units_in_display_tick: r.f(32, "num_units_in_display_tick")?,
                    time_scale: r.f(32, "time_scale")?,
                    equal_picture_interval: r.flag("equal_picture_interval")?,
                    num_ticks_per_picture_minus_1: 0,
                };
                if t.equal_picture_interval {
                    t.num_ticks_per_picture_minus_1 = r.uvlc("num_ticks_per_picture_minus_1")?;
                }
                rest.timing_info = Some(t);
                if r.flag("decoder_model_info_present_flag")? {
                    let buffer_delay_length_minus_1 = r.f(5, "buffer_delay_length_minus_1")? as u8;
                    r.f(32, "num_units_in_decoding_tick")?;
                    let buffer_removal_time_length_minus_1 =
                        r.f(5, "buffer_removal_time_length_minus_1")? as u8;
                    let frame_presentation_time_length_minus_1 =
                        r.f(5, "frame_presentation_time_length_minus_1")? as u8;
                    rest.decoder_model_info = Some(DecoderModelInfo {
                        buffer_delay_length_minus_1,
                        buffer_removal_time_length_minus_1,
                        frame_presentation_time_length_minus_1,
                    });
                }
            }
            rest.initial_display_delay_present_flag =
                r.flag("initial_display_delay_present_flag")?;
            let count = r.f(5, "operating_points_cnt_minus_1")? + 1;
            let mut first_level = 0;
            for i in 0..count {
                let idc = r.fi(12, "operating_point_idc", &[i])? as u16;
                let level = r.fi(5, "seq_level_idx", &[i])? as u8;
                if level > 7 {
                    r.fi(1, "seq_tier", &[i])?;
                }
                let mut model_present = false;
                if let Some(model) = rest.decoder_model_info {
                    model_present = r.flag_i("decoder_model_present_for_this_op", &[i])?;
                    if model_present {
                        let n = u32::from(model.buffer_delay_length_minus_1) + 1;
                        r.fi(n, "decoder_buffer_delay", &[i])?;
                        r.fi(n, "encoder_buffer_delay", &[i])?;
                        r.flag_i("low_delay_mode_flag", &[i])?;
                    }
                }
                if rest.initial_display_delay_present_flag
                    && r.flag_i("initial_display_delay_present_for_this_op", &[i])?
                {
                    r.fi(4, "initial_display_delay_minus_1", &[i])?;
                }
                if i == 0 {
                    first_level = level;
                }
                rest.operating_point_idc.push(idc);
                rest.decoder_model_present_for_this_op.push(model_present);
            }
            seq_level_idx_0 = first_level;
        }
        rest.frame_width_bits_minus_1 = r.f(4, "frame_width_bits_minus_1")? as u8;
        rest.frame_height_bits_minus_1 = r.f(4, "frame_height_bits_minus_1")? as u8;
        let max_frame_width = r.f(
            u32::from(rest.frame_width_bits_minus_1) + 1,
            "max_frame_width_minus_1",
        )? + 1;
        let max_frame_height = r.f(
            u32::from(rest.frame_height_bits_minus_1) + 1,
            "max_frame_height_minus_1",
        )? + 1;
        let frame_id_numbers_present_flag = if reduced_still_picture_header {
            false
        } else {
            r.flag("frame_id_numbers_present_flag")?
        };
        if frame_id_numbers_present_flag {
            rest.delta_frame_id_length_minus_2 = r.f(4, "delta_frame_id_length_minus_2")? as u8;
            rest.additional_frame_id_length_minus_1 =
                r.f(3, "additional_frame_id_length_minus_1")? as u8;
            if u32::from(rest.delta_frame_id_length_minus_2)
                + u32::from(rest.additional_frame_id_length_minus_1)
                + 3
                > 16
            {
                return Err(invalid("additional_frame_id_length_minus_1", "idLen > 16"));
            }
        }
        rest.use_128x128_superblock = r.flag("use_128x128_superblock")?;
        rest.enable_filter_intra = r.flag("enable_filter_intra")?;
        rest.enable_intra_edge_filter = r.flag("enable_intra_edge_filter")?;
        let mut enable_order_hint = false;
        let mut order_hint_bits = 0;
        rest.seq_force_screen_content_tools = SELECT_SCREEN_CONTENT_TOOLS;
        rest.seq_force_integer_mv = SELECT_INTEGER_MV;
        if !reduced_still_picture_header {
            rest.enable_interintra_compound = r.flag("enable_interintra_compound")?;
            rest.enable_masked_compound = r.flag("enable_masked_compound")?;
            rest.enable_warped_motion = r.flag("enable_warped_motion")?;
            rest.enable_dual_filter = r.flag("enable_dual_filter")?;
            enable_order_hint = r.flag("enable_order_hint")?;
            if enable_order_hint {
                rest.enable_jnt_comp = r.flag("enable_jnt_comp")?;
                rest.enable_ref_frame_mvs = r.flag("enable_ref_frame_mvs")?;
            }
            if !r.flag("seq_choose_screen_content_tools")? {
                rest.seq_force_screen_content_tools =
                    r.f(1, "seq_force_screen_content_tools")? as u8;
            }
            if rest.seq_force_screen_content_tools > 0 {
                if !r.flag("seq_choose_integer_mv")? {
                    rest.seq_force_integer_mv = r.f(1, "seq_force_integer_mv")? as u8;
                }
            } else {
                rest.seq_force_integer_mv = SELECT_INTEGER_MV;
            }
            if enable_order_hint {
                order_hint_bits = r.f(3, "order_hint_bits_minus_1")? as u8 + 1;
            }
        }
        rest.enable_superres = r.flag("enable_superres")?;
        rest.enable_cdef = r.flag("enable_cdef")?;
        rest.enable_restoration = r.flag("enable_restoration")?;
        // color_config() (5.5.2).
        let high_bitdepth = r.flag("high_bitdepth")?;
        let bit_depth = if seq_profile == 2 && high_bitdepth {
            if r.flag("twelve_bit")? { 12 } else { 10 }
        } else if high_bitdepth {
            10
        } else {
            8
        };
        let mono_chrome = if seq_profile == 1 {
            false
        } else {
            r.flag("mono_chrome")?
        };
        rest.color_description_present_flag = r.flag("color_description_present_flag")?;
        rest.color_primaries = 2;
        rest.transfer_characteristics = 2;
        rest.matrix_coefficients = 2;
        if rest.color_description_present_flag {
            rest.color_primaries = r.f(8, "color_primaries")? as u8;
            rest.transfer_characteristics = r.f(8, "transfer_characteristics")? as u8;
            rest.matrix_coefficients = r.f(8, "matrix_coefficients")? as u8;
        }
        let subsampling_x;
        let subsampling_y;
        if mono_chrome {
            rest.color_range = r.flag("color_range")?;
            subsampling_x = true;
            subsampling_y = true;
        } else if rest.color_primaries == 1
            && rest.transfer_characteristics == 13
            && rest.matrix_coefficients == 0
        {
            rest.color_range = true;
            subsampling_x = false;
            subsampling_y = false;
        } else {
            rest.color_range = r.flag("color_range")?;
            match seq_profile {
                0 => {
                    subsampling_x = true;
                    subsampling_y = true;
                }
                1 => {
                    subsampling_x = false;
                    subsampling_y = false;
                }
                _ => {
                    if bit_depth == 12 {
                        subsampling_x = r.flag("subsampling_x")?;
                        subsampling_y = if subsampling_x {
                            r.flag("subsampling_y")?
                        } else {
                            false
                        };
                    } else {
                        subsampling_x = true;
                        subsampling_y = false;
                    }
                }
            }
            if subsampling_x && subsampling_y {
                rest.chroma_sample_position = r.f(2, "chroma_sample_position")? as u8;
            }
        }
        if !mono_chrome {
            rest.separate_uv_delta_q = r.flag("separate_uv_delta_q")?;
        }
        let film_grain_params_present = r.flag("film_grain_params_present")?;
        let color = ColorInfo {
            primaries: ColorPrimaries::from_h273(rest.color_primaries),
            transfer: TransferCharacteristics::from_h273(rest.transfer_characteristics),
            matrix: MatrixCoefficients::from_h273(rest.matrix_coefficients),
            full_range: rest.color_range,
            chroma_location: match rest.chroma_sample_position {
                2 => ChromaLocation::TopLeft,
                _ => ChromaLocation::Left,
            },
        };
        let operating_point_idc = rest.operating_point_idc.first().copied().unwrap_or(0);
        Ok(SequenceHeader {
            seq_profile,
            still_picture,
            reduced_still_picture_header,
            seq_level_idx_0,
            operating_point_idc,
            max_frame_width,
            max_frame_height,
            frame_id_numbers_present_flag,
            enable_order_hint,
            order_hint_bits,
            film_grain_params_present,
            bit_depth,
            mono_chrome,
            subsampling_x,
            subsampling_y,
            color,
            rest,
        })
    }

    /// `NumPlanes`.
    fn num_planes(&self) -> usize {
        if self.mono_chrome { 1 } else { 3 }
    }

    /// `idLen` (7.? frame ids).
    fn id_len(&self) -> u32 {
        u32::from(self.rest.additional_frame_id_length_minus_1)
            + u32::from(self.rest.delta_frame_id_length_minus_2)
            + 3
    }

    /// The stream format (codec AV1, `seq_profile`, `seq_level_idx[0]`,
    /// bit depth, chroma format, `max_frame_width/height` as the coded
    /// size). That size is only an upper bound (5.5.1, 5.9.5): with
    /// `frame_size_override_flag` each frame codes its own size, which may
    /// be far smaller (SVT-AV1 with switch frames writes 16384 × 8704 for
    /// a 320 × 176 video). The decoder and the probe take the frame
    /// header's `UpscaledWidth` × `FrameHeight` instead.
    pub fn format(&self) -> StreamFormat {
        StreamFormat {
            codec: Codec::Av1,
            profile: self.seq_profile,
            level: self.seq_level_idx_0,
            bit_depth: self.bit_depth,
            chroma_format: if self.mono_chrome {
                ChromaFormat::Monochrome
            } else {
                match (self.subsampling_x, self.subsampling_y) {
                    (true, true) => ChromaFormat::Yuv420,
                    (true, false) => ChromaFormat::Yuv422,
                    _ => ChromaFormat::Yuv444,
                }
            },
            coded_width: self.max_frame_width,
            coded_height: self.max_frame_height,
            interlaced: false,
        }
    }

    /// The std structure owner (`StdVideoAV1SequenceHeader` with colour
    /// config and timing info).
    pub fn to_std(&self) -> SequenceStd {
        let rest = &self.rest;
        let mut s: StdVideoAV1SequenceHeader = zeroed();
        let f = &mut s.flags;
        f.set_still_picture(self.still_picture.into());
        f.set_reduced_still_picture_header(self.reduced_still_picture_header.into());
        f.set_use_128x128_superblock(rest.use_128x128_superblock.into());
        f.set_enable_filter_intra(rest.enable_filter_intra.into());
        f.set_enable_intra_edge_filter(rest.enable_intra_edge_filter.into());
        f.set_enable_interintra_compound(rest.enable_interintra_compound.into());
        f.set_enable_masked_compound(rest.enable_masked_compound.into());
        f.set_enable_warped_motion(rest.enable_warped_motion.into());
        f.set_enable_dual_filter(rest.enable_dual_filter.into());
        f.set_enable_order_hint(self.enable_order_hint.into());
        f.set_enable_jnt_comp(rest.enable_jnt_comp.into());
        f.set_enable_ref_frame_mvs(rest.enable_ref_frame_mvs.into());
        f.set_frame_id_numbers_present_flag(self.frame_id_numbers_present_flag.into());
        f.set_enable_superres(rest.enable_superres.into());
        f.set_enable_cdef(rest.enable_cdef.into());
        f.set_enable_restoration(rest.enable_restoration.into());
        f.set_film_grain_params_present(self.film_grain_params_present.into());
        f.set_timing_info_present_flag(rest.timing_info.is_some().into());
        f.set_initial_display_delay_present_flag(rest.initial_display_delay_present_flag.into());
        s.seq_profile = u32::from(self.seq_profile);
        s.frame_width_bits_minus_1 = rest.frame_width_bits_minus_1;
        s.frame_height_bits_minus_1 = rest.frame_height_bits_minus_1;
        s.max_frame_width_minus_1 = (self.max_frame_width - 1) as u16;
        s.max_frame_height_minus_1 = (self.max_frame_height - 1) as u16;
        s.delta_frame_id_length_minus_2 = rest.delta_frame_id_length_minus_2;
        s.additional_frame_id_length_minus_1 = rest.additional_frame_id_length_minus_1;
        s.order_hint_bits_minus_1 = self.order_hint_bits.saturating_sub(1);
        s.seq_force_integer_mv = rest.seq_force_integer_mv;
        s.seq_force_screen_content_tools = rest.seq_force_screen_content_tools;
        let mut c: StdVideoAV1ColorConfig = zeroed();
        c.flags.set_mono_chrome(self.mono_chrome.into());
        c.flags.set_color_range(rest.color_range.into());
        c.flags
            .set_separate_uv_delta_q(rest.separate_uv_delta_q.into());
        c.flags
            .set_color_description_present_flag(rest.color_description_present_flag.into());
        c.BitDepth = self.bit_depth;
        c.subsampling_x = self.subsampling_x.into();
        c.subsampling_y = self.subsampling_y.into();
        c.color_primaries = u32::from(rest.color_primaries);
        c.transfer_characteristics = u32::from(rest.transfer_characteristics);
        c.matrix_coefficients = u32::from(rest.matrix_coefficients);
        c.chroma_sample_position = u32::from(rest.chroma_sample_position);
        let mut t: StdVideoAV1TimingInfo = zeroed();
        if let Some(timing) = rest.timing_info {
            t.flags
                .set_equal_picture_interval(timing.equal_picture_interval.into());
            t.num_units_in_display_tick = timing.num_units_in_display_tick;
            t.time_scale = timing.time_scale;
            t.num_ticks_per_picture_minus_1 = timing.num_ticks_per_picture_minus_1;
        }
        let mut inner = Box::new(SequenceStdInner {
            seq: s,
            color: c,
            timing: t,
            has_timing: rest.timing_info.is_some(),
        });
        inner.link();
        SequenceStd { inner }
    }
}

/// `frame_type`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FrameType {
    /// 0.
    Key,
    /// 1.
    Inter,
    /// 2.
    IntraOnly,
    /// 3.
    Switch,
}

impl FrameType {
    fn from_raw(v: u32) -> FrameType {
        match v {
            0 => FrameType::Key,
            1 => FrameType::Inter,
            2 => FrameType::IntraOnly,
            _ => FrameType::Switch,
        }
    }

    fn raw(self) -> u32 {
        match self {
            FrameType::Key => 0,
            FrameType::Inter => 1,
            FrameType::IntraOnly => 2,
            FrameType::Switch => 3,
        }
    }
}

/// `film_grain_params()` (5.9.30).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct FilmGrain {
    apply_grain: bool,
    grain_seed: u16,
    update_grain: bool,
    film_grain_params_ref_idx: u8,
    num_y_points: u8,
    point_y_value: [u8; 14],
    point_y_scaling: [u8; 14],
    chroma_scaling_from_luma: bool,
    num_cb_points: u8,
    point_cb_value: [u8; 10],
    point_cb_scaling: [u8; 10],
    num_cr_points: u8,
    point_cr_value: [u8; 10],
    point_cr_scaling: [u8; 10],
    grain_scaling_minus_8: u8,
    ar_coeff_lag: u8,
    ar_coeffs_y_plus_128: [u8; 24],
    ar_coeffs_cb_plus_128: [u8; 25],
    ar_coeffs_cr_plus_128: [u8; 25],
    ar_coeff_shift_minus_6: u8,
    grain_scale_shift: u8,
    cb_mult: u8,
    cb_luma_mult: u8,
    cb_offset: u16,
    cr_mult: u8,
    cr_luma_mult: u8,
    cr_offset: u16,
    overlap_flag: bool,
    clip_to_restricted_range: bool,
}

impl FilmGrain {
    fn to_std(self) -> StdVideoAV1FilmGrain {
        let mut g: StdVideoAV1FilmGrain = zeroed();
        g.flags
            .set_chroma_scaling_from_luma(self.chroma_scaling_from_luma.into());
        g.flags.set_overlap_flag(self.overlap_flag.into());
        g.flags
            .set_clip_to_restricted_range(self.clip_to_restricted_range.into());
        g.flags.set_update_grain(self.update_grain.into());
        g.grain_scaling_minus_8 = self.grain_scaling_minus_8;
        g.ar_coeff_lag = self.ar_coeff_lag;
        g.ar_coeff_shift_minus_6 = self.ar_coeff_shift_minus_6;
        g.grain_scale_shift = self.grain_scale_shift;
        g.grain_seed = self.grain_seed;
        g.film_grain_params_ref_idx = self.film_grain_params_ref_idx;
        g.num_y_points = self.num_y_points;
        g.point_y_value = self.point_y_value;
        g.point_y_scaling = self.point_y_scaling;
        g.num_cb_points = self.num_cb_points;
        g.point_cb_value = self.point_cb_value;
        g.point_cb_scaling = self.point_cb_scaling;
        g.num_cr_points = self.num_cr_points;
        g.point_cr_value = self.point_cr_value;
        g.point_cr_scaling = self.point_cr_scaling;
        g.ar_coeffs_y_plus_128 = self.ar_coeffs_y_plus_128.map(|v| v as i8);
        g.ar_coeffs_cb_plus_128 = self.ar_coeffs_cb_plus_128.map(|v| v as i8);
        g.ar_coeffs_cr_plus_128 = self.ar_coeffs_cr_plus_128.map(|v| v as i8);
        g.cb_mult = self.cb_mult;
        g.cb_luma_mult = self.cb_luma_mult;
        g.cb_offset = self.cb_offset;
        g.cr_mult = self.cr_mult;
        g.cr_luma_mult = self.cr_luma_mult;
        g.cr_offset = self.cr_offset;
        g
    }
}

/// `tile_info()` results.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
struct TileInfo {
    uniform: bool,
    cols: u32,
    rows: u32,
    cols_log2: u32,
    rows_log2: u32,
    mi_col_starts: Vec<u16>,
    mi_row_starts: Vec<u16>,
    width_in_sbs_minus_1: Vec<u16>,
    height_in_sbs_minus_1: Vec<u16>,
    context_update_tile_id: u32,
    tile_size_bytes: u32,
}

/// Loop filter parameters (5.9.11) as they stand for the frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct LoopFilter {
    level: [u8; 4],
    sharpness: u8,
    delta_enabled: bool,
    delta_update: bool,
    update_ref_delta: u8,
    ref_deltas: [i8; 8],
    update_mode_delta: u8,
    mode_deltas: [i8; 2],
}

/// The frame header fields only the std structure needs.
#[derive(Clone, PartialEq, Debug, Default)]
struct FrameRest {
    allow_screen_content_tools: bool,
    force_integer_mv: bool,
    frame_size_override_flag: bool,
    buffer_removal_time_present_flag: bool,
    allow_intrabc: bool,
    frame_refs_short_signaling: bool,
    allow_high_precision_mv: bool,
    is_filter_switchable: bool,
    interpolation_filter: u8,
    is_motion_mode_switchable: bool,
    use_ref_frame_mvs: bool,
    use_superres: bool,
    coded_denom: u8,
    render_and_frame_size_different: bool,
    tile: TileInfo,
    base_q_idx: u8,
    /// DeltaQYDc, DeltaQUDc, DeltaQUAc, DeltaQVDc, DeltaQVAc.
    delta_q: [i8; 5],
    diff_uv_delta: bool,
    using_qmatrix: bool,
    qm: [u8; 3],
    segmentation_update_map: bool,
    segmentation_temporal_update: bool,
    segmentation_update_data: bool,
    feature_enabled: [u8; 8],
    feature_data: [[i16; 8]; 8],
    delta_q_present: bool,
    delta_q_res: u8,
    delta_lf_present: bool,
    delta_lf_res: u8,
    delta_lf_multi: bool,
    loop_filter: LoopFilter,
    cdef_damping_minus_3: u8,
    cdef_bits: u8,
    cdef_strengths: [[u8; 8]; 4],
    restoration_type: [u8; 3],
    restoration_size: [u16; 3],
    uses_lr: bool,
    uses_chroma_lr: bool,
    tx_mode: u8,
    reference_select: bool,
    skip_mode_present: bool,
    skip_mode_frame: [u8; 2],
    allow_warped_motion: bool,
    reduced_tx_set: bool,
    gm_type: [u8; 8],
    gm_params: [[i32; 6]; 8],
    film_grain: FilmGrain,
    expected_frame_id: [u32; 8],
}

/// A frame header (5.9) with the values derived while parsing it. Public
/// fields are what the decoder needs for its DPB, for Vulkan's reference
/// information and for output; the rest (tile info, quantization,
/// segmentation, loop filter, CDEF, loop restoration, global motion, film
/// grain, ...) reaches Vulkan through [`FrameHeader::to_std`].
#[derive(Clone, PartialEq, Debug)]
pub struct FrameHeader {
    /// `show_existing_frame`.
    pub show_existing_frame: bool,
    /// `frame_to_show_map_idx`.
    pub frame_to_show_map_idx: u8,
    /// `frame_type` (the shown frame's type with `show_existing_frame`).
    pub frame_type: FrameType,
    /// `show_frame` (1 with `show_existing_frame`).
    pub show_frame: bool,
    /// `showable_frame`.
    pub showable_frame: bool,
    /// `error_resilient_mode`.
    pub error_resilient_mode: bool,
    /// `disable_cdf_update`.
    pub disable_cdf_update: bool,
    /// `disable_frame_end_update_cdf`.
    pub disable_frame_end_update_cdf: bool,
    /// `primary_ref_frame` (7 = none).
    pub primary_ref_frame: u8,
    /// `refresh_frame_flags` (0xFF for key frames shown with
    /// `show_existing_frame`, which refresh every slot).
    pub refresh_frame_flags: u8,
    /// `ref_frame_idx[i]` for LAST_FRAME .. ALTREF_FRAME (inter frames).
    pub ref_frame_idx: [u8; 7],
    /// `order_hint`.
    pub order_hint: u32,
    /// `OrderHints[refFrame]` for refFrame 0 (INTRA_FRAME, unused) to 7.
    pub order_hints: [u32; 8],
    /// `RefFrameSignBias[refFrame]`.
    pub ref_frame_sign_bias: [bool; 8],
    /// `current_frame_id` (when `frame_id_numbers_present_flag`).
    pub current_frame_id: u32,
    /// `FrameIsIntra`.
    pub frame_is_intra: bool,
    /// `UpscaledWidth`.
    pub upscaled_width: u32,
    /// `FrameWidth`.
    pub frame_width: u32,
    /// `FrameHeight`.
    pub frame_height: u32,
    /// `RenderWidth`.
    pub render_width: u32,
    /// `RenderHeight`.
    pub render_height: u32,
    /// `segmentation_enabled`.
    pub segmentation_enabled: bool,
    /// `apply_grain` (film grain present and applied to this frame).
    pub apply_grain: bool,
    /// `TileCols` × `TileRows`.
    pub tile_count: u32,
    rest: FrameRest,
}

impl FrameHeader {
    /// The std structure owner (`StdVideoDecodeAV1PictureInfo` and
    /// everything it points to). `referenceNameSlotIndices` and the
    /// reference information are the decoder's (its DPB slots).
    pub fn to_std(&self, sequence: &SequenceHeader) -> PictureStd {
        let rest = &self.rest;
        let mut p: StdVideoDecodeAV1PictureInfo = zeroed();
        let f = &mut p.flags;
        f.set_error_resilient_mode(self.error_resilient_mode.into());
        f.set_disable_cdf_update(self.disable_cdf_update.into());
        f.set_use_superres(rest.use_superres.into());
        f.set_render_and_frame_size_different(rest.render_and_frame_size_different.into());
        f.set_allow_screen_content_tools(rest.allow_screen_content_tools.into());
        f.set_is_filter_switchable(rest.is_filter_switchable.into());
        f.set_force_integer_mv(rest.force_integer_mv.into());
        f.set_frame_size_override_flag(rest.frame_size_override_flag.into());
        f.set_buffer_removal_time_present_flag(rest.buffer_removal_time_present_flag.into());
        f.set_allow_intrabc(rest.allow_intrabc.into());
        f.set_frame_refs_short_signaling(rest.frame_refs_short_signaling.into());
        f.set_allow_high_precision_mv(rest.allow_high_precision_mv.into());
        f.set_is_motion_mode_switchable(rest.is_motion_mode_switchable.into());
        f.set_use_ref_frame_mvs(rest.use_ref_frame_mvs.into());
        f.set_disable_frame_end_update_cdf(self.disable_frame_end_update_cdf.into());
        f.set_allow_warped_motion(rest.allow_warped_motion.into());
        f.set_reduced_tx_set(rest.reduced_tx_set.into());
        f.set_reference_select(rest.reference_select.into());
        f.set_skip_mode_present(rest.skip_mode_present.into());
        f.set_delta_q_present(rest.delta_q_present.into());
        f.set_delta_lf_present(rest.delta_lf_present.into());
        f.set_delta_lf_multi(rest.delta_lf_multi.into());
        f.set_segmentation_enabled(self.segmentation_enabled.into());
        f.set_segmentation_update_map(rest.segmentation_update_map.into());
        f.set_segmentation_temporal_update(rest.segmentation_temporal_update.into());
        f.set_segmentation_update_data(rest.segmentation_update_data.into());
        f.set_UsesLr(rest.uses_lr.into());
        f.set_usesChromaLr(rest.uses_chroma_lr.into());
        f.set_apply_grain(self.apply_grain.into());
        p.frame_type = self.frame_type.raw();
        p.current_frame_id = self.current_frame_id;
        p.OrderHint = self.order_hint as u8;
        p.primary_ref_frame = self.primary_ref_frame;
        p.refresh_frame_flags = self.refresh_frame_flags;
        p.interpolation_filter = u32::from(rest.interpolation_filter);
        p.TxMode = u32::from(rest.tx_mode);
        p.delta_q_res = rest.delta_q_res;
        p.delta_lf_res = rest.delta_lf_res;
        p.SkipModeFrame = rest.skip_mode_frame;
        p.coded_denom = rest.coded_denom;
        p.OrderHints = self.order_hints.map(|h| h as u8);
        p.expectedFrameId = rest.expected_frame_id;

        let t = &rest.tile;
        let mut tile: StdVideoAV1TileInfo = zeroed();
        tile.flags.set_uniform_tile_spacing_flag(t.uniform.into());
        tile.TileCols = t.cols as u8;
        tile.TileRows = t.rows as u8;
        tile.context_update_tile_id = t.context_update_tile_id as u16;
        tile.tile_size_bytes_minus_1 = t.tile_size_bytes.saturating_sub(1) as u8;
        let mut mi_col_starts = [0u16; 65];
        let mut mi_row_starts = [0u16; 65];
        let mut width_in_sbs_minus_1 = [0u16; 64];
        let mut height_in_sbs_minus_1 = [0u16; 64];
        for (i, &v) in t.mi_col_starts.iter().enumerate().take(65) {
            mi_col_starts[i] = v;
        }
        for (i, &v) in t.mi_row_starts.iter().enumerate().take(65) {
            mi_row_starts[i] = v;
        }
        for (i, &v) in t.width_in_sbs_minus_1.iter().enumerate().take(64) {
            width_in_sbs_minus_1[i] = v;
        }
        for (i, &v) in t.height_in_sbs_minus_1.iter().enumerate().take(64) {
            height_in_sbs_minus_1[i] = v;
        }

        let mut q: StdVideoAV1Quantization = zeroed();
        q.flags.set_using_qmatrix(rest.using_qmatrix.into());
        q.flags.set_diff_uv_delta(rest.diff_uv_delta.into());
        q.base_q_idx = rest.base_q_idx;
        q.DeltaQYDc = rest.delta_q[0];
        q.DeltaQUDc = rest.delta_q[1];
        q.DeltaQUAc = rest.delta_q[2];
        q.DeltaQVDc = rest.delta_q[3];
        q.DeltaQVAc = rest.delta_q[4];
        q.qm_y = rest.qm[0];
        q.qm_u = rest.qm[1];
        q.qm_v = rest.qm[2];

        let mut seg: StdVideoAV1Segmentation = zeroed();
        seg.FeatureEnabled = rest.feature_enabled;
        seg.FeatureData = rest.feature_data;

        let lfp = &rest.loop_filter;
        let mut lf: StdVideoAV1LoopFilter = zeroed();
        lf.flags
            .set_loop_filter_delta_enabled(lfp.delta_enabled.into());
        lf.flags
            .set_loop_filter_delta_update(lfp.delta_update.into());
        lf.loop_filter_level = lfp.level;
        lf.loop_filter_sharpness = lfp.sharpness;
        lf.update_ref_delta = lfp.update_ref_delta;
        lf.loop_filter_ref_deltas = lfp.ref_deltas;
        lf.update_mode_delta = lfp.update_mode_delta;
        lf.loop_filter_mode_deltas = lfp.mode_deltas;

        let mut cdef: StdVideoAV1CDEF = zeroed();
        cdef.cdef_damping_minus_3 = rest.cdef_damping_minus_3;
        cdef.cdef_bits = rest.cdef_bits;
        cdef.cdef_y_pri_strength = rest.cdef_strengths[0];
        cdef.cdef_y_sec_strength = rest.cdef_strengths[1];
        cdef.cdef_uv_pri_strength = rest.cdef_strengths[2];
        cdef.cdef_uv_sec_strength = rest.cdef_strengths[3];

        let mut lr: StdVideoAV1LoopRestoration = zeroed();
        lr.FrameRestorationType = rest.restoration_type.map(u32::from);
        lr.LoopRestorationSize = rest.restoration_size;

        let mut gm: StdVideoAV1GlobalMotion = zeroed();
        gm.GmType = rest.gm_type;
        gm.gm_params = rest.gm_params;

        let grain = if self.apply_grain {
            rest.film_grain.to_std()
        } else {
            zeroed()
        };
        let _ = sequence;
        let mut inner = Box::new(PictureStdInner {
            info: p,
            tile,
            mi_col_starts,
            mi_row_starts,
            width_in_sbs_minus_1,
            height_in_sbs_minus_1,
            quantization: q,
            segmentation: seg,
            loop_filter: lf,
            cdef,
            loop_restoration: lr,
            global_motion: gm,
            film_grain: grain,
        });
        inner.link();
        PictureStd { inner }
    }
}

/// One tile's coded data.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Tile {
    /// Tile row.
    pub row: u32,
    /// Tile column.
    pub column: u32,
    /// Offset of the tile data (after `tile_size_minus_1`) in the buffer.
    pub offset: usize,
    /// Size of the tile data in bytes.
    pub size: usize,
}

/// A tile group (5.11.1).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TileGroup {
    /// `tg_start`.
    pub tg_start: u32,
    /// `tg_end`.
    pub tg_end: u32,
    /// Its tiles, in order.
    pub tiles: Vec<Tile>,
}

/// One frame of a temporal unit: a frame header (or the header part of a
/// frame OBU) with its tile groups, or a `show_existing_frame` header.
#[derive(Clone, PartialEq, Debug)]
pub struct Frame {
    /// The header.
    pub header: FrameHeader,
    /// Offset of the OBU that carries the header (frame header or frame
    /// OBU) in the buffer.
    pub header_obu_offset: usize,
    /// Offset of the header's first byte (the OBU's payload) in the buffer.
    pub header_offset: usize,
    /// The tile groups (empty with `show_existing_frame`).
    pub tile_groups: Vec<TileGroup>,
    /// End of the frame's last OBU in the buffer (the decoder uploads
    /// `header_obu_offset..end`).
    pub end: usize,
}

/// A metadata OBU (5.8).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Metadata {
    /// `METADATA_TYPE_HDR_CLL` (1).
    HdrCll {
        /// `max_cll`.
        max_cll: u16,
        /// `max_fall`.
        max_fall: u16,
    },
    /// `METADATA_TYPE_HDR_MDCV` (2), raw values: chromaticities in 0.16
    /// fixed point (red, green, blue), `luminance_max` 24.8,
    /// `luminance_min` 18.14.
    HdrMdcv {
        /// `primary_chromaticity_x[i]`.
        primary_chromaticity_x: [u16; 3],
        /// `primary_chromaticity_y[i]`.
        primary_chromaticity_y: [u16; 3],
        /// `white_point_chromaticity_x`.
        white_point_chromaticity_x: u16,
        /// `white_point_chromaticity_y`.
        white_point_chromaticity_y: u16,
        /// `luminance_max`.
        luminance_max: u32,
        /// `luminance_min`.
        luminance_min: u32,
    },
    /// Any other metadata type, skipped.
    Other {
        /// `metadata_type`.
        metadata_type: u64,
    },
}

/// The HDR metadata of a list of metadata OBUs (the first of each kind,
/// units converted).
pub fn metadata_hdr(metadata: &[Metadata]) -> HdrMetadata {
    let mut hdr = HdrMetadata::default();
    for m in metadata {
        match *m {
            Metadata::HdrCll { max_cll, max_fall } if hdr.content_light.is_none() => {
                hdr.content_light = Some(ContentLightLevel { max_cll, max_fall });
            }
            Metadata::HdrMdcv {
                primary_chromaticity_x: x,
                primary_chromaticity_y: y,
                white_point_chromaticity_x: wx,
                white_point_chromaticity_y: wy,
                luminance_max,
                luminance_min,
            } if hdr.mastering.is_none() => {
                let c = |v: u16| f64::from(v) / 65536.0;
                hdr.mastering = Some(MasteringDisplay {
                    primaries: [(c(x[0]), c(y[0])), (c(x[1]), c(y[1])), (c(x[2]), c(y[2]))],
                    white_point: (c(wx), c(wy)),
                    max_luminance: f64::from(luminance_max) / 256.0,
                    min_luminance: f64::from(luminance_min) / 16384.0,
                });
            }
            _ => {}
        }
    }
    hdr
}

/// What one temporal unit held.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct TemporalUnit {
    /// A sequence header OBU arrived that differs from the previous one
    /// (the decoder recreates its session parameters; a first one counts).
    pub new_sequence_header: bool,
    /// The frames, in order (shown and hidden).
    pub frames: Vec<Frame>,
    /// The metadata OBUs.
    pub metadata: Vec<Metadata>,
}

/// The saved state of one reference slot (7.20).
#[derive(Clone, Copy, PartialEq, Debug)]
struct RefSlot {
    valid: bool,
    frame_id: u32,
    upscaled_width: u32,
    frame_width: u32,
    frame_height: u32,
    render_width: u32,
    render_height: u32,
    frame_type: FrameType,
    order_hint: u32,
    saved_order_hints: [u32; 8],
    gm_params: [[i32; 6]; 8],
    loop_filter_ref_deltas: [i8; 8],
    loop_filter_mode_deltas: [i8; 2],
    feature_enabled: [u8; 8],
    feature_data: [[i16; 8]; 8],
    film_grain: FilmGrain,
}

/// `loop_filter_ref_deltas` of `setup_past_independence()`.
const DEFAULT_LF_REF_DELTAS: [i8; 8] = [1, 0, 0, 0, -1, 0, -1, -1];
/// The identity warp of every reference.
const DEFAULT_GM_PARAMS: [[i32; 6]; 8] = [[0, 0, 1 << 16, 0, 0, 1 << 16]; 8];

impl Default for RefSlot {
    fn default() -> RefSlot {
        RefSlot {
            valid: false,
            frame_id: 0,
            upscaled_width: 0,
            frame_width: 0,
            frame_height: 0,
            render_width: 0,
            render_height: 0,
            frame_type: FrameType::Key,
            order_hint: 0,
            saved_order_hints: [0; 8],
            gm_params: DEFAULT_GM_PARAMS,
            loop_filter_ref_deltas: DEFAULT_LF_REF_DELTAS,
            loop_filter_mode_deltas: [0; 2],
            feature_enabled: [0; 8],
            feature_data: [[0; 8]; 8],
            film_grain: FilmGrain::default(),
        }
    }
}

/// The parsing process's variables that persist from frame to frame.
#[derive(Clone, Debug, Default)]
struct State {
    slots: [RefSlot; NUM_REF_FRAMES],
    order_hints: [u32; 8],
    ref_frame_sign_bias: [bool; 8],
    current_frame_id: u32,
}

/// The AV1 parser with the reference state of the parsing process. `Send`.
#[derive(Clone, Debug, Default)]
pub struct Parser {
    sequence: Option<SequenceHeader>,
    state: State,
}

/// `tile_log2(blkSize, target)`.
fn tile_log2(blk: u32, target: u32) -> u32 {
    let mut k = 0;
    while (u64::from(blk) << k) < u64::from(target) {
        k += 1;
    }
    k
}

/// `inverse_recenter(r, v)`.
fn inverse_recenter(r: i32, v: i32) -> i32 {
    if v > 2 * r {
        v
    } else if v & 1 != 0 {
        r - ((v + 1) >> 1)
    } else {
        r + (v >> 1)
    }
}

/// `decode_subexp(numSyms)`.
fn decode_subexp(r: &mut BitReader<'_, '_>, num_syms: i32) -> Result<i32, BitstreamError> {
    // ffmpeg's trace records the run of subexp_more_bits as one value, the
    // number of ones.
    let mut i = 0;
    let mut mk = 0;
    let k = 3;
    loop {
        let b2 = if i > 0 { k + i - 1 } else { k };
        let a = 1 << b2;
        if num_syms <= mk + 3 * a {
            r.record("subexp_more_bits", &[], i64::from(i));
            let v = r.ns((num_syms - mk) as u32, "subexp_final_bits")? as i32;
            return Ok(v + mk);
        }
        if r.read(1)? == 1 {
            i += 1;
            mk += a;
            if i > 24 {
                return Err(invalid("subexp_more_bits", "too many"));
            }
        } else {
            r.record("subexp_more_bits", &[], i64::from(i));
            let v = r.f(b2 as u32, "subexp_bits")? as i32;
            return Ok(v + mk);
        }
    }
}

impl Parser {
    /// A parser without sequence header.
    pub fn new() -> Parser {
        Parser::default()
    }

    /// The current sequence header.
    pub fn sequence_header(&self) -> Option<&SequenceHeader> {
        self.sequence.as_ref()
    }

    /// Parses the `configOBUs` of an `av1C` record (or any OBUs before the
    /// first temporal unit): takes their sequence header.
    pub fn parse_config_obus(&mut self, obus: &[u8]) -> Result<(), BitstreamError> {
        for obu in self::obus(obus) {
            let obu = obu?;
            if obu.header.obu_type == ObuType::SequenceHeader {
                let mut r = BitReader::new(obu.payload, None);
                self.sequence = Some(SequenceHeader::parse(&mut r)?);
            }
        }
        Ok(())
    }

    /// Parses one temporal unit (a packet), updating the reference state
    /// after each frame. A frame header before any sequence header is
    /// [`BitstreamError::MissingParameterSet`].
    pub fn parse_temporal_unit(
        &mut self,
        data: &[u8],
        mut trace: Option<&mut Trace>,
    ) -> Result<TemporalUnit, BitstreamError> {
        let mut unit = TemporalUnit::default();
        // The frame whose tile groups are still to come.
        let mut pending: Option<Frame> = None;
        let mut next_tile = 0u32;
        for obu in obus(data) {
            let obu = obu?;
            obu_header(&data[obu.offset..], trace.as_deref_mut())?;
            let h = obu.header;
            let end = obu.payload_offset + obu.payload.len();
            // 7.5: OBUs outside operating point 0.
            if !matches!(
                h.obu_type,
                ObuType::SequenceHeader | ObuType::TemporalDelimiter | ObuType::Padding
            ) && h.has_extension
                && let Some(seq) = &self.sequence
            {
                let idc = u32::from(seq.operating_point_idc);
                if idc != 0
                    && ((idc >> h.temporal_id) & 1 == 0
                        || (idc >> (u32::from(h.spatial_id) + 8)) & 1 == 0)
                {
                    continue;
                }
            }
            let mut r = BitReader::new(obu.payload, trace.as_deref_mut());
            match h.obu_type {
                ObuType::SequenceHeader => {
                    let seq = SequenceHeader::parse(&mut r)?;
                    if self.sequence.as_ref() != Some(&seq) {
                        unit.new_sequence_header = true;
                        self.sequence = Some(seq);
                    }
                }
                ObuType::TemporalDelimiter => {}
                ObuType::FrameHeader | ObuType::RedundantFrameHeader | ObuType::Frame => {
                    if pending.is_some() {
                        if h.obu_type == ObuType::Frame {
                            return Err(BitstreamError::Invalid(
                                "frame OBU inside an unfinished frame".into(),
                            ));
                        }
                        // frame_header_copy(): a repeated header.
                        if let Some(frame) = pending.as_mut() {
                            frame.end = end;
                        }
                        continue;
                    }
                    let header = self.frame_header(&mut r, h)?;
                    let mut frame = Frame {
                        header,
                        header_obu_offset: obu.offset,
                        header_offset: obu.payload_offset,
                        tile_groups: Vec::new(),
                        end,
                    };
                    if frame.header.show_existing_frame {
                        if h.obu_type == ObuType::Frame {
                            return Err(invalid("show_existing_frame", "in a frame OBU"));
                        }
                        self.show_existing(&frame.header);
                        unit.frames.push(frame);
                        continue;
                    }
                    next_tile = 0;
                    if h.obu_type == ObuType::Frame {
                        r.align()?;
                        let start = r.position() / 8;
                        let group = self.tile_group(
                            &mut r,
                            &frame.header,
                            obu.payload_offset,
                            start,
                            obu.payload.len(),
                            &mut next_tile,
                        )?;
                        frame.tile_groups.push(group);
                        if next_tile == frame.header.tile_count {
                            self.update_refs(&frame.header);
                            unit.frames.push(frame);
                            continue;
                        }
                    }
                    pending = Some(frame);
                }
                ObuType::TileGroup => {
                    let Some(mut frame) = pending.take() else {
                        return Err(BitstreamError::Invalid(
                            "tile group without a frame header".into(),
                        ));
                    };
                    let group = self.tile_group(
                        &mut r,
                        &frame.header,
                        obu.payload_offset,
                        0,
                        obu.payload.len(),
                        &mut next_tile,
                    )?;
                    frame.tile_groups.push(group);
                    frame.end = end;
                    if next_tile == frame.header.tile_count {
                        self.update_refs(&frame.header);
                        unit.frames.push(frame);
                    } else {
                        pending = Some(frame);
                    }
                }
                ObuType::Metadata => unit.metadata.push(parse_metadata(&mut r)?),
                ObuType::TileList => {
                    return Err(BitstreamError::Unsupported(
                        "AV1 large-scale tile lists".into(),
                    ));
                }
                ObuType::Padding | ObuType::Reserved(_) => {}
            }
        }
        if pending.is_some() {
            return Err(BitstreamError::Truncated);
        }
        Ok(unit)
    }

    /// Forgets the reference state (every slot invalid), keeping the
    /// sequence header: a loop or seek follows, and the next temporal unit
    /// starts with a key frame.
    pub fn reset(&mut self) {
        self.state = State::default();
    }

    /// `get_relative_dist(a, b)`.
    fn relative_dist(seq: &SequenceHeader, a: u32, b: u32) -> i32 {
        if !seq.enable_order_hint || seq.order_hint_bits == 0 {
            return 0;
        }
        let bits = u32::from(seq.order_hint_bits);
        let diff = a.wrapping_sub(b) as i32;
        let m = 1i32 << (bits - 1);
        (diff & (m - 1)) - (diff & m)
    }

    /// `uncompressed_header()` (5.9.2) with the derivations it needs.
    fn frame_header(
        &mut self,
        r: &mut BitReader<'_, '_>,
        obu: ObuHeader,
    ) -> Result<FrameHeader, BitstreamError> {
        let seq = self
            .sequence
            .clone()
            .ok_or(BitstreamError::MissingParameterSet {
                kind: "sequence header",
                id: 0,
            })?;
        let srest = &seq.rest;
        let id_len = seq.id_len();
        let all_frames = 0xFFu8;
        let mut h = FrameHeader {
            show_existing_frame: false,
            frame_to_show_map_idx: 0,
            frame_type: FrameType::Key,
            show_frame: true,
            showable_frame: false,
            error_resilient_mode: false,
            disable_cdf_update: false,
            disable_frame_end_update_cdf: false,
            primary_ref_frame: PRIMARY_REF_NONE,
            refresh_frame_flags: 0,
            ref_frame_idx: [0; 7],
            order_hint: 0,
            order_hints: self.state.order_hints,
            ref_frame_sign_bias: self.state.ref_frame_sign_bias,
            current_frame_id: 0,
            frame_is_intra: true,
            upscaled_width: 0,
            frame_width: 0,
            frame_height: 0,
            render_width: 0,
            render_height: 0,
            segmentation_enabled: false,
            apply_grain: false,
            tile_count: 0,
            rest: FrameRest::default(),
        };
        let temporal_point_info = |r: &mut BitReader<'_, '_>| -> Result<(), BitstreamError> {
            if let Some(model) = srest.decoder_model_info
                && srest.timing_info.is_some_and(|t| !t.equal_picture_interval)
            {
                r.f(
                    u32::from(model.frame_presentation_time_length_minus_1) + 1,
                    "frame_presentation_time",
                )?;
            }
            Ok(())
        };
        if seq.reduced_still_picture_header {
            h.frame_type = FrameType::Key;
            h.frame_is_intra = true;
            h.show_frame = true;
            h.showable_frame = false;
        } else {
            h.show_existing_frame = r.flag("show_existing_frame")?;
            if h.show_existing_frame {
                h.frame_to_show_map_idx = r.f(3, "frame_to_show_map_idx")? as u8;
                temporal_point_info(r)?;
                let slot = self.state.slots[usize::from(h.frame_to_show_map_idx)];
                h.current_frame_id = slot.frame_id;
                if seq.frame_id_numbers_present_flag {
                    h.current_frame_id = r.f(id_len, "display_frame_id")?;
                }
                h.frame_type = slot.frame_type;
                h.refresh_frame_flags = if h.frame_type == FrameType::Key {
                    all_frames
                } else {
                    0
                };
                h.show_frame = true;
                h.frame_is_intra = matches!(h.frame_type, FrameType::Key | FrameType::IntraOnly);
                h.order_hint = slot.order_hint;
                h.order_hints = slot.saved_order_hints;
                h.upscaled_width = slot.upscaled_width;
                h.frame_width = slot.frame_width;
                h.frame_height = slot.frame_height;
                h.render_width = slot.render_width;
                h.render_height = slot.render_height;
                if seq.film_grain_params_present {
                    h.rest.film_grain = slot.film_grain;
                    h.apply_grain = slot.film_grain.apply_grain;
                }
                return Ok(h);
            }
            h.frame_type = FrameType::from_raw(r.f(2, "frame_type")?);
            h.frame_is_intra = matches!(h.frame_type, FrameType::Key | FrameType::IntraOnly);
            h.show_frame = r.flag("show_frame")?;
            if h.show_frame {
                temporal_point_info(r)?;
                h.showable_frame = h.frame_type != FrameType::Key;
            } else {
                h.showable_frame = r.flag("showable_frame")?;
            }
            h.error_resilient_mode = if h.frame_type == FrameType::Switch
                || (h.frame_type == FrameType::Key && h.show_frame)
            {
                true
            } else {
                r.flag("error_resilient_mode")?
            };
        }
        if h.frame_type == FrameType::Key && h.show_frame {
            for slot in &mut self.state.slots {
                slot.valid = false;
                slot.order_hint = 0;
            }
            for i in 0..REFS_PER_FRAME {
                self.state.order_hints[1 + i] = 0;
            }
            h.order_hints = self.state.order_hints;
        }
        h.disable_cdf_update = r.flag("disable_cdf_update")?;
        let rest = &mut h.rest;
        rest.allow_screen_content_tools =
            if srest.seq_force_screen_content_tools == SELECT_SCREEN_CONTENT_TOOLS {
                r.flag("allow_screen_content_tools")?
            } else {
                srest.seq_force_screen_content_tools != 0
            };
        if rest.allow_screen_content_tools {
            rest.force_integer_mv = if srest.seq_force_integer_mv == SELECT_INTEGER_MV {
                r.flag("force_integer_mv")?
            } else {
                srest.seq_force_integer_mv != 0
            };
        }
        if h.frame_is_intra {
            rest.force_integer_mv = true;
        }
        if seq.frame_id_numbers_present_flag {
            let current = r.f(id_len, "current_frame_id")?;
            // mark_ref_frames(idLen) (5.9.4).
            let diff_len = u32::from(srest.delta_frame_id_length_minus_2) + 2;
            for slot in &mut self.state.slots {
                if current > (1 << diff_len) {
                    if slot.frame_id > current || slot.frame_id < current - (1 << diff_len) {
                        slot.valid = false;
                    }
                } else if slot.frame_id > current
                    && slot.frame_id < (1 << id_len) + current - (1 << diff_len)
                {
                    slot.valid = false;
                }
            }
            h.current_frame_id = current;
            self.state.current_frame_id = current;
        }
        rest.frame_size_override_flag = if h.frame_type == FrameType::Switch {
            true
        } else if seq.reduced_still_picture_header {
            false
        } else {
            r.flag("frame_size_override_flag")?
        };
        h.order_hint = r.f(u32::from(seq.order_hint_bits), "order_hint")?;
        h.primary_ref_frame = if h.frame_is_intra || h.error_resilient_mode {
            PRIMARY_REF_NONE
        } else {
            r.f(3, "primary_ref_frame")? as u8
        };
        if let Some(model) = srest.decoder_model_info {
            rest.buffer_removal_time_present_flag = r.flag("buffer_removal_time_present_flag")?;
            if rest.buffer_removal_time_present_flag {
                for (op, &idc) in srest.operating_point_idc.iter().enumerate() {
                    if srest.decoder_model_present_for_this_op[op] {
                        let idc = u32::from(idc);
                        let in_temporal = (idc >> obu.temporal_id) & 1 != 0;
                        let in_spatial = (idc >> (u32::from(obu.spatial_id) + 8)) & 1 != 0;
                        if idc == 0 || (in_temporal && in_spatial) {
                            r.fi(
                                u32::from(model.buffer_removal_time_length_minus_1) + 1,
                                "buffer_removal_time",
                                &[op as u32],
                            )?;
                        }
                    }
                }
            }
        }
        h.refresh_frame_flags = if h.frame_type == FrameType::Switch
            || (h.frame_type == FrameType::Key && h.show_frame)
        {
            all_frames
        } else {
            r.f(8, "refresh_frame_flags")? as u8
        };
        if h.frame_type == FrameType::IntraOnly && h.refresh_frame_flags == all_frames {
            return Err(invalid("refresh_frame_flags", 0xFF));
        }
        if (!h.frame_is_intra || h.refresh_frame_flags != all_frames)
            && h.error_resilient_mode
            && seq.enable_order_hint
        {
            for i in 0..NUM_REF_FRAMES {
                let hint = r.fi(
                    u32::from(seq.order_hint_bits),
                    "ref_order_hint",
                    &[i as u32],
                )?;
                let slot = &mut self.state.slots[i];
                if hint != slot.order_hint || !slot.valid {
                    // 7.20: an unavailable reference with this order hint.
                    *slot = RefSlot {
                        order_hint: hint,
                        ..RefSlot::default()
                    };
                }
            }
        }
        let rest = &mut h.rest;
        if h.frame_is_intra {
            self.frame_size(r, &seq, &mut h)?;
            self.render_size(r, &mut h)?;
            if h.rest.allow_screen_content_tools && h.upscaled_width == h.frame_width {
                h.rest.allow_intrabc = r.flag("allow_intrabc")?;
            }
        } else {
            if seq.enable_order_hint {
                rest.frame_refs_short_signaling = r.flag("frame_refs_short_signaling")?;
                if rest.frame_refs_short_signaling {
                    let last = r.f(3, "last_frame_idx")? as u8;
                    let gold = r.f(3, "gold_frame_idx")? as u8;
                    h.ref_frame_idx = self.set_frame_refs(&seq, h.order_hint, last, gold);
                }
            }
            for i in 0..REFS_PER_FRAME {
                if !h.rest.frame_refs_short_signaling {
                    h.ref_frame_idx[i] = r.fi(3, "ref_frame_idx", &[i as u32])? as u8;
                }
                if seq.frame_id_numbers_present_flag {
                    let n = u32::from(srest.delta_frame_id_length_minus_2) + 2;
                    let delta = r.fi(n, "delta_frame_id_minus1", &[i as u32])? + 1;
                    h.rest.expected_frame_id[i + 1] =
                        (h.current_frame_id + (1 << id_len) - delta) % (1 << id_len);
                }
            }
            if h.rest.frame_size_override_flag && !h.error_resilient_mode {
                self.frame_size_with_refs(r, &seq, &mut h)?;
            } else {
                self.frame_size(r, &seq, &mut h)?;
                self.render_size(r, &mut h)?;
            }
            let rest = &mut h.rest;
            rest.allow_high_precision_mv = if rest.force_integer_mv {
                false
            } else {
                r.flag("allow_high_precision_mv")?
            };
            rest.is_filter_switchable = r.flag("is_filter_switchable")?;
            rest.interpolation_filter = if rest.is_filter_switchable {
                4
            } else {
                r.f(2, "interpolation_filter")? as u8
            };
            rest.is_motion_mode_switchable = r.flag("is_motion_mode_switchable")?;
            rest.use_ref_frame_mvs = if h.error_resilient_mode || !srest.enable_ref_frame_mvs {
                false
            } else {
                r.flag("use_ref_frame_mvs")?
            };
            for i in 0..REFS_PER_FRAME {
                let hint = self.state.slots[usize::from(h.ref_frame_idx[i])].order_hint;
                h.order_hints[1 + i] = hint;
                h.ref_frame_sign_bias[1 + i] =
                    seq.enable_order_hint && Self::relative_dist(&seq, hint, h.order_hint) > 0;
            }
        }
        self.state.order_hints = h.order_hints;
        self.state.ref_frame_sign_bias = h.ref_frame_sign_bias;
        h.disable_frame_end_update_cdf = if seq.reduced_still_picture_header || h.disable_cdf_update
        {
            true
        } else {
            r.flag("disable_frame_end_update_cdf")?
        };
        // load_previous() or setup_past_independence().
        let previous = if h.primary_ref_frame == PRIMARY_REF_NONE {
            RefSlot::default()
        } else {
            let slot =
                self.state.slots[usize::from(h.ref_frame_idx[usize::from(h.primary_ref_frame)])];
            if slot.valid { slot } else { RefSlot::default() }
        };
        self.tile_info(r, &seq, &mut h)?;
        self.quantization_params(r, &seq, &mut h)?;
        self.segmentation_params(r, &mut h, &previous)?;
        let rest = &mut h.rest;
        if rest.base_q_idx > 0 {
            rest.delta_q_present = r.flag("delta_q_present")?;
        }
        if rest.delta_q_present {
            rest.delta_q_res = r.f(2, "delta_q_res")? as u8;
            if !rest.allow_intrabc {
                rest.delta_lf_present = r.flag("delta_lf_present")?;
            }
            if rest.delta_lf_present {
                rest.delta_lf_res = r.f(2, "delta_lf_res")? as u8;
                rest.delta_lf_multi = r.flag("delta_lf_multi")?;
            }
        }
        // CodedLossless and AllLossless.
        let mut coded_lossless = true;
        for segment in 0..8 {
            let mut qindex = i32::from(rest.base_q_idx);
            if h.segmentation_enabled && rest.feature_enabled[segment] & 1 != 0 {
                qindex = (qindex + i32::from(rest.feature_data[segment][0])).clamp(0, 255);
            }
            let lossless = qindex == 0 && rest.delta_q.iter().all(|&d| d == 0);
            if !lossless {
                coded_lossless = false;
            }
        }
        let all_lossless = coded_lossless && h.frame_width == h.upscaled_width;
        self.loop_filter_params(r, &seq, &mut h, &previous, coded_lossless)?;
        self.cdef_params(r, &seq, &mut h, coded_lossless)?;
        self.lr_params(r, &seq, &mut h, all_lossless)?;
        let rest = &mut h.rest;
        rest.tx_mode = if coded_lossless {
            0
        } else if r.flag_value("tx_mode", |v| if v { 2 } else { 1 })? {
            2
        } else {
            1
        };
        rest.reference_select = if h.frame_is_intra {
            false
        } else {
            r.flag("reference_select")?
        };
        self.skip_mode_params(r, &seq, &mut h)?;
        let rest = &mut h.rest;
        rest.allow_warped_motion =
            if h.frame_is_intra || h.error_resilient_mode || !srest.enable_warped_motion {
                false
            } else {
                r.flag("allow_warped_motion")?
            };
        rest.reduced_tx_set = r.flag("reduced_tx_set")?;
        self.global_motion_params(r, &mut h, &previous)?;
        self.film_grain_params(r, &seq, &mut h)?;
        Ok(h)
    }

    /// `frame_size()` with `superres_params()` and `compute_image_size()`.
    fn frame_size(
        &self,
        r: &mut BitReader<'_, '_>,
        seq: &SequenceHeader,
        h: &mut FrameHeader,
    ) -> Result<(), BitstreamError> {
        if h.rest.frame_size_override_flag {
            h.frame_width = r.f(
                u32::from(seq.rest.frame_width_bits_minus_1) + 1,
                "frame_width_minus_1",
            )? + 1;
            h.frame_height = r.f(
                u32::from(seq.rest.frame_height_bits_minus_1) + 1,
                "frame_height_minus_1",
            )? + 1;
            if h.frame_width > seq.max_frame_width || h.frame_height > seq.max_frame_height {
                return Err(invalid(
                    "frame_width_minus_1",
                    format!("{}x{}", h.frame_width, h.frame_height),
                ));
            }
        } else {
            h.frame_width = seq.max_frame_width;
            h.frame_height = seq.max_frame_height;
        }
        self.superres_params(r, seq, h)
    }

    /// `superres_params()`.
    fn superres_params(
        &self,
        r: &mut BitReader<'_, '_>,
        seq: &SequenceHeader,
        h: &mut FrameHeader,
    ) -> Result<(), BitstreamError> {
        if seq.rest.enable_superres {
            h.rest.use_superres = r.flag("use_superres")?;
        }
        let denom = if h.rest.use_superres {
            h.rest.coded_denom = r.f(3, "coded_denom")? as u8;
            u32::from(h.rest.coded_denom) + SUPERRES_DENOM_MIN
        } else {
            SUPERRES_NUM
        };
        h.upscaled_width = h.frame_width;
        h.frame_width = (h.upscaled_width * SUPERRES_NUM + denom / 2) / denom;
        Ok(())
    }

    /// `render_size()`.
    fn render_size(
        &self,
        r: &mut BitReader<'_, '_>,
        h: &mut FrameHeader,
    ) -> Result<(), BitstreamError> {
        h.rest.render_and_frame_size_different = r.flag("render_and_frame_size_different")?;
        if h.rest.render_and_frame_size_different {
            h.render_width = r.f(16, "render_width_minus_1")? + 1;
            h.render_height = r.f(16, "render_height_minus_1")? + 1;
        } else {
            h.render_width = h.upscaled_width;
            h.render_height = h.frame_height;
        }
        Ok(())
    }

    /// `frame_size_with_refs()`. An invalid slot (after a reset) stands in
    /// with the sequence's maximum size.
    fn frame_size_with_refs(
        &self,
        r: &mut BitReader<'_, '_>,
        seq: &SequenceHeader,
        h: &mut FrameHeader,
    ) -> Result<(), BitstreamError> {
        for i in 0..REFS_PER_FRAME {
            if r.flag_i("found_ref", &[i as u32])? {
                let slot = self.state.slots[usize::from(h.ref_frame_idx[i])];
                if slot.valid && slot.frame_width > 0 {
                    h.upscaled_width = slot.upscaled_width;
                    h.frame_width = h.upscaled_width;
                    h.frame_height = slot.frame_height;
                    h.render_width = slot.render_width;
                    h.render_height = slot.render_height;
                } else {
                    h.upscaled_width = seq.max_frame_width;
                    h.frame_width = seq.max_frame_width;
                    h.frame_height = seq.max_frame_height;
                    h.render_width = seq.max_frame_width;
                    h.render_height = seq.max_frame_height;
                }
                return self.superres_params(r, seq, h);
            }
        }
        self.frame_size(r, seq, h)?;
        self.render_size(r, h)
    }

    /// `set_frame_refs()` (7.8).
    fn set_frame_refs(&self, seq: &SequenceHeader, order_hint: u32, last: u8, gold: u8) -> [u8; 7] {
        let mut idx = [-1i32; REFS_PER_FRAME];
        idx[0] = i32::from(last);
        idx[3] = i32::from(gold); // GOLDEN_FRAME − LAST_FRAME
        let mut used = [false; NUM_REF_FRAMES];
        used[usize::from(last)] = true;
        used[usize::from(gold)] = true;
        let cur = 1i32 << (seq.order_hint_bits.max(1) - 1);
        let shifted: Vec<i32> = (0..NUM_REF_FRAMES)
            .map(|i| cur + Self::relative_dist(seq, self.state.slots[i].order_hint, order_hint))
            .collect();
        let latest_backward = |used: &[bool; 8]| {
            let mut best: Option<(usize, i32)> = None;
            for i in 0..NUM_REF_FRAMES {
                let hint = shifted[i];
                if !used[i] && hint >= cur && best.is_none_or(|(_, b)| hint >= b) {
                    best = Some((i, hint));
                }
            }
            best.map(|(i, _)| i)
        };
        let earliest_backward = |used: &[bool; 8]| {
            let mut best: Option<(usize, i32)> = None;
            for i in 0..NUM_REF_FRAMES {
                let hint = shifted[i];
                if !used[i] && hint >= cur && best.is_none_or(|(_, b)| hint < b) {
                    best = Some((i, hint));
                }
            }
            best.map(|(i, _)| i)
        };
        let latest_forward = |used: &[bool; 8]| {
            let mut best: Option<(usize, i32)> = None;
            for i in 0..NUM_REF_FRAMES {
                let hint = shifted[i];
                if !used[i] && hint < cur && best.is_none_or(|(_, b)| hint >= b) {
                    best = Some((i, hint));
                }
            }
            best.map(|(i, _)| i)
        };
        // ALTREF (6), BWDREF (4), ALTREF2 (5) relative to LAST_FRAME.
        if let Some(r) = latest_backward(&used) {
            idx[6] = r as i32;
            used[r] = true;
        }
        if let Some(r) = earliest_backward(&used) {
            idx[4] = r as i32;
            used[r] = true;
        }
        if let Some(r) = earliest_backward(&used) {
            idx[5] = r as i32;
            used[r] = true;
        }
        // Ref_Frame_List: LAST2, LAST3, BWDREF, ALTREF2, ALTREF.
        for &ref_frame in &[1usize, 2, 4, 5, 6] {
            if idx[ref_frame] < 0
                && let Some(r) = latest_forward(&used)
            {
                idx[ref_frame] = r as i32;
                used[r] = true;
            }
        }
        let mut earliest: Option<(usize, i32)> = None;
        for (i, &hint) in shifted.iter().enumerate() {
            if earliest.is_none_or(|(_, b)| hint < b) {
                earliest = Some((i, hint));
            }
        }
        let fallback = earliest.map_or(0, |(i, _)| i as i32);
        idx.map(|v| if v < 0 { fallback as u8 } else { v as u8 })
    }

    /// `tile_info()` (5.9.15).
    fn tile_info(
        &self,
        r: &mut BitReader<'_, '_>,
        seq: &SequenceHeader,
        h: &mut FrameHeader,
    ) -> Result<(), BitstreamError> {
        if h.frame_width == 0 || h.frame_height == 0 {
            return Err(invalid("FrameWidth", 0));
        }
        let mi_cols = 2 * h.frame_width.div_ceil(8);
        let mi_rows = 2 * h.frame_height.div_ceil(8);
        let sb128 = seq.rest.use_128x128_superblock;
        let (sb_cols, sb_rows, sb_shift) = if sb128 {
            ((mi_cols + 31) >> 5, (mi_rows + 31) >> 5, 5)
        } else {
            ((mi_cols + 15) >> 4, (mi_rows + 15) >> 4, 4)
        };
        let sb_size = sb_shift + 2;
        let max_tile_width_sb = MAX_TILE_WIDTH >> sb_size;
        let mut max_tile_area_sb = MAX_TILE_AREA >> (2 * sb_size);
        let min_log2_tile_cols = tile_log2(max_tile_width_sb, sb_cols);
        let max_log2_tile_cols = tile_log2(1, sb_cols.min(MAX_TILE_COLS));
        let max_log2_tile_rows = tile_log2(1, sb_rows.min(MAX_TILE_ROWS));
        let min_log2_tiles = min_log2_tile_cols.max(tile_log2(max_tile_area_sb, sb_rows * sb_cols));
        let t = &mut h.rest.tile;
        t.uniform = r.flag("uniform_tile_spacing_flag")?;
        if t.uniform {
            t.cols_log2 = min_log2_tile_cols;
            while t.cols_log2 < max_log2_tile_cols {
                if r.read(1)? == 1 {
                    t.cols_log2 += 1;
                } else {
                    break;
                }
            }
            r.record("tile_cols_log2", &[], i64::from(t.cols_log2));
            let width_sb = (sb_cols + (1 << t.cols_log2) - 1) >> t.cols_log2;
            let mut start = 0;
            while start < sb_cols {
                t.mi_col_starts.push((start << sb_shift) as u16);
                start += width_sb;
            }
            t.mi_col_starts.push(mi_cols as u16);
            t.cols = t.mi_col_starts.len() as u32 - 1;
            let min_log2_tile_rows = min_log2_tiles.saturating_sub(t.cols_log2);
            t.rows_log2 = min_log2_tile_rows;
            while t.rows_log2 < max_log2_tile_rows {
                if r.read(1)? == 1 {
                    t.rows_log2 += 1;
                } else {
                    break;
                }
            }
            r.record("tile_rows_log2", &[], i64::from(t.rows_log2));
            let height_sb = (sb_rows + (1 << t.rows_log2) - 1) >> t.rows_log2;
            let mut start = 0;
            while start < sb_rows {
                t.mi_row_starts.push((start << sb_shift) as u16);
                start += height_sb;
            }
            t.mi_row_starts.push(mi_rows as u16);
            t.rows = t.mi_row_starts.len() as u32 - 1;
            for i in 0..t.cols as usize {
                let w = (u32::from(t.mi_col_starts[i + 1]) - u32::from(t.mi_col_starts[i]))
                    .div_ceil(1 << sb_shift);
                t.width_in_sbs_minus_1.push((w - 1) as u16);
            }
            for i in 0..t.rows as usize {
                let hh = (u32::from(t.mi_row_starts[i + 1]) - u32::from(t.mi_row_starts[i]))
                    .div_ceil(1 << sb_shift);
                t.height_in_sbs_minus_1.push((hh - 1) as u16);
            }
        } else {
            let mut widest = 0;
            let mut start = 0;
            let mut i = 0u32;
            while start < sb_cols {
                t.mi_col_starts.push((start << sb_shift) as u16);
                let max_width = (sb_cols - start).min(max_tile_width_sb);
                let w = r.ns_i(max_width, "width_in_sbs_minus_1", &[i])? + 1;
                t.width_in_sbs_minus_1.push((w - 1) as u16);
                widest = widest.max(w);
                start += w;
                i += 1;
                if i > MAX_TILE_COLS {
                    return Err(invalid("TileCols", i));
                }
            }
            t.mi_col_starts.push(mi_cols as u16);
            t.cols = i;
            t.cols_log2 = tile_log2(1, t.cols);
            max_tile_area_sb = if min_log2_tiles > 0 {
                (sb_rows * sb_cols) >> (min_log2_tiles + 1)
            } else {
                sb_rows * sb_cols
            };
            let max_tile_height_sb = (max_tile_area_sb / widest.max(1)).max(1);
            let mut start = 0;
            let mut i = 0u32;
            while start < sb_rows {
                t.mi_row_starts.push((start << sb_shift) as u16);
                let max_height = (sb_rows - start).min(max_tile_height_sb);
                let hh = r.ns_i(max_height, "height_in_sbs_minus_1", &[i])? + 1;
                t.height_in_sbs_minus_1.push((hh - 1) as u16);
                start += hh;
                i += 1;
                if i > MAX_TILE_ROWS {
                    return Err(invalid("TileRows", i));
                }
            }
            t.mi_row_starts.push(mi_rows as u16);
            t.rows = i;
            t.rows_log2 = tile_log2(1, t.rows);
        }
        if t.cols > MAX_TILE_COLS || t.rows > MAX_TILE_ROWS {
            return Err(invalid("TileCols", format!("{}x{}", t.cols, t.rows)));
        }
        if t.cols_log2 > 0 || t.rows_log2 > 0 {
            t.context_update_tile_id = r.f(t.rows_log2 + t.cols_log2, "context_update_tile_id")?;
            if t.context_update_tile_id >= t.cols * t.rows {
                return Err(invalid("context_update_tile_id", t.context_update_tile_id));
            }
            t.tile_size_bytes = r.f(2, "tile_size_bytes_minus1")? + 1;
        } else {
            t.tile_size_bytes = 4;
        }
        h.tile_count = t.cols * t.rows;
        Ok(())
    }

    /// `quantization_params()` (5.9.12).
    fn quantization_params(
        &self,
        r: &mut BitReader<'_, '_>,
        seq: &SequenceHeader,
        h: &mut FrameHeader,
    ) -> Result<(), BitstreamError> {
        let rest = &mut h.rest;
        rest.base_q_idx = r.f(8, "base_q_idx")? as u8;
        let read_delta = |r: &mut BitReader<'_, '_>, name: &str| -> Result<i8, BitstreamError> {
            if r.flag(&format!("{name}.delta_coded"))? {
                Ok(r.su(7, &format!("{name}.delta_q"))? as i8)
            } else {
                Ok(0)
            }
        };
        rest.delta_q[0] = read_delta(r, "delta_q_y_dc")?;
        if seq.num_planes() > 1 {
            if seq.rest.separate_uv_delta_q {
                rest.diff_uv_delta = r.flag("diff_uv_delta")?;
            }
            rest.delta_q[1] = read_delta(r, "delta_q_u_dc")?;
            rest.delta_q[2] = read_delta(r, "delta_q_u_ac")?;
            if rest.diff_uv_delta {
                rest.delta_q[3] = read_delta(r, "delta_q_v_dc")?;
                rest.delta_q[4] = read_delta(r, "delta_q_v_ac")?;
            } else {
                rest.delta_q[3] = rest.delta_q[1];
                rest.delta_q[4] = rest.delta_q[2];
            }
        }
        rest.using_qmatrix = r.flag("using_qmatrix")?;
        if rest.using_qmatrix {
            rest.qm[0] = r.f(4, "qm_y")? as u8;
            rest.qm[1] = r.f(4, "qm_u")? as u8;
            rest.qm[2] = if !seq.rest.separate_uv_delta_q {
                rest.qm[1]
            } else {
                r.f(4, "qm_v")? as u8
            };
        }
        Ok(())
    }

    /// `segmentation_params()` (5.9.14).
    fn segmentation_params(
        &self,
        r: &mut BitReader<'_, '_>,
        h: &mut FrameHeader,
        previous: &RefSlot,
    ) -> Result<(), BitstreamError> {
        h.segmentation_enabled = r.flag("segmentation_enabled")?;
        let rest = &mut h.rest;
        if h.segmentation_enabled {
            if h.primary_ref_frame == PRIMARY_REF_NONE {
                rest.segmentation_update_map = true;
                rest.segmentation_temporal_update = false;
                rest.segmentation_update_data = true;
            } else {
                rest.segmentation_update_map = r.flag("segmentation_update_map")?;
                if rest.segmentation_update_map {
                    rest.segmentation_temporal_update = r.flag("segmentation_temporal_update")?;
                }
                rest.segmentation_update_data = r.flag("segmentation_update_data")?;
            }
            if rest.segmentation_update_data {
                for i in 0..8 {
                    for j in 0..8 {
                        let idx = [i as u32, j as u32];
                        let mut value = 0;
                        if r.flag_i("feature_enabled", &idx)? {
                            rest.feature_enabled[i] |= 1 << j;
                            let bits = SEG_FEATURE_BITS[j];
                            let limit = SEG_FEATURE_MAX[j];
                            value = if SEG_FEATURE_SIGNED[j] {
                                r.su_i(1 + bits, "feature_value", &idx)?
                                    .clamp(-limit, limit)
                            } else {
                                (r.fi(bits, "feature_value", &idx)? as i32).clamp(0, limit)
                            };
                        }
                        rest.feature_data[i][j] = value as i16;
                    }
                }
            } else {
                rest.feature_enabled = previous.feature_enabled;
                rest.feature_data = previous.feature_data;
            }
        } else {
            rest.feature_enabled = [0; 8];
            rest.feature_data = [[0; 8]; 8];
        }
        Ok(())
    }

    /// `loop_filter_params()` (5.9.11).
    fn loop_filter_params(
        &self,
        r: &mut BitReader<'_, '_>,
        seq: &SequenceHeader,
        h: &mut FrameHeader,
        previous: &RefSlot,
        coded_lossless: bool,
    ) -> Result<(), BitstreamError> {
        let lf = &mut h.rest.loop_filter;
        lf.ref_deltas = previous.loop_filter_ref_deltas;
        lf.mode_deltas = previous.loop_filter_mode_deltas;
        if coded_lossless || h.rest.allow_intrabc {
            lf.ref_deltas = DEFAULT_LF_REF_DELTAS;
            lf.mode_deltas = [0; 2];
            return Ok(());
        }
        lf.level[0] = r.fi(6, "loop_filter_level", &[0])? as u8;
        lf.level[1] = r.fi(6, "loop_filter_level", &[1])? as u8;
        if seq.num_planes() > 1 && (lf.level[0] != 0 || lf.level[1] != 0) {
            lf.level[2] = r.fi(6, "loop_filter_level", &[2])? as u8;
            lf.level[3] = r.fi(6, "loop_filter_level", &[3])? as u8;
        }
        lf.sharpness = r.f(3, "loop_filter_sharpness")? as u8;
        lf.delta_enabled = r.flag("loop_filter_delta_enabled")?;
        if lf.delta_enabled {
            lf.delta_update = r.flag("loop_filter_delta_update")?;
            if lf.delta_update {
                for i in 0..8 {
                    if r.flag_i("update_ref_delta", &[i])? {
                        lf.update_ref_delta |= 1 << i;
                        lf.ref_deltas[i as usize] =
                            r.su_i(7, "loop_filter_ref_deltas", &[i])? as i8;
                    }
                }
                for i in 0..2 {
                    if r.flag_i("update_mode_delta", &[i])? {
                        lf.update_mode_delta |= 1 << i;
                        lf.mode_deltas[i as usize] =
                            r.su_i(7, "loop_filter_mode_deltas", &[i])? as i8;
                    }
                }
            }
        }
        Ok(())
    }

    /// `cdef_params()` (5.9.19).
    fn cdef_params(
        &self,
        r: &mut BitReader<'_, '_>,
        seq: &SequenceHeader,
        h: &mut FrameHeader,
        coded_lossless: bool,
    ) -> Result<(), BitstreamError> {
        let rest = &mut h.rest;
        if coded_lossless || rest.allow_intrabc || !seq.rest.enable_cdef {
            rest.cdef_bits = 0;
            rest.cdef_damping_minus_3 = 0;
            rest.cdef_strengths = [[0; 8]; 4];
            return Ok(());
        }
        rest.cdef_damping_minus_3 = r.f(2, "cdef_damping_minus_3")? as u8;
        rest.cdef_bits = r.f(2, "cdef_bits")? as u8;
        for i in 0..(1u32 << rest.cdef_bits) {
            let s = &mut rest.cdef_strengths;
            s[0][i as usize] = r.fi(4, "cdef_y_pri_strength", &[i])? as u8;
            s[1][i as usize] = r.fi(2, "cdef_y_sec_strength", &[i])? as u8;
            if seq.num_planes() > 1 {
                s[2][i as usize] = r.fi(4, "cdef_uv_pri_strength", &[i])? as u8;
                s[3][i as usize] = r.fi(2, "cdef_uv_sec_strength", &[i])? as u8;
            }
        }
        Ok(())
    }

    /// `lr_params()` (5.9.20). Sizes are kept as `log2(size) − 5`, as
    /// `StdVideoAV1LoopRestoration` wants them.
    fn lr_params(
        &self,
        r: &mut BitReader<'_, '_>,
        seq: &SequenceHeader,
        h: &mut FrameHeader,
        all_lossless: bool,
    ) -> Result<(), BitstreamError> {
        let rest = &mut h.rest;
        if all_lossless || rest.allow_intrabc || !seq.rest.enable_restoration {
            return Ok(());
        }
        // Remap_Lr_Type: NONE, SWITCHABLE, WIENER, SGRPROJ.
        const REMAP: [u8; 4] = [0, 3, 1, 2];
        for i in 0..seq.num_planes() {
            let t = REMAP[r.fi(2, "lr_type", &[i as u32])? as usize];
            rest.restoration_type[i] = t;
            if t != 0 {
                rest.uses_lr = true;
                if i > 0 {
                    rest.uses_chroma_lr = true;
                }
            }
        }
        if rest.uses_lr {
            // ffmpeg's trace records lr_unit_shift and lr_unit_extra_shift
            // of 64×64 superblocks as one value, their sum.
            let shift = if seq.rest.use_128x128_superblock {
                r.f(1, "lr_unit_shift")? + 1
            } else {
                let mut shift = r.read(1)? as u32;
                if shift != 0 {
                    shift += r.read(1)? as u32;
                }
                r.record("lr_unit_shift", &[], i64::from(shift));
                shift
            };
            // RESTORATION_TILESIZE_MAX (256) >> (2 − shift): log2 = 6 + shift.
            let luma = 6 + shift;
            let uv_shift = if seq.subsampling_x && seq.subsampling_y && rest.uses_chroma_lr {
                r.f(1, "lr_uv_shift")?
            } else {
                0
            };
            rest.restoration_size = [
                (luma - 5) as u16,
                (luma - uv_shift - 5) as u16,
                (luma - uv_shift - 5) as u16,
            ];
        }
        Ok(())
    }

    /// `skip_mode_params()` (5.9.22).
    fn skip_mode_params(
        &self,
        r: &mut BitReader<'_, '_>,
        seq: &SequenceHeader,
        h: &mut FrameHeader,
    ) -> Result<(), BitstreamError> {
        let mut allowed = false;
        if !h.frame_is_intra && h.rest.reference_select && seq.enable_order_hint {
            let mut forward: Option<(usize, u32)> = None;
            let mut backward: Option<(usize, u32)> = None;
            for i in 0..REFS_PER_FRAME {
                let hint = self.state.slots[usize::from(h.ref_frame_idx[i])].order_hint;
                let d = Self::relative_dist(seq, hint, h.order_hint);
                if d < 0 {
                    if forward.is_none_or(|(_, f)| Self::relative_dist(seq, hint, f) > 0) {
                        forward = Some((i, hint));
                    }
                } else if d > 0
                    && backward.is_none_or(|(_, b)| Self::relative_dist(seq, hint, b) < 0)
                {
                    backward = Some((i, hint));
                }
            }
            if let Some((fi, fhint)) = forward {
                if let Some((bi, _)) = backward {
                    allowed = true;
                    h.rest.skip_mode_frame = [1 + fi.min(bi) as u8, 1 + fi.max(bi) as u8];
                } else {
                    let mut second: Option<(usize, u32)> = None;
                    for i in 0..REFS_PER_FRAME {
                        let hint = self.state.slots[usize::from(h.ref_frame_idx[i])].order_hint;
                        if Self::relative_dist(seq, hint, fhint) < 0
                            && second.is_none_or(|(_, s)| Self::relative_dist(seq, hint, s) > 0)
                        {
                            second = Some((i, hint));
                        }
                    }
                    if let Some((si, _)) = second {
                        allowed = true;
                        h.rest.skip_mode_frame = [1 + fi.min(si) as u8, 1 + fi.max(si) as u8];
                    }
                }
            }
        }
        if allowed {
            h.rest.skip_mode_present = r.flag("skip_mode_present")?;
        } else {
            h.rest.skip_mode_frame = [0; 2];
        }
        Ok(())
    }

    /// `global_motion_params()` (5.9.24).
    fn global_motion_params(
        &self,
        r: &mut BitReader<'_, '_>,
        h: &mut FrameHeader,
        previous: &RefSlot,
    ) -> Result<(), BitstreamError> {
        let rest = &mut h.rest;
        rest.gm_type = [0; 8];
        rest.gm_params = DEFAULT_GM_PARAMS;
        if h.frame_is_intra {
            return Ok(());
        }
        for (reference, prev) in previous.gm_params.iter().enumerate().skip(1) {
            let idx = [reference as u32];
            let kind = if r.flag_i("is_global", &idx)? {
                if r.flag_i("is_rot_zoom", &idx)? {
                    2
                } else if r.flag_i("is_translation", &idx)? {
                    1
                } else {
                    3
                }
            } else {
                0
            };
            rest.gm_type[reference] = kind;
            let hp = rest.allow_high_precision_mv;
            let read_param = |r: &mut BitReader<'_, '_>, i: usize| -> Result<i32, BitstreamError> {
                let (abs_bits, prec_bits) = if i < 2 {
                    if kind == 1 {
                        (9 - u32::from(!hp), 3 - u32::from(!hp))
                    } else {
                        (12, 6)
                    }
                } else {
                    (12, 15)
                };
                let prec_diff = WARPEDMODEL_PREC_BITS - prec_bits;
                let round = if i % 3 == 2 {
                    1 << WARPEDMODEL_PREC_BITS
                } else {
                    0
                };
                let sub = if i % 3 == 2 { 1 << prec_bits } else { 0 };
                let mx = 1i32 << abs_bits;
                let rr = (prev[i] >> prec_diff) - sub;
                // decode_signed_subexp_with_ref(-mx, mx + 1, r).
                let (low, high) = (-mx, mx + 1);
                let num = high - low;
                let rv = rr - low;
                let v = decode_subexp(r, num)?;
                // ffmpeg's trace records the decoded subexponential value.
                r.record("gm_params", &[reference as u32, i as u32], i64::from(v));
                let x = if (rv << 1) <= num {
                    inverse_recenter(rv, v)
                } else {
                    num - 1 - inverse_recenter(num - 1 - rv, v)
                };
                Ok(((x + low) << prec_diff) + round)
            };
            if kind >= 2 {
                rest.gm_params[reference][2] = read_param(r, 2)?;
                rest.gm_params[reference][3] = read_param(r, 3)?;
                if kind == 3 {
                    rest.gm_params[reference][4] = read_param(r, 4)?;
                    rest.gm_params[reference][5] = read_param(r, 5)?;
                } else {
                    rest.gm_params[reference][4] = -rest.gm_params[reference][3];
                    rest.gm_params[reference][5] = rest.gm_params[reference][2];
                }
            }
            if kind >= 1 {
                rest.gm_params[reference][0] = read_param(r, 0)?;
                rest.gm_params[reference][1] = read_param(r, 1)?;
            }
        }
        Ok(())
    }

    /// `film_grain_params()` (5.9.30).
    fn film_grain_params(
        &self,
        r: &mut BitReader<'_, '_>,
        seq: &SequenceHeader,
        h: &mut FrameHeader,
    ) -> Result<(), BitstreamError> {
        if !seq.film_grain_params_present || (!h.show_frame && !h.showable_frame) {
            h.rest.film_grain = FilmGrain::default();
            return Ok(());
        }
        let mut g = FilmGrain {
            apply_grain: r.flag("apply_grain")?,
            ..FilmGrain::default()
        };
        if !g.apply_grain {
            h.rest.film_grain = FilmGrain::default();
            return Ok(());
        }
        g.grain_seed = r.f(16, "grain_seed")? as u16;
        g.update_grain = if h.frame_type == FrameType::Inter {
            r.flag("update_grain")?
        } else {
            true
        };
        if !g.update_grain {
            g.film_grain_params_ref_idx = r.f(3, "film_grain_params_ref_idx")? as u8;
            let slot = self.state.slots[usize::from(g.film_grain_params_ref_idx)];
            let seed = g.grain_seed;
            let ref_idx = g.film_grain_params_ref_idx;
            g = slot.film_grain;
            g.grain_seed = seed;
            g.film_grain_params_ref_idx = ref_idx;
            g.update_grain = false;
            g.apply_grain = true;
            h.apply_grain = true;
            h.rest.film_grain = g;
            return Ok(());
        }
        g.num_y_points = r.f(4, "num_y_points")? as u8;
        if g.num_y_points > 14 {
            return Err(invalid("num_y_points", g.num_y_points));
        }
        for i in 0..usize::from(g.num_y_points) {
            g.point_y_value[i] = r.fi(8, "point_y_value", &[i as u32])? as u8;
            g.point_y_scaling[i] = r.fi(8, "point_y_scaling", &[i as u32])? as u8;
        }
        g.chroma_scaling_from_luma = if seq.mono_chrome {
            false
        } else {
            r.flag("chroma_scaling_from_luma")?
        };
        if !(seq.mono_chrome
            || g.chroma_scaling_from_luma
            || (seq.subsampling_x && seq.subsampling_y && g.num_y_points == 0))
        {
            g.num_cb_points = r.f(4, "num_cb_points")? as u8;
            if g.num_cb_points > 10 {
                return Err(invalid("num_cb_points", g.num_cb_points));
            }
            for i in 0..usize::from(g.num_cb_points) {
                g.point_cb_value[i] = r.fi(8, "point_cb_value", &[i as u32])? as u8;
                g.point_cb_scaling[i] = r.fi(8, "point_cb_scaling", &[i as u32])? as u8;
            }
            g.num_cr_points = r.f(4, "num_cr_points")? as u8;
            if g.num_cr_points > 10 {
                return Err(invalid("num_cr_points", g.num_cr_points));
            }
            for i in 0..usize::from(g.num_cr_points) {
                g.point_cr_value[i] = r.fi(8, "point_cr_value", &[i as u32])? as u8;
                g.point_cr_scaling[i] = r.fi(8, "point_cr_scaling", &[i as u32])? as u8;
            }
        }
        g.grain_scaling_minus_8 = r.f(2, "grain_scaling_minus_8")? as u8;
        g.ar_coeff_lag = r.f(2, "ar_coeff_lag")? as u8;
        let lag = usize::from(g.ar_coeff_lag);
        let num_pos_luma = 2 * lag * (lag + 1);
        let num_pos_chroma = if g.num_y_points > 0 {
            for i in 0..num_pos_luma {
                g.ar_coeffs_y_plus_128[i] = r.fi(8, "ar_coeffs_y_plus_128", &[i as u32])? as u8;
            }
            num_pos_luma + 1
        } else {
            num_pos_luma
        };
        if g.chroma_scaling_from_luma || g.num_cb_points > 0 {
            for i in 0..num_pos_chroma {
                g.ar_coeffs_cb_plus_128[i] = r.fi(8, "ar_coeffs_cb_plus_128", &[i as u32])? as u8;
            }
        }
        if g.chroma_scaling_from_luma || g.num_cr_points > 0 {
            for i in 0..num_pos_chroma {
                g.ar_coeffs_cr_plus_128[i] = r.fi(8, "ar_coeffs_cr_plus_128", &[i as u32])? as u8;
            }
        }
        g.ar_coeff_shift_minus_6 = r.f(2, "ar_coeff_shift_minus_6")? as u8;
        g.grain_scale_shift = r.f(2, "grain_scale_shift")? as u8;
        if g.num_cb_points > 0 {
            g.cb_mult = r.f(8, "cb_mult")? as u8;
            g.cb_luma_mult = r.f(8, "cb_luma_mult")? as u8;
            g.cb_offset = r.f(9, "cb_offset")? as u16;
        }
        if g.num_cr_points > 0 {
            g.cr_mult = r.f(8, "cr_mult")? as u8;
            g.cr_luma_mult = r.f(8, "cr_luma_mult")? as u8;
            g.cr_offset = r.f(9, "cr_offset")? as u16;
        }
        g.overlap_flag = r.flag("overlap_flag")?;
        g.clip_to_restricted_range = r.flag("clip_to_restricted_range")?;
        h.apply_grain = true;
        h.rest.film_grain = g;
        Ok(())
    }

    /// `tile_group_obu(sz)` (5.11.1): the tiles of one group. `base` is the
    /// payload's offset in the buffer, `start` the byte where the group
    /// starts in the payload, `size` the payload size.
    fn tile_group(
        &self,
        r: &mut BitReader<'_, '_>,
        h: &FrameHeader,
        base: usize,
        start: usize,
        size: usize,
        next_tile: &mut u32,
    ) -> Result<TileGroup, BitstreamError> {
        let t = &h.rest.tile;
        let num_tiles = t.cols * t.rows;
        let mut tg_start = 0;
        let mut tg_end = num_tiles - 1;
        if num_tiles > 1 && r.flag("tile_start_and_end_present_flag")? {
            let bits = t.cols_log2 + t.rows_log2;
            tg_start = r.f(bits, "tg_start")?;
            tg_end = r.f(bits, "tg_end")?;
        }
        if tg_start != *next_tile || tg_end < tg_start || tg_end >= num_tiles {
            return Err(invalid("tg_start", format!("{tg_start}..{tg_end}")));
        }
        r.align()?;
        let mut position = r.position() / 8;
        debug_assert!(position >= start);
        let mut tiles = Vec::with_capacity((tg_end - tg_start + 1) as usize);
        for tile in tg_start..=tg_end {
            let (tile_size, data_start) = if tile == tg_end {
                (size - position, position)
            } else {
                let bytes = t.tile_size_bytes as usize;
                if position + bytes > size {
                    return Err(BitstreamError::Truncated);
                }
                let mut v = 0usize;
                for i in 0..bytes {
                    v |= usize::from(r.read(8)? as u8) << (8 * i);
                }
                (v + 1, position + bytes)
            };
            if data_start + tile_size > size {
                return Err(BitstreamError::Truncated);
            }
            tiles.push(Tile {
                row: tile / t.cols,
                column: tile % t.cols,
                offset: base + data_start,
                size: tile_size,
            });
            position = data_start + tile_size;
            r.seek(position * 8)?;
        }
        *next_tile = tg_end + 1;
        Ok(TileGroup {
            tg_start,
            tg_end,
            tiles,
        })
    }

    /// The reference frame update process (7.20) after a decoded frame.
    fn update_refs(&mut self, h: &FrameHeader) {
        let rest = &h.rest;
        let slot = RefSlot {
            valid: true,
            frame_id: h.current_frame_id,
            upscaled_width: h.upscaled_width,
            frame_width: h.frame_width,
            frame_height: h.frame_height,
            render_width: h.render_width,
            render_height: h.render_height,
            frame_type: h.frame_type,
            order_hint: h.order_hint,
            saved_order_hints: h.order_hints,
            gm_params: rest.gm_params,
            loop_filter_ref_deltas: rest.loop_filter.ref_deltas,
            loop_filter_mode_deltas: rest.loop_filter.mode_deltas,
            feature_enabled: rest.feature_enabled,
            feature_data: rest.feature_data,
            film_grain: rest.film_grain,
        };
        for i in 0..NUM_REF_FRAMES {
            if h.refresh_frame_flags & (1 << i) != 0 {
                self.state.slots[i] = slot;
            }
        }
    }

    /// `show_existing_frame`: a shown key frame runs the reference frame
    /// loading process (7.21) and refreshes every slot with it.
    fn show_existing(&mut self, h: &FrameHeader) {
        if h.frame_type != FrameType::Key {
            return;
        }
        let mut slot = self.state.slots[usize::from(h.frame_to_show_map_idx)];
        slot.valid = true;
        slot.frame_id = h.current_frame_id;
        self.state.order_hints = slot.saved_order_hints;
        self.state.current_frame_id = h.current_frame_id;
        self.state.slots.fill(slot);
    }
}

/// `metadata_obu()` (5.8.1).
fn parse_metadata(r: &mut BitReader<'_, '_>) -> Result<Metadata, BitstreamError> {
    let metadata_type = r.leb128("metadata_type")?;
    Ok(match metadata_type {
        1 => Metadata::HdrCll {
            max_cll: r.f(16, "max_cll")? as u16,
            max_fall: r.f(16, "max_fall")? as u16,
        },
        2 => {
            let mut x = [0u16; 3];
            let mut y = [0u16; 3];
            for i in 0..3 {
                x[i] = r.fi(16, "primary_chromaticity_x", &[i as u32])? as u16;
                y[i] = r.fi(16, "primary_chromaticity_y", &[i as u32])? as u16;
            }
            Metadata::HdrMdcv {
                primary_chromaticity_x: x,
                primary_chromaticity_y: y,
                white_point_chromaticity_x: r.f(16, "white_point_chromaticity_x")? as u16,
                white_point_chromaticity_y: r.f(16, "white_point_chromaticity_y")? as u16,
                luminance_max: r.f(32, "luminance_max")?,
                luminance_min: r.f(32, "luminance_min")?,
            }
        }
        other => Metadata::Other {
            metadata_type: other,
        },
    })
}

impl BitReader<'_, '_> {
    /// One bit recorded under `name` with the value `map` gives it (ffmpeg
    /// records `tx_mode_select` as `tx_mode` with the `TxMode` it selects).
    fn flag_value(
        &mut self,
        name: &str,
        map: impl Fn(bool) -> i64,
    ) -> Result<bool, BitstreamError> {
        let bit = self.read(1)? == 1;
        self.record(name, &[], map(bit));
        Ok(bit)
    }
}

/// The std structures of a sequence header (boxed so that the pointers
/// stay valid when the owner moves).
#[derive(Debug)]
struct SequenceStdInner {
    seq: StdVideoAV1SequenceHeader,
    color: StdVideoAV1ColorConfig,
    timing: StdVideoAV1TimingInfo,
    has_timing: bool,
}

impl SequenceStdInner {
    fn link(&mut self) {
        self.seq.pColorConfig = &self.color;
        self.seq.pTimingInfo = if self.has_timing {
            &self.timing
        } else {
            std::ptr::null()
        };
    }
}

/// Owner of a `StdVideoAV1SequenceHeader` and what it points to.
#[derive(Debug)]
pub struct SequenceStd {
    inner: Box<SequenceStdInner>,
}

// SAFETY: the raw pointers inside point only into the owner's own box,
// never shared mutably; the data is plain integers.
unsafe impl Send for SequenceStd {}
// SAFETY: as above; `&SequenceStd` gives read-only access.
unsafe impl Sync for SequenceStd {}

impl Clone for SequenceStd {
    fn clone(&self) -> SequenceStd {
        let mut inner = Box::new(SequenceStdInner {
            seq: self.inner.seq,
            color: self.inner.color,
            timing: self.inner.timing,
            has_timing: self.inner.has_timing,
        });
        inner.link();
        SequenceStd { inner }
    }
}

impl SequenceStd {
    /// The structure, pointing into `self`.
    pub fn raw(&self) -> Std<'_, StdVideoAV1SequenceHeader> {
        // SAFETY: the pointers point into `self.inner`, alive and unmodified
        // as long as `&self`.
        unsafe { Std::new(self.inner.seq) }
    }
}

/// The std structures of a picture (boxed, see [`SequenceStdInner`]).
#[derive(Clone, Debug)]
struct PictureStdInner {
    info: StdVideoDecodeAV1PictureInfo,
    tile: StdVideoAV1TileInfo,
    mi_col_starts: [u16; 65],
    mi_row_starts: [u16; 65],
    width_in_sbs_minus_1: [u16; 64],
    height_in_sbs_minus_1: [u16; 64],
    quantization: StdVideoAV1Quantization,
    segmentation: StdVideoAV1Segmentation,
    loop_filter: StdVideoAV1LoopFilter,
    cdef: StdVideoAV1CDEF,
    loop_restoration: StdVideoAV1LoopRestoration,
    global_motion: StdVideoAV1GlobalMotion,
    film_grain: StdVideoAV1FilmGrain,
}

impl PictureStdInner {
    fn link(&mut self) {
        self.tile.pMiColStarts = self.mi_col_starts.as_ptr();
        self.tile.pMiRowStarts = self.mi_row_starts.as_ptr();
        self.tile.pWidthInSbsMinus1 = self.width_in_sbs_minus_1.as_ptr();
        self.tile.pHeightInSbsMinus1 = self.height_in_sbs_minus_1.as_ptr();
        let p = &mut self.info;
        p.pTileInfo = &self.tile;
        p.pQuantization = &self.quantization;
        p.pSegmentation = &self.segmentation;
        p.pLoopFilter = &self.loop_filter;
        p.pCDEF = &self.cdef;
        p.pLoopRestoration = &self.loop_restoration;
        p.pGlobalMotion = &self.global_motion;
        p.pFilmGrain = &self.film_grain;
    }
}

/// Owner of a `StdVideoDecodeAV1PictureInfo` and what it points to (tile
/// info with `MiColStarts`, `MiRowStarts`, `width_in_sbs_minus_1`,
/// `height_in_sbs_minus_1`, quantization, segmentation, loop filter, CDEF,
/// loop restoration, global motion, film grain).
#[derive(Debug)]
pub struct PictureStd {
    inner: Box<PictureStdInner>,
}

// SAFETY: see `SequenceStd`.
unsafe impl Send for PictureStd {}
// SAFETY: see `SequenceStd`.
unsafe impl Sync for PictureStd {}

impl Clone for PictureStd {
    fn clone(&self) -> PictureStd {
        let mut inner = Box::new((*self.inner).clone());
        inner.link();
        PictureStd { inner }
    }
}

impl PictureStd {
    /// The structure, pointing into `self`.
    pub fn raw(&self) -> Std<'_, StdVideoDecodeAV1PictureInfo> {
        // SAFETY: as `SequenceStd::raw`.
        unsafe { Std::new(self.inner.info) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_log2_values() {
        assert_eq!(tile_log2(1, 1), 0);
        assert_eq!(tile_log2(1, 4), 2);
        assert_eq!(tile_log2(1, 5), 3);
        assert_eq!(tile_log2(64, 4), 0);
    }

    #[test]
    fn inverse_recenter_values() {
        assert_eq!(inverse_recenter(5, 11), 11);
        assert_eq!(inverse_recenter(5, 1), 4);
        assert_eq!(inverse_recenter(5, 2), 6);
    }

    #[test]
    fn obu_iteration() {
        // A temporal delimiter (0x12 0x00) and a padding OBU without size
        // field running to the end.
        let data = [0x12, 0x00, 0x78, 0xAA, 0xBB];
        let list: Vec<_> = obus(&data).collect();
        assert_eq!(list.len(), 2);
        let td = list[0].as_ref().unwrap();
        assert_eq!(td.header.obu_type, ObuType::TemporalDelimiter);
        assert_eq!(td.payload, &[] as &[u8]);
        let pad = list[1].as_ref().unwrap();
        assert_eq!(pad.header.obu_type, ObuType::Padding);
        assert_eq!(pad.payload, &[0xAA, 0xBB]);
        assert_eq!(pad.payload_offset, 3);
        let short = [0x12, 0x05, 0x00];
        let list: Vec<_> = obus(&short).collect();
        assert_eq!(list, vec![Err(BitstreamError::Truncated)]);
    }

    #[test]
    fn std_owners_relink_on_clone() {
        let h = FrameHeader {
            show_existing_frame: false,
            frame_to_show_map_idx: 0,
            frame_type: FrameType::Key,
            show_frame: true,
            showable_frame: false,
            error_resilient_mode: true,
            disable_cdf_update: false,
            disable_frame_end_update_cdf: false,
            primary_ref_frame: 7,
            refresh_frame_flags: 0xff,
            ref_frame_idx: [0; 7],
            order_hint: 0,
            order_hints: [0; 8],
            ref_frame_sign_bias: [false; 8],
            current_frame_id: 0,
            frame_is_intra: true,
            upscaled_width: 64,
            frame_width: 64,
            frame_height: 64,
            render_width: 64,
            render_height: 64,
            segmentation_enabled: false,
            apply_grain: false,
            tile_count: 1,
            rest: FrameRest::default(),
        };
        let std = PictureStd {
            inner: Box::new(PictureStdInner {
                info: zeroed(),
                tile: zeroed(),
                mi_col_starts: [7; 65],
                mi_row_starts: [0; 65],
                width_in_sbs_minus_1: [0; 64],
                height_in_sbs_minus_1: [0; 64],
                quantization: zeroed(),
                segmentation: zeroed(),
                loop_filter: zeroed(),
                cdef: zeroed(),
                loop_restoration: zeroed(),
                global_motion: zeroed(),
                film_grain: zeroed(),
            }),
        };
        let mut copy = std.clone();
        copy.inner.link();
        let raw = copy.raw();
        // SAFETY: points into `copy`.
        let tile = unsafe { &*raw.pTileInfo };
        // SAFETY: as above.
        assert_eq!(unsafe { *tile.pMiColStarts }, 7);
        assert_eq!(h.tile_count, 1);
    }
}
