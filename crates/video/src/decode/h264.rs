// HyperTK, no upstream counterpart: H.264 decoding on Vulkan Video, written
// from ITU-T H.264 (08/2021) 7.4.1.2.4 (the first slice of a new primary
// coded picture), 8.2.1 (picture order count), 8.2.4 (picture
// numbers), 8.2.5 (reference marking: sliding window, MMCO, gaps in
// frame_num), C.4 (bumping) and the Vulkan specification
// (VK_KHR_video_decode_h264). Owner: video-decode-core.
//! The H.264 decoder.
//!
//! Per packet: split the access unit (`AvcConfig::length_size`), parse
//! every NAL unit with `bitstream::h264::ParameterSets` (in-band `avc3`
//! parameter sets included; a changed SPS or PPS renews the session
//! parameters, a larger size or a new profile recreates the session),
//! collect SEI HDR metadata, gather the picture's slices into an Annex B
//! buffer with their offsets, compute the POC (8.2.1, types 0, 1, 2),
//! insert "non-existing" frames for allowed `frame_num` gaps
//! (`is_non_existing` in their reference information, no decode), build
//! `StdVideoDecodeH264PictureInfo` and the reference slots (short- and
//! long-term frames with `FrameNum`/`LongTermFrameIdx` and both POCs),
//! decode, then mark (sliding window or MMCO 1 to 6) and bump. DPB slots:
//! `max_dpb_frames + 1`. Progressive only: `field_pic_flag` 1 is
//! [`DecodeError::Unsupported`] ("interlaced H.264 is not supported").
//! A packet's slices are split into primary coded pictures by 7.4.1.2.4;
//! a slice whose `first_mb_in_slice` is lower than the previous slice's
//! of the same picture (arbitrary slice order, Baseline and Extended) is
//! [`DecodeError::Unsupported`] ("H.264 arbitrary slice order is not
//! supported"), as FMO (more than one slice group) is.
//!
//! **Details of this implementation.**
//! - Every reference frame of the DPB is passed as an active reference of
//!   each picture (the hardware builds the reference lists from the slice
//!   headers). A "non-existing" frame takes a free slot, preferably one a
//!   decode activated before (Vulkan references only active slots, and a
//!   non-existing frame is never decoded); one that got an inactive slot
//!   is left out of the references.
//! - A picture whose slices are not all intra while the DPB holds no
//!   reference frame lacks its references: it is dropped and the decoder
//!   waits for the next random access point. So is a picture after a
//!   `frame_num` gap without `gaps_in_frame_num_value_allowed_flag` (7.4.3:
//!   an unintentional loss of reference pictures).
//! - Random access points: IDR pictures, and intra pictures with a
//!   recovery point SEI; after starting at the latter, pictures that come
//!   before it in output order (leading pictures) are decoded but not
//!   shown, until the next IDR or MMCO 5.
//! - The colour description is the SPS's VUI over the track's; without a
//!   VUI, the track's description is taken whole (range included).
//! - Errors of the Vulkan device other than device loss fail the current
//!   picture only, as session parameters the device rejects do (logged;
//!   the decoder then waits for the next random access point, and
//!   `decode` returns `Ok`, as the H.265 and AV1 decoders do); after
//!   device loss every call fails.
//! - **NVIDIA's reference lists.** `FrameNum` of a short-term reference is
//!   its `frame_num`, as the Vulkan specification says, and the hardware
//!   derives `FrameNumWrap` from it. The NVIDIA proprietary driver (620)
//!   builds the initial reference list of a P slice from `FrameNum`
//!   without that wrap: once the references straddle the wrap of
//!   `frame_num` (a stream with a small `log2_max_frame_num`), the list
//!   order and every picture after it are wrong; ffmpeg's own Vulkan
//!   decoder on that driver shows the same frames. Its handling of
//!   `ref_pic_list_modification()` does use `frame_num`. On that driver
//!   (`VK_DRIVER_ID_NVIDIA_PROPRIETARY`) a picture none of whose slices
//!   modifies a list gets `FrameNumWrap` (two's complement) as `FrameNum`,
//!   which gives the hardware the right initial lists; pictures that
//!   modify a list get `frame_num`. Measured on test streams with
//!   `log2_max_frame_num` 4 (P-only and B-pyramid), bit-exact both ways
//!   only with this choice. A modified list whose unmodified tail holds
//!   references across the wrap may still come out wrong on that driver.

mod dpb;
mod poc;

use std::collections::VecDeque;
use std::time::Duration;

use ash::vk::native::{
    StdVideoDecodeH264PictureInfo, StdVideoDecodeH264PictureInfoFlags,
    StdVideoDecodeH264ReferenceInfo, StdVideoDecodeH264ReferenceInfoFlags,
};
use hyperwm_vulkan::{ash, vk};

use crate::bitstream::h264::{
    AvcConfig, Mmco, NAL_IDR, NAL_SEI, NAL_SLICE, ParameterSets, Pps, PpsStd, SeiMessage,
    SliceHeader, Sps, SpsStd, Unit, sei_hdr_metadata,
};
use crate::bitstream::{Trace, length_prefixed};
use crate::decode::session::{
    CodecPicture, DecodePicture, DecodeSession, ReferenceInfo, SessionConfig, SessionParameters,
};
use crate::decode::{DecodedFrame, Decoder, DecoderConfig, OutputPicture, VideoDevice};
use crate::error::{BitstreamError, DecodeError};
use crate::types::{Codec, ColorInfo, HdrMetadata, Packet, StreamFormat};

use self::dpb::{CurrentMarking, Dpb, Frame};
use self::poc::{PocInput, PocParams, PocState};

/// A decoded picture waiting for output.
#[derive(Debug)]
struct Pending {
    picture: OutputPicture,
    pts: i64,
    duration: Option<i64>,
    time_base: crate::types::TimeBase,
    keyframe: bool,
    decode_index: u64,
    color: ColorInfo,
    hdr: HdrMetadata,
    sample_aspect: (u32, u32),
    /// Leading pictures after a start at a recovery point are not shown.
    show: bool,
}

fn device_lost() -> DecodeError {
    DecodeError::Vulkan(hyperwm_vulkan::Error::Vk(vk::Result::ERROR_DEVICE_LOST))
}

fn is_device_lost(error: &DecodeError) -> bool {
    matches!(
        error,
        DecodeError::Vulkan(hyperwm_vulkan::Error::Vk(vk::Result::ERROR_DEVICE_LOST))
    )
}

/// Whether an error ends decoding (device loss, a format the device cannot
/// decode, a stalled consumer) instead of failing one picture (contract
/// section 6: other Vulkan errors fail the current picture only; the
/// player ends playback on every error `decode` returns).
fn is_fatal(error: &DecodeError) -> bool {
    is_device_lost(error)
        || matches!(
            error,
            DecodeError::NoVideoDecode | DecodeError::Unsupported(_) | DecodeError::Stalled
        )
}

/// `FrameNumWrap` of a short-term frame (8-27) for a picture with
/// `frame_num`.
fn frame_num_wrap(frame_num: u32, current: u32, max_frame_num: u32) -> i32 {
    if frame_num > current {
        frame_num as i32 - max_frame_num as i32
    } else {
        frame_num as i32
    }
}

/// The std reference information of a DPB frame. `FrameNum` is
/// `LongTermFrameIdx` for long-term frames and `frame_num` otherwise, or
/// `FrameNumWrap` (two's complement) with `wrapped` (module docs: the
/// NVIDIA driver's initial reference lists).
fn reference_info(
    frame: &Frame<Pending>,
    current_frame_num: u32,
    max_frame_num: u32,
    wrapped: bool,
) -> StdVideoDecodeH264ReferenceInfo {
    let frame_num = match frame.long_term_frame_idx {
        Some(idx) => idx as u16,
        // Both below 2^16: log2_max_frame_num is at most 16.
        None if wrapped => {
            frame_num_wrap(frame.frame_num, current_frame_num, max_frame_num) as i16 as u16
        }
        None => frame.frame_num as u16,
    };
    StdVideoDecodeH264ReferenceInfo {
        flags: StdVideoDecodeH264ReferenceInfoFlags {
            _bitfield_align_1: [],
            _bitfield_1: StdVideoDecodeH264ReferenceInfoFlags::new_bitfield_1(
                0,
                0,
                u32::from(frame.is_long_term()),
                u32::from(frame.non_existing),
            ),
            __bindgen_padding_0: [0; 3],
        },
        FrameNum: frame_num,
        reserved: 0,
        PicOrderCnt: [frame.top_poc, frame.bottom_poc],
    }
}

/// One slice of a picture: its header, its NAL unit as stored, and
/// whether it modifies a reference picture list
/// (`ref_pic_list_modification_flag_l0`/`_l1`; only looked at where the
/// NVIDIA driver needs it).
struct SliceUnit<'a> {
    header: SliceHeader,
    nal: &'a [u8],
    modifies_lists: bool,
}

/// Where a slice goes relative to the slices gathered so far in a packet.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SliceStep {
    /// Another slice of the current picture.
    Append,
    /// The first slice of the next primary coded picture.
    NewPicture,
}

/// 7.4.1.2.4: whether `next` is the first VCL NAL unit of a new primary
/// coded picture after `prev` (the comparisons for nal_unit_type 1 and 5;
/// syntax elements a header does not carry are 0 in both, and the POC
/// elements of the type the SPS does not use are absent).
fn first_slice_of_new_picture(prev: &SliceHeader, next: &SliceHeader) -> bool {
    let (prev_ref, next_ref) = (prev.nal.nal_ref_idc, next.nal.nal_ref_idc);
    prev.frame_num != next.frame_num
        || prev.pic_parameter_set_id != next.pic_parameter_set_id
        || prev.field_pic_flag != next.field_pic_flag
        || prev.bottom_field_flag != next.bottom_field_flag
        || (prev_ref != next_ref && (prev_ref == 0 || next_ref == 0))
        || prev.pic_order_cnt_lsb != next.pic_order_cnt_lsb
        || prev.delta_pic_order_cnt_bottom != next.delta_pic_order_cnt_bottom
        || prev.delta_pic_order_cnt != next.delta_pic_order_cnt
        || prev.is_idr() != next.is_idr()
        || (prev.is_idr() && next.is_idr() && prev.idr_pic_id != next.idr_pic_id)
}

/// Places a primary slice after `prev`, the last slice gathered in the
/// packet. A slice of the same picture (7.4.1.2.4) that starts below its
/// predecessor is arbitrary slice order, which Vulkan Video does not
/// decode (contract section 9 point 4). A repeated `first_mb_in_slice` 0
/// with nothing else changed starts a picture, as it always did.
fn place_slice(prev: Option<&SliceHeader>, next: &SliceHeader) -> Result<SliceStep, DecodeError> {
    let Some(prev) = prev else {
        return Ok(SliceStep::Append);
    };
    if first_slice_of_new_picture(prev, next) {
        return Ok(SliceStep::NewPicture);
    }
    if next.first_mb_in_slice < prev.first_mb_in_slice {
        return Err(DecodeError::Unsupported(
            "H.264 arbitrary slice order is not supported".to_owned(),
        ));
    }
    if next.first_mb_in_slice == 0 {
        return Ok(SliceStep::NewPicture);
    }
    Ok(SliceStep::Append)
}

/// The H.264 decoder. `Send`.
pub struct H264Decoder {
    format: Option<StreamFormat>,
    device: VideoDevice,
    config: DecoderConfig,
    length_size: u8,
    ps: ParameterSets,
    /// The SPS and PPS the session parameters were made from.
    uploaded: Option<(Vec<Sps>, Vec<Pps>)>,
    /// The std structures of the session parameters in use, kept as long
    /// as the parameters (session.rs module docs, **Details**).
    uploaded_std: Option<(Vec<SpsStd>, Vec<PpsStd>)>,
    /// A parameter set arrived since the session parameters were made.
    parameters_dirty: bool,
    session: Option<DecodeSession>,
    dpb: Dpb<Pending>,
    poc: PocState,
    poc_params: PocParams,
    /// `PrevRefFrameNum`.
    prev_ref_frame_num: u32,
    ready: VecDeque<DecodedFrame>,
    waiting_for_rap: bool,
    /// Pictures before this POC are not shown (after a start at a
    /// recovery point).
    recovery_poc: Option<i32>,
    /// The latest SEI HDR metadata.
    hdr: HdrMetadata,
    /// Pictures decoded since creation or the last reset.
    decoded: u64,
    lost: bool,
    /// The NVIDIA proprietary driver's reference list quirk (module docs).
    nvidia_frame_num: bool,
}

impl std::fmt::Debug for H264Decoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("H264Decoder")
            .field("format", &self.format)
            .field("decoded", &self.decoded)
            .finish_non_exhaustive()
    }
}

impl H264Decoder {
    /// Parses the track's `avcC` (its parameter sets), checks the format
    /// against the device's capabilities and creates the session.
    ///
    /// Without a configuration record (in-band parameter sets only) the
    /// NAL length size is 4 and the session is created at the first
    /// picture.
    pub fn new(device: &VideoDevice, config: &DecoderConfig) -> Result<H264Decoder, DecodeError> {
        if config.track.codec != Some(Codec::H264) {
            return Err(DecodeError::Unsupported(format!(
                "{} is not H.264",
                config.track.codec_id
            )));
        }
        if device.decode_queue().is_none() {
            return Err(DecodeError::NoVideoDecode);
        }
        let mut decoder = H264Decoder {
            format: None,
            device: device.clone(),
            config: config.clone(),
            length_size: 4,
            ps: ParameterSets::new(),
            uploaded: None,
            uploaded_std: None,
            parameters_dirty: true,
            session: None,
            dpb: Dpb::new(),
            poc: PocState::new(),
            poc_params: PocParams::default(),
            prev_ref_frame_num: 0,
            ready: VecDeque::new(),
            waiting_for_rap: true,
            recovery_poc: None,
            hdr: HdrMetadata::default(),
            decoded: 0,
            lost: false,
            nvidia_frame_num: device.context().info().driver_id == vk::DriverId::NVIDIA_PROPRIETARY,
        };
        if !config.track.codec_config.is_empty() {
            let avc = AvcConfig::parse(&config.track.codec_config)?;
            decoder.length_size = avc.length_size;
            for nal in avc.sps.iter().chain(&avc.pps) {
                match decoder.ps.parse_nal(nal, None) {
                    Ok(_) => {}
                    Err(BitstreamError::Unsupported(what)) => {
                        return Err(DecodeError::Unsupported(format!("{what} is not supported")));
                    }
                    Err(e) => log::warn!("H.264: a parameter set of the avcC record: {e}"),
                }
            }
        }
        let first = decoder.ps.all_sps().first().map(|sps| (*sps).clone());
        if let Some(sps) = first {
            decoder.format = Some(sps.format());
            decoder.ensure_session(&sps)?;
            decoder.update_parameters()?;
        }
        Ok(decoder)
    }

    /// Creates or recreates the session for `sps` when the current one
    /// does not fit; `true` when it was (re)created.
    fn ensure_session(&mut self, sps: &Sps) -> Result<bool, DecodeError> {
        let format = sps.format();
        let entry = *self
            .device
            .capabilities()
            .check(&format)
            .map_err(DecodeError::Unsupported)?;
        if sps.bit_depth_chroma != sps.bit_depth_luma {
            return Err(DecodeError::Unsupported(
                "H.264 with different luma and chroma bit depths is not supported".to_owned(),
            ));
        }
        let (width, height) = sps.coded_size();
        let dpb_frames = sps
            .max_dpb_frames()
            .max(u32::from(sps.max_num_ref_frames))
            .max(1);
        let dpb_slots = dpb_frames + 1;
        let max_active = dpb_frames.min(entry.max_active_references);
        if dpb_slots > entry.max_dpb_slots || u32::from(sps.max_num_ref_frames) > max_active {
            return Err(DecodeError::Unsupported(format!(
                "the graphics hardware cannot decode H.264 with {dpb_frames} reference frames"
            )));
        }
        let fits = self.session.as_ref().is_some_and(|session| {
            let c = session.config();
            c.profile == sps.profile_idc
                && c.bit_depth == sps.bit_depth_luma
                && c.max_coded_extent.0 >= width
                && c.max_coded_extent.1 >= height
                && c.dpb_slots >= dpb_slots
        });
        if fits {
            return Ok(false);
        }
        let config = SessionConfig {
            codec: Codec::H264,
            profile: sps.profile_idc,
            bit_depth: sps.bit_depth_luma,
            max_coded_extent: (width, height),
            dpb_slots,
            max_active_references: max_active,
            output_pictures: dpb_slots + self.config.extra_pictures,
            film_grain: false,
        };
        // The old session goes first (its objects are destroyed once its
        // work finished; its pictures stay valid).
        self.session = None;
        self.uploaded = None;
        self.uploaded_std = None;
        self.session = Some(DecodeSession::new(&self.device, &config)?);
        // No reference survives the old session's DPB.
        self.dpb.mark_all_unused();
        self.dpb.remove_unused();
        Ok(true)
    }

    /// Renews the session parameters when the stored sets changed.
    fn update_parameters(&mut self) -> Result<(), DecodeError> {
        let Some(session) = self.session.as_mut() else {
            return Ok(());
        };
        if !self.parameters_dirty && self.uploaded.is_some() {
            return Ok(());
        }
        let sps_all: Vec<Sps> = self.ps.all_sps().into_iter().cloned().collect();
        let pps_all: Vec<Pps> = self.ps.all_pps().into_iter().cloned().collect();
        if self
            .uploaded
            .as_ref()
            .is_some_and(|(sps, pps)| *sps == sps_all && *pps == pps_all)
        {
            self.parameters_dirty = false;
            return Ok(());
        }
        let sps_owners: Vec<SpsStd> = sps_all.iter().map(Sps::to_std).collect();
        let pps_owners: Vec<PpsStd> = pps_all
            .iter()
            .filter_map(|pps| {
                sps_all
                    .iter()
                    .find(|sps| sps.seq_parameter_set_id == pps.seq_parameter_set_id)
                    .map(|sps| pps.to_std(sps))
            })
            .collect();
        let sps_raw: Vec<_> = sps_owners.iter().map(SpsStd::raw).collect();
        let pps_raw: Vec<_> = pps_owners.iter().map(PpsStd::raw).collect();
        session.set_parameters(&SessionParameters::H264 {
            sps: &sps_raw,
            pps: &pps_raw,
        })?;
        drop((sps_raw, pps_raw));
        self.uploaded_std = Some((sps_owners, pps_owners));
        self.uploaded = Some((sps_all, pps_all));
        self.parameters_dirty = false;
        Ok(())
    }

    /// Drops the current packet or picture and waits for the next random
    /// access point.
    fn drop_picture(&mut self, reason: &str) {
        log::warn!("H.264: dropping a picture: {reason}");
        self.waiting_for_rap = true;
    }

    /// The DPB's size in frames and how many may wait for reordering.
    fn dpb_limits(sps: &Sps) -> (usize, usize) {
        let dpb_size = sps
            .max_dpb_frames()
            .max(u32::from(sps.max_num_ref_frames))
            .max(1) as usize;
        let reorder = (sps.num_reorder_frames() as usize).min(dpb_size);
        (dpb_size, reorder)
    }

    /// A slot no reference frame holds; `prefer_active` picks one a decode
    /// activated before when there is one.
    fn free_slot(&self, prefer_active: bool) -> Option<u32> {
        let session = self.session.as_ref()?;
        let used: Vec<u32> = self
            .dpb
            .frames
            .iter()
            .filter(|f| f.is_reference())
            .filter_map(|f| f.slot)
            .collect();
        let mut free = (0..session.config().dpb_slots).filter(|s| !used.contains(s));
        if prefer_active {
            let free: Vec<u32> = free.collect();
            free.iter()
                .copied()
                .find(|&s| session.is_active(s))
                .or_else(|| free.first().copied())
        } else {
            free.next()
        }
    }

    /// Moves bumped pictures to the output queue.
    fn emit(&mut self, pictures: Vec<Pending>) {
        for pending in pictures {
            if !pending.show {
                continue;
            }
            self.ready.push_back(DecodedFrame {
                picture: pending.picture,
                pts: pending.pts,
                duration: pending.duration,
                time_base: pending.time_base,
                color: pending.color,
                hdr: pending.hdr,
                sample_aspect: pending.sample_aspect,
                keyframe: pending.keyframe,
                decode_index: pending.decode_index,
            });
        }
    }

    /// The colour description of pictures of `sps`.
    fn color(&self, sps: &Sps) -> ColorInfo {
        match (sps.vui.is_some(), self.config.track.color) {
            (false, Some(track)) => track,
            (_, track) => sps.color().or(track.unwrap_or(ColorInfo::UNSPECIFIED)),
        }
    }

    /// Infers the "non-existing" frames of a gap in `frame_num` before a
    /// picture with `frame_num` (8.2.5.2; only with
    /// `gaps_in_frame_num_value_allowed_flag`, else the gap is a loss).
    fn fill_gap(&mut self, sps: &Sps, frame_num: u32, max_frame_num: u32) {
        let (dpb_size, reorder) = Self::dpb_limits(sps);
        let mut unused = (self.prev_ref_frame_num + 1) % max_frame_num;
        let mut steps = 0u32;
        while unused != frame_num && steps < max_frame_num {
            self.dpb
                .sliding_window(u32::from(sps.max_num_ref_frames), unused, max_frame_num);
            let slot = self.free_slot(true);
            let frame = Frame {
                slot,
                frame_num: unused,
                long_term_frame_idx: None,
                short_term: true,
                non_existing: true,
                top_poc: 0,
                bottom_poc: 0,
                output: None,
            };
            let mut out = Vec::new();
            self.dpb
                .store(frame, dpb_size, reorder, false, false, &mut out);
            self.emit(out);
            self.poc.non_existing(&self.poc_params, unused);
            self.prev_ref_frame_num = unused;
            unused = (unused + 1) % max_frame_num;
            steps += 1;
        }
    }

    /// Decodes one picture (its slices in decoding order, each with its
    /// NAL unit as stored).
    fn decode_picture(
        &mut self,
        slices: &[SliceUnit<'_>],
        packet: &Packet,
        recovery_point: bool,
    ) -> Result<(), DecodeError> {
        let first = &slices[0].header;
        if slices.iter().any(|s| s.header.field_pic_flag) {
            return Err(DecodeError::Unsupported(
                "interlaced H.264 is not supported".to_owned(),
            ));
        }
        let (Some(pps), Some(sps)) = (
            self.ps.pps(first.pic_parameter_set_id).cloned(),
            self.ps.sps(first.seq_parameter_set_id).cloned(),
        ) else {
            self.drop_picture("its parameter sets are missing");
            return Ok(());
        };
        if !sps.frame_mbs_only_flag {
            return Err(DecodeError::Unsupported(
                "interlaced H.264 is not supported".to_owned(),
            ));
        }
        let idr = first.is_idr();
        let intra = slices.iter().all(|s| s.header.is_intra());
        let max_frame_num = 1u32 << sps.log2_max_frame_num.min(16);

        let mut recovery_start = false;
        if self.waiting_for_rap {
            if !idr && !(recovery_point && intra) {
                log::debug!("H.264: skipping a picture before the first random access point");
                return Ok(());
            }
            recovery_start = !idr;
            self.waiting_for_rap = false;
        }

        let recreated = self.ensure_session(&sps)?;
        if recreated && !idr && !recovery_start {
            self.drop_picture("the session was recreated outside a random access point");
            return Ok(());
        }
        if let Err(e) = self.update_parameters() {
            if is_fatal(&e) {
                self.lost |= is_device_lost(&e);
                return Err(e);
            }
            // Parameter sets the device rejects fail their pictures only.
            self.drop_picture(&format!("the session parameters: {e}"));
            return Ok(());
        }
        self.format = Some(sps.format());
        self.poc_params = PocParams::from_sps(&sps);

        if recovery_start {
            self.poc.restart_at(first.frame_num);
            self.prev_ref_frame_num = (first.frame_num + max_frame_num - 1) % max_frame_num;
            self.dpb.mark_all_unused();
            self.dpb.remove_unused();
        }
        if idr {
            self.dpb.mark_all_unused();
        } else if first.frame_num != self.prev_ref_frame_num
            && first.frame_num != (self.prev_ref_frame_num + 1) % max_frame_num
        {
            if !sps.gaps_in_frame_num_value_allowed_flag {
                // 7.4.3: without gaps_in_frame_num_value_allowed_flag the
                // gap is an unintentional loss of reference pictures, which
                // this picture (or a later one) refers to: dropped, as
                // every picture up to the next random access point.
                self.drop_picture(&format!(
                    "frame_num jumps from {} to {}: its reference frames are missing",
                    self.prev_ref_frame_num, first.frame_num
                ));
                return Ok(());
            }
            self.fill_gap(&sps, first.frame_num, max_frame_num);
        }
        let input = PocInput::from_header(first);
        let poc = self.poc.compute(&self.poc_params, &input);
        // NVIDIA: FrameNumWrap for pictures whose lists are not modified.
        let wrapped = self.nvidia_frame_num && !slices.iter().any(|s| s.modifies_lists);
        if idr {
            self.recovery_poc = None;
        } else if recovery_start {
            self.recovery_poc = Some(poc.top.min(poc.bottom));
        }

        let Some(session) = self.session.as_ref() else {
            return Err(DecodeError::Unsupported(
                "H.264: no session (a decoder bug)".to_owned(),
            ));
        };
        let references: Vec<(u32, ReferenceInfo)> = self
            .dpb
            .frames
            .iter()
            .filter(|f| f.is_reference())
            .filter_map(|f| {
                let slot = f.slot?;
                (!f.non_existing || session.is_active(slot)).then(|| {
                    let info = reference_info(f, first.frame_num, max_frame_num, wrapped);
                    (slot, ReferenceInfo::H264(info))
                })
            })
            .collect();
        if !intra && references.is_empty() {
            self.drop_picture("its reference frames are missing");
            return Ok(());
        }
        let Some(setup_slot) = self.free_slot(false) else {
            return Err(DecodeError::Unsupported(
                "H.264: no free DPB slot (a decoder bug)".to_owned(),
            ));
        };
        log::trace!(
            "H.264 picture {}: frame_num {}, POC {}/{}, nal_ref_idc {}, slot {setup_slot}, \
             references {:?}",
            self.decoded,
            first.frame_num,
            poc.top,
            poc.bottom,
            first.nal.nal_ref_idc,
            self.dpb
                .frames
                .iter()
                .filter(|f| f.is_reference())
                .map(|f| (f.slot, f.frame_num, f.long_term_frame_idx, f.poc()))
                .collect::<Vec<_>>()
        );

        let mut bitstream = Vec::with_capacity(slices.iter().map(|s| s.nal.len() + 3).sum());
        let mut offsets = Vec::with_capacity(slices.len());
        for slice in slices {
            offsets.push(bitstream.len() as u32);
            bitstream.extend_from_slice(&[0, 0, 1]);
            bitstream.extend_from_slice(slice.nal);
        }
        let marking = &first.dec_ref_pic_marking;
        let is_reference = first.is_reference();
        let long_term_current = is_reference
            && if idr {
                marking.long_term_reference_flag
            } else {
                marking.adaptive_ref_pic_marking_mode_flag
                    && marking
                        .operations
                        .iter()
                        .any(|op| matches!(op, Mmco::CurrentToLongTerm { .. }))
            };
        let std = StdVideoDecodeH264PictureInfo {
            flags: StdVideoDecodeH264PictureInfoFlags {
                _bitfield_align_1: [],
                _bitfield_1: StdVideoDecodeH264PictureInfoFlags::new_bitfield_1(
                    0,
                    u32::from(intra),
                    u32::from(idr),
                    0,
                    u32::from(is_reference),
                    0,
                ),
                __bindgen_padding_0: [0; 3],
            },
            seq_parameter_set_id: sps.seq_parameter_set_id,
            pic_parameter_set_id: pps.pic_parameter_set_id,
            reserved1: 0,
            reserved2: 0,
            frame_num: first.frame_num as u16,
            idr_pic_id: first.idr_pic_id as u16,
            PicOrderCnt: [poc.top, poc.bottom],
        };
        let setup_info = ReferenceInfo::H264(StdVideoDecodeH264ReferenceInfo {
            flags: StdVideoDecodeH264ReferenceInfoFlags {
                _bitfield_align_1: [],
                _bitfield_1: StdVideoDecodeH264ReferenceInfoFlags::new_bitfield_1(
                    0,
                    0,
                    u32::from(long_term_current),
                    0,
                ),
                __bindgen_padding_0: [0; 3],
            },
            FrameNum: first.frame_num as u16,
            reserved: 0,
            PicOrderCnt: [poc.top, poc.bottom],
        });
        let picture = DecodePicture {
            bitstream: &bitstream,
            codec: CodecPicture::H264 {
                std,
                slice_offsets: &offsets,
            },
            coded_extent: sps.coded_size(),
            setup_slot,
            setup_info,
            reference: is_reference,
            references: &references,
            output: true,
            visible: sps.visible_rect(),
        };
        let session = self
            .session
            .as_mut()
            .expect("the session was checked above");
        let output = match session.decode(&picture) {
            Ok(Some(output)) => output,
            Ok(None) => {
                return Err(DecodeError::Unsupported(
                    "H.264: a decode without output picture (a decoder bug)".to_owned(),
                ));
            }
            Err(e) => {
                if is_fatal(&e) {
                    self.lost |= is_device_lost(&e);
                    self.waiting_for_rap = true;
                    return Err(e);
                }
                // The picture fails alone; the decoder waits for the next
                // random access point.
                self.drop_picture(&format!("decoding it failed: {e}"));
                return Ok(());
            }
        };

        // Reference marking (8.2.5.1).
        let current = if idr {
            let long_term = marking.long_term_reference_flag;
            self.dpb.max_long_term_frame_idx = long_term.then_some(0);
            CurrentMarking {
                long_term_frame_idx: long_term.then_some(0),
                mmco5: false,
            }
        } else if is_reference {
            let current = if marking.adaptive_ref_pic_marking_mode_flag {
                self.dpb
                    .adaptive(&marking.operations, first.frame_num, max_frame_num)
            } else {
                CurrentMarking::default()
            };
            if current.long_term_frame_idx.is_none() {
                // The sliding window, and for adaptive marking a guard
                // against streams that leave too many references.
                self.dpb.sliding_window(
                    u32::from(sps.max_num_ref_frames),
                    if current.mmco5 { 0 } else { first.frame_num },
                    max_frame_num,
                );
            }
            current
        } else {
            CurrentMarking::default()
        };
        let mmco5 = current.mmco5;
        self.poc.picture_done(&self.poc_params, &input, &poc, mmco5);
        if is_reference {
            self.prev_ref_frame_num = if mmco5 { 0 } else { first.frame_num };
        }
        let (top, bottom) = if mmco5 {
            let temp = poc.top.min(poc.bottom);
            (poc.top - temp, poc.bottom - temp)
        } else {
            (poc.top, poc.bottom)
        };
        let show = self
            .recovery_poc
            .is_none_or(|recovery| poc.top.min(poc.bottom) >= recovery);
        if mmco5 {
            self.recovery_poc = None;
        }
        // The container's ratio over the VUI's (TrackInfo::sample_aspect).
        let sample_aspect = self.config.track.sample_aspect.unwrap_or_else(|| {
            sps.vui
                .and_then(|vui| vui.sample_aspect_ratio)
                .map_or((1, 1), |(w, h)| (u32::from(w), u32::from(h)))
        });
        let pending = Pending {
            picture: output,
            pts: packet.pts,
            duration: packet.duration,
            time_base: packet.time_base,
            keyframe: idr || (recovery_point && intra),
            decode_index: self.decoded,
            color: self.color(&sps),
            hdr: self.hdr.or(self.config.track.hdr),
            sample_aspect,
            show,
        };
        self.decoded += 1;
        let frame = Frame {
            slot: is_reference.then_some(setup_slot),
            frame_num: if mmco5 { 0 } else { first.frame_num },
            long_term_frame_idx: if is_reference {
                current.long_term_frame_idx
            } else {
                None
            },
            short_term: is_reference && current.long_term_frame_idx.is_none(),
            non_existing: false,
            top_poc: top,
            bottom_poc: bottom,
            output: Some(pending),
        };
        let (dpb_size, reorder) = Self::dpb_limits(&sps);
        let mut out = Vec::new();
        self.dpb.store(
            frame,
            dpb_size,
            reorder,
            idr || mmco5,
            idr && marking.no_output_of_prior_pics_flag,
            &mut out,
        );
        self.emit(out);
        Ok(())
    }
}

impl Decoder for H264Decoder {
    fn codec(&self) -> Codec {
        Codec::H264
    }

    fn format(&self) -> Option<StreamFormat> {
        self.format
    }

    fn decode(&mut self, packet: &Packet) -> Result<(), DecodeError> {
        if self.lost {
            return Err(device_lost());
        }
        let mut slices: Vec<SliceUnit<'_>> = Vec::new();
        let mut recovery_point = false;
        for nal in length_prefixed(&packet.data, self.length_size) {
            let nal = match nal {
                Ok(nal) => nal,
                Err(e) => {
                    self.drop_picture(&e.to_string());
                    return Ok(());
                }
            };
            if nal.is_empty() {
                continue;
            }
            let nal_type = nal[0] & 0x1f;
            let is_slice = nal_type == NAL_SLICE || nal_type == NAL_IDR;
            let mut trace = (self.nvidia_frame_num && is_slice).then(Trace::new);
            match self.ps.parse_nal(nal, trace.as_mut()) {
                Ok(Unit::Slice(header)) => {
                    if header.redundant_pic_cnt > 0 {
                        continue;
                    }
                    let previous = slices.last().map(|s| &s.header);
                    if place_slice(previous, &header)? == SliceStep::NewPicture {
                        // A second primary picture in one packet.
                        self.decode_picture(&slices, packet, recovery_point)?;
                        slices.clear();
                        recovery_point = false;
                    }
                    let modifies_lists = trace.is_some_and(|t| {
                        t.get("ref_pic_list_modification_flag_l0") == Some(1)
                            || t.get("ref_pic_list_modification_flag_l1") == Some(1)
                    });
                    slices.push(SliceUnit {
                        header,
                        nal,
                        modifies_lists,
                    });
                }
                Ok(Unit::Sps(_) | Unit::Pps(_)) => self.parameters_dirty = true,
                Ok(Unit::Sei(messages)) => {
                    self.hdr = sei_hdr_metadata(&messages).or(self.hdr);
                    if messages
                        .iter()
                        .any(|m| matches!(m, SeiMessage::RecoveryPoint { .. }))
                    {
                        recovery_point = true;
                    }
                }
                Ok(_) => {}
                Err(BitstreamError::Unsupported(what)) => {
                    return Err(DecodeError::Unsupported(format!("{what} is not supported")));
                }
                // A broken SEI message costs nothing but its metadata.
                Err(e) if nal_type == NAL_SEI => {
                    log::debug!("H.264: ignoring an SEI NAL unit: {e}");
                }
                Err(e) => {
                    self.drop_picture(&e.to_string());
                    return Ok(());
                }
            }
        }
        if !slices.is_empty() {
            self.decode_picture(&slices, packet, recovery_point)?;
        }
        Ok(())
    }

    fn next_frame(&mut self) -> Option<DecodedFrame> {
        self.ready.pop_front()
    }

    fn flush(&mut self) -> Result<(), DecodeError> {
        if self.lost {
            return Err(device_lost());
        }
        let mut out = Vec::new();
        self.dpb.flush(&mut out);
        self.emit(out);
        Ok(())
    }

    fn reset(&mut self) {
        self.dpb = Dpb::new();
        self.ready.clear();
        self.poc = PocState::new();
        self.prev_ref_frame_num = 0;
        self.waiting_for_rap = true;
        self.recovery_poc = None;
        self.decoded = 0;
        if let Some(session) = self.session.as_mut() {
            session.reset();
        }
    }

    fn wait_for_capacity(&self, timeout: Duration) -> bool {
        self.session
            .as_ref()
            .is_none_or(|session| session.wait_for_output(timeout))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_device_loss_and_unsupported_streams_are_fatal() {
        let vulkan = |result| DecodeError::Vulkan(hyperwm_vulkan::Error::Vk(result));
        assert!(is_fatal(&device_lost()));
        assert!(is_fatal(&DecodeError::Unsupported("x".into())));
        assert!(is_fatal(&DecodeError::Stalled));
        assert!(is_fatal(&DecodeError::NoVideoDecode));
        // These fail the current picture only (contract section 6).
        assert!(!is_fatal(&vulkan(vk::Result::TIMEOUT)));
        assert!(!is_fatal(&vulkan(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY)));
        assert!(!is_fatal(&vulkan(
            vk::Result::ERROR_INVALID_VIDEO_STD_PARAMETERS_KHR
        )));
    }

    /// A minimal Exp-Golomb bit writer for hand-made NAL units.
    #[derive(Default)]
    struct Bits(Vec<bool>);

    impl Bits {
        fn u(&mut self, n: u32, value: u32) -> &mut Self {
            self.0.extend((0..n).rev().map(|i| value >> i & 1 == 1));
            self
        }

        fn flag(&mut self, value: bool) -> &mut Self {
            self.0.push(value);
            self
        }

        fn ue(&mut self, value: u32) -> &mut Self {
            let code = value + 1;
            let len = 32 - code.leading_zeros();
            self.u(len - 1, 0).u(len, code)
        }

        fn se(&mut self, value: i32) -> &mut Self {
            let code = if value > 0 {
                2 * value.unsigned_abs() - 1
            } else {
                2 * value.unsigned_abs()
            };
            self.ue(code)
        }

        /// The NAL unit: `header`, the RBSP with its stop bit, emulation
        /// prevention bytes inserted (7.4.1).
        fn nal(&mut self, header: u8) -> Vec<u8> {
            self.0.push(true);
            while !self.0.len().is_multiple_of(8) {
                self.0.push(false);
            }
            let mut out = vec![header];
            let mut zeros = 0;
            for byte in self.0.chunks(8) {
                let byte = byte.iter().fold(0u8, |acc, &b| acc << 1 | u8::from(b));
                if zeros >= 2 && byte <= 3 {
                    out.push(3);
                    zeros = 0;
                }
                zeros = if byte == 0 { zeros + 1 } else { 0 };
                out.push(byte);
            }
            out
        }
    }

    /// Parameter sets of a hand-made Baseline stream: 4×3 macroblocks,
    /// POC type 0 with 4-bit `pic_order_cnt_lsb`, CAVLC, one slice group.
    fn parameter_sets() -> ParameterSets {
        let mut sets = ParameterSets::new();
        let mut sps = Bits::default();
        sps.u(8, 66).u(8, 0).u(8, 30); // profile_idc, constraints, level_idc
        sps.ue(0).ue(0); // seq_parameter_set_id, log2_max_frame_num_minus4
        sps.ue(0).ue(0); // pic_order_cnt_type 0, log2_max_pic_order_cnt_lsb_minus4
        sps.ue(1).flag(false); // max_num_ref_frames, gaps_in_frame_num_value_allowed_flag
        sps.ue(3).ue(2); // pic_width_in_mbs_minus1, pic_height_in_map_units_minus1
        sps.flag(true).flag(true); // frame_mbs_only_flag, direct_8x8_inference_flag
        sps.flag(false).flag(false); // frame_cropping_flag, vui_parameters_present_flag
        assert_eq!(sets.parse_nal(&sps.nal(0x67), None), Ok(Unit::Sps(0)));
        let mut pps = Bits::default();
        pps.ue(0).ue(0).flag(false).flag(false); // ids, CAVLC, no bottom field POC
        pps.ue(0).ue(0).ue(0); // num_slice_groups_minus1, num_ref_idx_l0/l1_default_active_minus1
        pps.flag(false).u(2, 0); // weighted_pred_flag, weighted_bipred_idc
        pps.se(0).se(0).se(0); // pic_init_qp_minus26, pic_init_qs_minus26, chroma_qp_index_offset
        pps.flag(true).flag(false).flag(false); // deblocking control, constrained intra, redundant_pic_cnt
        assert_eq!(sets.parse_nal(&pps.nal(0x68), None), Ok(Unit::Pps(0)));
        sets
    }

    /// The header of a hand-made IDR I slice (7.3.3) of [`parameter_sets`].
    fn idr_slice(sets: &mut ParameterSets, first_mb: u32, idr_pic_id: u32) -> SliceHeader {
        let mut w = Bits::default();
        w.ue(first_mb).ue(7).ue(0); // first_mb_in_slice, slice_type I (all), pps id
        w.u(4, 0).ue(idr_pic_id).u(4, 0); // frame_num, idr_pic_id, pic_order_cnt_lsb
        w.flag(false).flag(false); // no_output_of_prior_pics_flag, long_term_reference_flag
        w.se(0).ue(1); // slice_qp_delta, disable_deblocking_filter_idc
        match sets.parse_nal(&w.nal(0x65), None) {
            Ok(Unit::Slice(header)) => header,
            other => panic!("not a slice: {other:?}"),
        }
    }

    #[test]
    fn arbitrary_slice_order_is_unsupported() {
        // One IDR picture of 12 macroblocks in two slices sent in
        // decreasing order: macroblocks 6 to 11 first, then 0 to 5. The
        // headers are the same picture's (7.4.1.2.4: same frame_num, PPS,
        // nal_ref_idc, POC, idr_pic_id), so this is ASO, not a second
        // picture.
        let mut sets = parameter_sets();
        let second_half = idr_slice(&mut sets, 6, 0);
        let first_half = idr_slice(&mut sets, 0, 0);
        assert!(!first_slice_of_new_picture(&second_half, &first_half));
        assert!(matches!(
            place_slice(None, &second_half),
            Ok(SliceStep::Append)
        ));
        let err = place_slice(Some(&second_half), &first_half).unwrap_err();
        assert!(
            matches!(&err, DecodeError::Unsupported(what)
                if what == "H.264 arbitrary slice order is not supported"),
            "{err:?}"
        );
        assert!(is_fatal(&err));
        // Decreasing without reaching macroblock 0 is ASO too.
        let middle = idr_slice(&mut sets, 3, 0);
        assert!(place_slice(Some(&second_half), &middle).is_err());
    }

    #[test]
    fn slices_in_order_and_new_pictures_are_placed() {
        let mut sets = parameter_sets();
        let first_half = idr_slice(&mut sets, 0, 0);
        let second_half = idr_slice(&mut sets, 6, 0);
        // Rising first_mb_in_slice: the same picture.
        assert!(matches!(
            place_slice(Some(&first_half), &second_half),
            Ok(SliceStep::Append)
        ));
        // Another IDR picture (idr_pic_id differs, 7.4.1.2.4) starts a new
        // picture, also after a slice that started further down.
        let next_idr = idr_slice(&mut sets, 0, 1);
        assert!(first_slice_of_new_picture(&second_half, &next_idr));
        assert!(matches!(
            place_slice(Some(&second_half), &next_idr),
            Ok(SliceStep::NewPicture)
        ));
        // A new picture is found by its header even when its first slice
        // is not at macroblock 0 (its slice 0 was lost).
        let next_idr_lower = idr_slice(&mut sets, 6, 1);
        assert!(matches!(
            place_slice(Some(&second_half), &next_idr_lower),
            Ok(SliceStep::NewPicture)
        ));
        // first_mb_in_slice 0 again with nothing changed starts a picture.
        assert!(matches!(
            place_slice(Some(&first_half), &first_half),
            Ok(SliceStep::NewPicture)
        ));
    }

    #[test]
    fn decoders_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<H264Decoder>();
    }
}
