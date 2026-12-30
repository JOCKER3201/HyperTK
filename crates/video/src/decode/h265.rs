// HyperTK, no upstream counterpart: H.265 decoding on Vulkan Video, written
// from ITU-T H.265 (09/2023) 8.1.3 (NoRaslOutputFlag, RASL handling),
// 8.3.1 (picture order count), 8.3.2 (reference picture set and marking),
// C.5.2 (output and removal of pictures) and the Vulkan specification
// (VK_KHR_video_decode_h265). Mesa's vk_video.c (MIT) shows how drivers
// read the picture information. The specification's text is not in the
// tree. Owner: video-decode-hevc-av1.
//! The H.265 decoder.
//!
//! Per packet: split the access unit (`HevcConfig::length_size`; Annex B
//! start codes when the track has no `hvcC`), parse with
//! `bitstream::h265::ParameterSets` (VPS, SPS, PPS from `hvcC` and in-band),
//! collect prefix SEI HDR metadata, gather the picture's slice segments
//! into an Annex B buffer with their offsets, derive `NoRaslOutputFlag`
//! (skip RASL pictures of such an IRAP), compute `PicOrderCntVal`, derive
//! the RPS (`PocStCurrBefore`, `PocStCurrAfter`, `PocLtCurr`, the foll
//! lists) and mark pictures not in it unused, fill
//! `StdVideoDecodeH265PictureInfo` (`RefPicSetStCurrBefore`/`After`/`LtCurr`
//! as DPB slot indices, 0xFF for unused entries,
//! `NumDeltaPocsOfRefRpsIdx` and `NumBitsForSTRefPicSetInSlice` from the
//! slice header, the IRAP/IDR/reference flags) and the reference slots
//! (`PicOrderCntVal`, long-term flag), decode, output (C.5.2.2). Missing
//! references ("generation of unavailable reference pictures", 8.3.3) are
//! not generated: the picture is dropped. DPB slots:
//! `sps_max_dec_pic_buffering + 1` (`sps_max_dec_pic_buffering` when the
//! profile's `max_dpb_slots` is exactly that, which conforming streams
//! never overrun; more: [`DecodeError::Unsupported`]).
//!
//! **Details.** Changed parameter sets renew the session parameters before
//! the next picture; a larger size, another bit depth or profile, or more
//! DPB slots recreate the session at an IRAP picture with
//! `NoRaslOutputFlag` 1. `IsReference` is always set: every decoded
//! picture is marked "used for short-term reference" (8.3.2), so the
//! device always keeps it. `pReferenceSlots` lists the pictures of the
//! current lists first, then the foll lists' pictures while
//! `max_active_references` allows. At an IRAP picture with
//! `NoRaslOutputFlag` 1 the pictures still waiting are output in POC order
//! unless it is an IDR or BLA picture with `no_output_of_prior_pics_flag`
//! (C.5.2.2 also discards them for a CRA picture, which this decoder sees
//! only after a reset, an end of sequence or an error, when nothing or only
//! complete pictures of the previous sequence wait); an end of sequence
//! NAL unit outputs every waiting picture at once.
//!
//! **Known deviation.** 8-bit streams with 16 × 16 coding tree blocks
//! (`log2_min_luma_coding_block_size_minus3` + 3 +
//! `log2_diff_max_min_luma_coding_block_size` = 4) that use both SAO and
//! the deblocking filter decode with a few wrong chroma samples on the
//! NVIDIA driver 620: the luma is exact, and in an intra picture the
//! wrong samples are the bottom-right sample of 8 × 8 chroma blocks (x and
//! y both 7 modulo 8; later pictures carry them on through prediction);
//! x265 `ctu=16:min-cu-size=8` on 640 × 360 `testsrc2` gives 6 to 23
//! wrong chroma bytes in each of 10 pictures. The same stream without
//! SAO, without deblocking, at 10 bits, or with 32 × 32 or 64 × 64 CTBs is
//! exact, and ffmpeg's own Vulkan Video decoder on the same driver gives
//! byte for byte the same frames as this decoder. It is a defect of the
//! driver or the hardware that the decoder cannot correct; contract
//! section 6 lists it as the one exception to bit exactness, and the test
//! `decode_h265`'s `ctb16_chroma_as_the_driver_decodes_it` checks it (luma
//! exact, chroma exact or the driver's).

mod dpb;

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use ash::vk::native::{StdVideoDecodeH265PictureInfo, StdVideoDecodeH265ReferenceInfo};
use hyperwm_vulkan::{ash, vk};

use crate::bitstream::h265::{
    HevcConfig, NAL_RADL_N, NAL_RADL_R, NalHeader, ParameterSets, Pps, PpsStd, SliceSegmentHeader,
    Sps, SpsStd, Unit, Vps, VpsStd, sei_hdr_metadata,
};
use crate::bitstream::{annex_b, length_prefixed};
use crate::decode::{
    CodecPicture, DecodePicture, DecodeSession, DecodedFrame, Decoder, DecoderConfig,
    ProfileSupport, ReferenceInfo, SessionConfig, SessionParameters, VideoDevice,
};
use crate::error::{BitstreamError, DecodeError};
use crate::types::{Codec, ColorInfo, HdrMetadata, Packet, Std, StreamFormat};

use dpb::{Dpb, Limits, LongTermInput, PocState, RefPicSets, RpsPocs};

/// Entries of `RefPicSetStCurrBefore`, `RefPicSetStCurrAfter` and
/// `RefPicSetLtCurr` (`STD_VIDEO_DECODE_H265_REF_PIC_SET_LIST_SIZE`).
const REF_LIST_SIZE: usize = 8;
/// An unused entry of those lists.
const NO_SLOT: u8 = 0xFF;

/// The owners of the VPS, SPS and PPS std structures of one parameters
/// object.
type ParameterStds = (Vec<VpsStd>, Vec<SpsStd>, Vec<PpsStd>);

/// Whether an error ends decoding (device loss, a format the device
/// cannot decode, a stalled consumer) instead of failing one picture.
fn is_fatal(error: &DecodeError) -> bool {
    matches!(
        error,
        DecodeError::Vulkan(hyperwm_vulkan::Error::Vk(vk::Result::ERROR_DEVICE_LOST))
            | DecodeError::NoVideoDecode
            | DecodeError::Unsupported(_)
            | DecodeError::Stalled
    )
}

/// A parse error that will not go away with the next picture.
fn fatal_parse(error: &BitstreamError) -> Option<DecodeError> {
    match error {
        BitstreamError::Unsupported(_) => Some(DecodeError::Unsupported(error.to_string())),
        _ => None,
    }
}

/// Whether a session made for `current` cannot decode what `wanted`
/// describes.
fn needs_new_session(current: &SessionConfig, wanted: &SessionConfig) -> bool {
    current.profile != wanted.profile
        || current.bit_depth != wanted.bit_depth
        || wanted.max_coded_extent.0 > current.max_coded_extent.0
        || wanted.max_coded_extent.1 > current.max_coded_extent.1
        || wanted.dpb_slots > current.dpb_slots
}

/// A picture whose slice segments are being gathered.
struct PendingPicture {
    /// The first slice segment's header.
    header: SliceSegmentHeader,
    /// The slice segments, each behind a 3-byte start code.
    bitstream: Vec<u8>,
    /// Offset of each slice segment's start code.
    offsets: Vec<u32>,
    /// A slice segment failed to parse: the picture is dropped.
    broken: bool,
}

/// Everything a picture needs from its SPS and PPS, copied out so the
/// parameter sets are not borrowed while the decoder's state changes.
struct ActiveSets {
    format: StreamFormat,
    vps_id: u8,
    sps_id: u8,
    pps_id: u8,
    coded_extent: (u32, u32),
    visible: (u32, u32, u32, u32),
    max_lsb: u32,
    limits: Limits,
    color: ColorInfo,
    sample_aspect: (u32, u32),
}

/// The H.265 decoder. `Send`.
pub struct H265Decoder {
    format: Option<StreamFormat>,
    device: VideoDevice,
    config: DecoderConfig,
    /// NAL unit length size; 0: Annex B start codes.
    length_size: u8,
    params: ParameterSets,
    /// The parameter sets the session parameters were last built from.
    known_vps: BTreeMap<u8, Vps>,
    known_sps: BTreeMap<u8, Sps>,
    known_pps: BTreeMap<u8, Pps>,
    params_dirty: bool,
    /// The std structures of the session parameters in use, kept as long
    /// as the parameters (session.rs module docs, **Details**).
    params_std: Option<ParameterStds>,
    session: Option<DecodeSession>,
    dpb: Dpb<DecodedFrame>,
    poc: PocState,
    ready: VecDeque<DecodedFrame>,
    /// Pictures are dropped until an IRAP picture (start, reset, errors);
    /// that IRAP picture gets `NoRaslOutputFlag` 1.
    need_irap: bool,
    /// An end of sequence NAL unit came: the next picture gets
    /// `NoRaslOutputFlag` 1.
    after_eos: bool,
    /// `NoRaslOutputFlag` of the last IRAP picture (its RASL pictures are
    /// skipped).
    skip_rasl: bool,
    /// The latest SEI HDR metadata.
    stream_hdr: HdrMetadata,
    /// Pictures decoded since creation or the last reset.
    decoded: u64,
}

impl H265Decoder {
    /// Parses the track's `hvcC`, checks the format against the device's
    /// capabilities and creates the session.
    pub fn new(device: &VideoDevice, config: &DecoderConfig) -> Result<H265Decoder, DecodeError> {
        if device.decode_queue().is_none() {
            return Err(DecodeError::NoVideoDecode);
        }
        if let Some(codec) = config.track.codec
            && codec != Codec::H265
        {
            return Err(DecodeError::Unsupported(format!(
                "the {} track ({}) is not H.265",
                codec, config.track.codec_id
            )));
        }
        let mut decoder = H265Decoder {
            format: None,
            device: device.clone(),
            config: config.clone(),
            length_size: 0,
            params: ParameterSets::new(),
            known_vps: BTreeMap::new(),
            known_sps: BTreeMap::new(),
            known_pps: BTreeMap::new(),
            params_dirty: false,
            params_std: None,
            session: None,
            dpb: Dpb::default(),
            poc: PocState::default(),
            ready: VecDeque::new(),
            need_irap: true,
            after_eos: false,
            skip_rasl: false,
            stream_hdr: HdrMetadata::default(),
            decoded: 0,
        };
        if !config.track.codec_config.is_empty() {
            let record = HevcConfig::parse(&config.track.codec_config)?;
            decoder.length_size = record.length_size;
            for nal in record.arrays.iter().flat_map(|a| &a.nal_units) {
                match decoder.params.parse_nal(nal, None) {
                    Ok(unit) => decoder.note_unit(&unit),
                    Err(e) => {
                        if let Some(fatal) = fatal_parse(&e) {
                            return Err(fatal);
                        }
                        log::warn!("H.265: a NAL unit of the hvcC record: {e}");
                    }
                }
            }
        }
        let first_sps = decoder.params.all_sps().first().map(|sps| {
            let format = sps.format();
            (format, sps.max_dec_pic_buffering())
        });
        if let Some((format, max_dec_pic_buffering)) = first_sps {
            let support = *device
                .capabilities()
                .check(&format)
                .map_err(DecodeError::Unsupported)?;
            let wanted = decoder.session_config(&support, &format, max_dec_pic_buffering)?;
            decoder.session = Some(DecodeSession::new(device, &wanted)?);
            decoder.params_dirty = true;
            decoder.format = Some(format);
        }
        Ok(decoder)
    }

    /// Records what a parsed NAL unit changes outside the picture.
    fn note_unit(&mut self, unit: &Unit) {
        match unit {
            Unit::Vps(id) => {
                let now = self.params.vps(*id).cloned();
                if now.as_ref() != self.known_vps.get(id) {
                    self.params_dirty = true;
                    match now {
                        Some(vps) => self.known_vps.insert(*id, vps),
                        None => self.known_vps.remove(id),
                    };
                }
            }
            Unit::Sps(id) => {
                let now = self.params.sps(*id).cloned();
                if now.as_ref() != self.known_sps.get(id) {
                    self.params_dirty = true;
                    match now {
                        Some(sps) => self.known_sps.insert(*id, sps),
                        None => self.known_sps.remove(id),
                    };
                }
            }
            Unit::Pps(id) => {
                let now = self.params.pps(*id).cloned();
                if now.as_ref() != self.known_pps.get(id) {
                    self.params_dirty = true;
                    match now {
                        Some(pps) => self.known_pps.insert(*id, pps),
                        None => self.known_pps.remove(id),
                    };
                }
            }
            Unit::Sei(messages) => {
                let hdr = sei_hdr_metadata(messages);
                self.stream_hdr = hdr.or(self.stream_hdr);
            }
            _ => {}
        }
    }

    /// The session a stream of `format` needs (section 6 of the contract:
    /// `sps_max_dec_pic_buffering + 1` DPB slots, the output pool on top).
    fn session_config(
        &self,
        support: &ProfileSupport,
        format: &StreamFormat,
        max_dec_pic_buffering: u32,
    ) -> Result<SessionConfig, DecodeError> {
        let needed = max_dec_pic_buffering.max(1);
        // One slot beyond the DPB size keeps a slot free even for streams
        // that fill the DPB; the DPB size itself is enough for conforming
        // ones (their RPS holds at most max_dec_pic_buffering − 1).
        let dpb_slots = if needed < support.max_dpb_slots {
            needed + 1
        } else if needed == support.max_dpb_slots {
            needed
        } else {
            return Err(DecodeError::Unsupported(format!(
                "the graphics hardware keeps {} H.265 reference pictures, the stream needs {needed}",
                support.max_dpb_slots
            )));
        };
        let mut extent = (format.coded_width, format.coded_height);
        if let Some(session) = &self.session {
            let current = session.config();
            if current.profile == format.profile && current.bit_depth == format.bit_depth {
                extent.0 = extent.0.max(current.max_coded_extent.0);
                extent.1 = extent.1.max(current.max_coded_extent.1);
            }
        }
        Ok(SessionConfig {
            codec: Codec::H265,
            profile: format.profile,
            bit_depth: format.bit_depth,
            max_coded_extent: extent,
            dpb_slots,
            max_active_references: support
                .max_active_references
                .min(dpb_slots.saturating_sub(1))
                .max(1),
            output_pictures: dpb_slots + self.config.extra_pictures,
            film_grain: false,
        })
    }

    /// Builds the session parameters from every stored parameter set.
    fn set_parameters(
        session: &mut DecodeSession,
        params: &ParameterSets,
    ) -> Result<ParameterStds, DecodeError> {
        let vps: Vec<VpsStd> = params.all_vps().into_iter().map(Vps::to_std).collect();
        let sps: Vec<SpsStd> = params.all_sps().into_iter().map(Sps::to_std).collect();
        let pps: Vec<PpsStd> = params
            .all_pps()
            .into_iter()
            .filter_map(|pps| {
                params
                    .sps(pps.pps_seq_parameter_set_id)
                    .map(|sps| pps.to_std(sps))
            })
            .collect();
        let vps_raw: Vec<Std<'_, _>> = vps.iter().map(VpsStd::raw).collect();
        let sps_raw: Vec<Std<'_, _>> = sps.iter().map(SpsStd::raw).collect();
        let pps_raw: Vec<Std<'_, _>> = pps.iter().map(PpsStd::raw).collect();
        session.set_parameters(&SessionParameters::H265 {
            vps: &vps_raw,
            sps: &sps_raw,
            pps: &pps_raw,
        })?;
        drop((vps_raw, sps_raw, pps_raw));
        Ok((vps, sps, pps))
    }

    /// Parses one NAL unit of a packet into the picture being gathered.
    fn add_nal(
        &mut self,
        nal: &[u8],
        packet: &Packet,
        pending: &mut Option<PendingPicture>,
    ) -> Result<(), DecodeError> {
        match self.params.parse_nal(nal, None) {
            Ok(Unit::Slice(header)) => {
                if header.first_slice_segment_in_pic_flag {
                    if let Some(picture) = pending.take() {
                        self.decode_picture(picture, packet)?;
                    }
                    *pending = Some(PendingPicture {
                        header,
                        bitstream: Vec::with_capacity(nal.len() + 3),
                        offsets: Vec::new(),
                        broken: false,
                    });
                }
                match pending.as_mut() {
                    Some(picture) => {
                        let Ok(offset) = u32::try_from(picture.bitstream.len()) else {
                            picture.broken = true;
                            return Ok(());
                        };
                        picture.offsets.push(offset);
                        picture.bitstream.extend_from_slice(&[0, 0, 1]);
                        picture.bitstream.extend_from_slice(nal);
                    }
                    None => {
                        log::debug!("H.265: a slice segment without the picture's first one");
                    }
                }
            }
            Ok(Unit::EndOfSequence) => {
                if let Some(picture) = pending.take() {
                    self.decode_picture(picture, packet)?;
                }
                // The coded video sequence ends: everything waiting is
                // output, and the next picture starts a new one.
                self.dpb.output_all(&mut self.ready);
                self.after_eos = true;
            }
            Ok(unit) => self.note_unit(&unit),
            Err(e) => {
                if let Some(fatal) = fatal_parse(&e) {
                    return Err(fatal);
                }
                let vcl = NalHeader::parse(nal).is_ok_and(|h| h.nal_unit_type < 32);
                if vcl {
                    if let Some(picture) = pending.as_mut() {
                        picture.broken = true;
                    } else {
                        self.need_irap = true;
                    }
                    log::warn!(
                        "H.265: dropping the picture of packet pts {}: {e}",
                        packet.pts
                    );
                } else {
                    log::warn!("H.265: a NAL unit of packet pts {}: {e}", packet.pts);
                }
            }
        }
        Ok(())
    }

    /// The values of the SPS and PPS of `header`, or `None` (with a
    /// warning) when one is missing.
    fn active_sets(&self, header: &SliceSegmentHeader) -> Option<ActiveSets> {
        let Some(pps) = self.params.pps(header.slice_pic_parameter_set_id) else {
            log::warn!("H.265: missing PPS {}", header.slice_pic_parameter_set_id);
            return None;
        };
        let Some(sps) = self.params.sps(pps.pps_seq_parameter_set_id) else {
            log::warn!("H.265: missing SPS {}", pps.pps_seq_parameter_set_id);
            return None;
        };
        let log2_max_lsb = u32::from(sps.log2_max_pic_order_cnt_lsb).clamp(4, 16);
        // The container's ratio over the VUI's (TrackInfo::sample_aspect).
        let sample_aspect = self.config.track.sample_aspect.unwrap_or_else(|| {
            sps.vui
                .and_then(|vui| vui.sample_aspect_ratio)
                .filter(|&(w, h)| w > 0 && h > 0)
                .map_or((1, 1), |(w, h)| (u32::from(w), u32::from(h)))
        });
        Some(ActiveSets {
            format: sps.format(),
            vps_id: sps.sps_video_parameter_set_id,
            sps_id: sps.sps_seq_parameter_set_id,
            pps_id: pps.pps_pic_parameter_set_id,
            coded_extent: (
                sps.pic_width_in_luma_samples,
                sps.pic_height_in_luma_samples,
            ),
            visible: sps.visible_rect(),
            max_lsb: 1 << log2_max_lsb,
            limits: Limits {
                max_num_reorder: sps.max_num_reorder_pics(),
                max_latency: sps.max_latency_pictures(),
                max_dec_pic_buffering: sps.max_dec_pic_buffering(),
            },
            color: sps.color(),
            sample_aspect,
        })
    }

    /// The POC lists of `header`'s reference picture set.
    fn rps_pocs(&self, header: &SliceSegmentHeader, poc: i32, max_lsb: u32) -> RpsPocs {
        let long_terms: Vec<LongTermInput> = header
            .long_term_pictures
            .iter()
            .map(|lt| LongTermInput {
                poc_lsb_lt: lt.poc_lsb_lt,
                used_by_curr_pic_lt: lt.used_by_curr_pic_lt,
                delta_poc_msb_present_flag: lt.delta_poc_msb_present_flag,
                delta_poc_msb_cycle_lt: lt.delta_poc_msb_cycle_lt,
            })
            .collect();
        let sps = self
            .params
            .pps(header.slice_pic_parameter_set_id)
            .and_then(|pps| self.params.sps(pps.pps_seq_parameter_set_id));
        match sps.and_then(|sps| header.short_term_rps(sps)) {
            Some(rps) => {
                let negative = rps.num_negative_pics as usize;
                let positive = rps.num_positive_pics as usize;
                RpsPocs::derive(
                    poc,
                    max_lsb,
                    rps.delta_poc_s0
                        .iter()
                        .copied()
                        .zip(rps.used_by_curr_pic_s0.iter().copied())
                        .take(negative),
                    rps.delta_poc_s1
                        .iter()
                        .copied()
                        .zip(rps.used_by_curr_pic_s1.iter().copied())
                        .take(positive),
                    &long_terms,
                )
            }
            None => RpsPocs::derive(poc, max_lsb, [], [], &long_terms),
        }
    }

    /// Decodes a gathered picture; only fatal errors are returned.
    fn decode_picture(
        &mut self,
        picture: PendingPicture,
        packet: &Packet,
    ) -> Result<(), DecodeError> {
        let header = &picture.header;
        let nal = header.nal;
        if picture.broken {
            self.need_irap = true;
            return Ok(());
        }
        if self.need_irap && !nal.is_irap() {
            log::debug!(
                "H.265: skipping a picture before the first IRAP picture (pts {})",
                packet.pts
            );
            return Ok(());
        }
        let no_rasl_output =
            nal.is_irap() && (nal.is_idr() || nal.is_bla() || self.need_irap || self.after_eos);
        if nal.is_irap() {
            self.skip_rasl = no_rasl_output;
        }
        if nal.is_rasl() && self.skip_rasl {
            // 8.1.3: not output, and its references may not exist.
            log::debug!("H.265: skipping a RASL picture (pts {})", packet.pts);
            return Ok(());
        }
        let Some(active) = self.active_sets(header) else {
            self.need_irap = true;
            return Ok(());
        };
        let support = *self
            .device
            .capabilities()
            .check(&active.format)
            .map_err(DecodeError::Unsupported)?;

        // The session (created or recreated) and its parameters.
        let wanted = self.session_config(
            &support,
            &active.format,
            active.limits.max_dec_pic_buffering,
        )?;
        let renew = match &self.session {
            Some(session) => needs_new_session(session.config(), &wanted),
            None => true,
        };
        if renew {
            if self.session.is_some() && !(nal.is_irap() && no_rasl_output) {
                log::warn!(
                    "H.265: the stream format changes outside an IRAP picture (pts {})",
                    packet.pts
                );
                self.need_irap = true;
                return Ok(());
            }
            // Pictures of the old session stay valid until dropped; its
            // reference pictures are all unused at this IRAP picture.
            self.session = None;
            self.session = Some(DecodeSession::new(&self.device, &wanted)?);
            self.params_dirty = true;
        }
        self.format = Some(active.format);
        let Some(config) = self.session.as_ref().map(|s| *s.config()) else {
            return Ok(());
        };
        if self.params_dirty
            && let Some(session) = self.session.as_mut()
        {
            match Self::set_parameters(session, &self.params) {
                Ok(stds) => {
                    self.params_std = Some(stds);
                    self.params_dirty = false;
                }
                Err(e) if is_fatal(&e) => return Err(e),
                Err(e) => {
                    log::warn!("H.265: session parameters (pts {}): {e}", packet.pts);
                    self.need_irap = true;
                    return Ok(());
                }
            }
        }

        // 8.3.1.
        let is_radl = matches!(nal.nal_unit_type, NAL_RADL_N | NAL_RADL_R);
        let anchor =
            nal.temporal_id == 0 && !nal.is_rasl() && !is_radl && !nal.is_sub_layer_non_reference();
        let reset_msb = nal.is_irap() && no_rasl_output;
        let lsb = if nal.is_idr() {
            0
        } else {
            header.slice_pic_order_cnt_lsb
        };
        let poc = self.poc.derive(lsb, active.max_lsb, reset_msb, anchor);

        // 8.3.2 and C.5.2.2.
        let sets = if reset_msb {
            let discard = (nal.is_idr() || nal.is_bla()) && header.no_output_of_prior_pics_flag;
            self.dpb.unmark_all();
            if discard {
                self.dpb.discard_output();
            } else {
                self.dpb.output_all(&mut self.ready);
            }
            RefPicSets::default()
        } else {
            let rps = self.rps_pocs(header, poc, active.max_lsb);
            let sets = self.dpb.apply_rps(&rps, active.max_lsb);
            if sets.missing_current() {
                log::warn!(
                    "H.265: dropping a picture with missing references (POC {poc}, pts {})",
                    packet.pts
                );
                self.need_irap = true;
                return Ok(());
            }
            self.dpb.bump_before_decode(active.limits, &mut self.ready);
            sets
        };
        if sets.st_curr_before.len() > REF_LIST_SIZE
            || sets.st_curr_after.len() > REF_LIST_SIZE
            || sets.lt_curr.len() > REF_LIST_SIZE
        {
            log::warn!(
                "H.265: more than 8 references in a list (pts {})",
                packet.pts
            );
            self.need_irap = true;
            return Ok(());
        }
        let Some(setup_slot) = self.dpb.free_slot(config.dpb_slots) else {
            log::warn!("H.265: no free DPB slot (pts {})", packet.pts);
            self.need_irap = true;
            return Ok(());
        };
        let current = sets.st_curr_before.len() + sets.st_curr_after.len() + sets.lt_curr.len();
        let max_active = config.max_active_references as usize;
        if current > max_active {
            log::warn!(
                "H.265: a picture uses {current} references, the device {max_active} (pts {})",
                packet.pts
            );
            self.need_irap = true;
            return Ok(());
        }
        let references: Vec<(u32, ReferenceInfo)> = sets
            .references
            .iter()
            .take(max_active)
            .map(|r| {
                (
                    r.slot,
                    ReferenceInfo::H265(reference_info(r.poc, r.long_term)),
                )
            })
            .collect();

        let fields = PictureFields {
            irap: nal.is_irap(),
            idr: nal.is_idr(),
            short_term_ref_pic_set_sps_flag: header.short_term_ref_pic_set_sps_flag,
            num_delta_pocs_of_ref_rps_idx: header.num_delta_pocs_of_ref_rps_idx,
            st_rps_bits: header.st_rps_bits,
            vps_id: active.vps_id,
            sps_id: active.sps_id,
            pps_id: active.pps_id,
        };
        let decode = DecodePicture {
            bitstream: &picture.bitstream,
            codec: CodecPicture::H265 {
                std: picture_info(&fields, poc, &sets),
                slice_segment_offsets: &picture.offsets,
            },
            coded_extent: active.coded_extent,
            setup_slot,
            setup_info: ReferenceInfo::H265(reference_info(poc, false)),
            reference: true,
            references: &references,
            output: header.pic_output_flag,
            visible: active.visible,
        };
        if nal.is_irap() {
            self.need_irap = false;
            self.after_eos = false;
        }
        let Some(session) = self.session.as_mut() else {
            return Ok(());
        };
        let output = match session.decode(&decode) {
            Ok(output) => output,
            Err(e) if is_fatal(&e) => {
                self.need_irap = true;
                return Err(e);
            }
            Err(e) => {
                // The picture fails alone; pictures that reference it find
                // it missing and wait for the next IRAP picture.
                log::warn!(
                    "H.265: decoding the picture of pts {} failed: {e}",
                    packet.pts
                );
                return Ok(());
            }
        };
        let decode_index = self.decoded;
        self.decoded += 1;
        let frame = output.map(|picture| DecodedFrame {
            picture,
            pts: packet.pts,
            duration: packet.duration,
            time_base: packet.time_base,
            color: active
                .color
                .or(self.config.track.color.unwrap_or(ColorInfo::UNSPECIFIED)),
            hdr: self.stream_hdr.or(self.config.track.hdr),
            sample_aspect: active.sample_aspect,
            keyframe: nal.is_irap(),
            decode_index,
        });
        self.dpb
            .store_current(poc, Some(setup_slot), frame, active.limits, &mut self.ready);
        Ok(())
    }
}

/// The slice header and parameter set values `StdVideoDecodeH265PictureInfo`
/// takes.
#[derive(Clone, Copy, Debug)]
struct PictureFields {
    irap: bool,
    idr: bool,
    short_term_ref_pic_set_sps_flag: bool,
    num_delta_pocs_of_ref_rps_idx: u32,
    st_rps_bits: u32,
    vps_id: u8,
    sps_id: u8,
    pps_id: u8,
}

/// `StdVideoDecodeH265ReferenceInfo` of a picture.
fn reference_info(poc: i32, long_term: bool) -> StdVideoDecodeH265ReferenceInfo {
    // SAFETY: a plain C structure of integers and bit fields; all zeros
    // is a valid value.
    let mut info: StdVideoDecodeH265ReferenceInfo = unsafe { std::mem::zeroed() };
    info.flags
        .set_used_for_long_term_reference(u32::from(long_term));
    info.flags.set_unused_for_reference(0);
    info.PicOrderCntVal = poc;
    info
}

/// `StdVideoDecodeH265PictureInfo` of the current picture.
fn picture_info(
    fields: &PictureFields,
    poc: i32,
    sets: &RefPicSets,
) -> StdVideoDecodeH265PictureInfo {
    // SAFETY: a plain C structure of integers, arrays and bit fields; all
    // zeros is a valid value.
    let mut info: StdVideoDecodeH265PictureInfo = unsafe { std::mem::zeroed() };
    info.flags.set_IrapPicFlag(u32::from(fields.irap));
    info.flags.set_IdrPicFlag(u32::from(fields.idr));
    info.flags.set_IsReference(1);
    info.flags
        .set_short_term_ref_pic_set_sps_flag(u32::from(fields.short_term_ref_pic_set_sps_flag));
    info.sps_video_parameter_set_id = fields.vps_id;
    info.pps_seq_parameter_set_id = fields.sps_id;
    info.pps_pic_parameter_set_id = fields.pps_id;
    info.NumDeltaPocsOfRefRpsIdx = u8::try_from(fields.num_delta_pocs_of_ref_rps_idx).unwrap_or(0);
    info.PicOrderCntVal = poc;
    info.NumBitsForSTRefPicSetInSlice = u16::try_from(fields.st_rps_bits).unwrap_or(0);
    let fill = |list: &[Option<u32>]| {
        let mut slots = [NO_SLOT; REF_LIST_SIZE];
        for (entry, slot) in slots.iter_mut().zip(list) {
            *entry = slot.and_then(|s| u8::try_from(s).ok()).unwrap_or(NO_SLOT);
        }
        slots
    };
    info.RefPicSetStCurrBefore = fill(&sets.st_curr_before);
    info.RefPicSetStCurrAfter = fill(&sets.st_curr_after);
    info.RefPicSetLtCurr = fill(&sets.lt_curr);
    info
}

/// The NAL units of an access unit: length-prefixed, or, when the track
/// has no configuration record (`length_size` 0), Annex B if the data
/// starts with a start code and 4-byte lengths otherwise.
fn split_access_unit(data: &[u8], length_size: u8) -> Vec<Result<&[u8], BitstreamError>> {
    if length_size == 0 {
        if data.starts_with(&[0, 0, 1]) || data.starts_with(&[0, 0, 0, 1]) {
            return annex_b(data).map(Ok).collect();
        }
        return length_prefixed(data, 4).collect();
    }
    length_prefixed(data, length_size).collect()
}

impl Decoder for H265Decoder {
    fn codec(&self) -> Codec {
        Codec::H265
    }

    fn format(&self) -> Option<StreamFormat> {
        self.format
    }

    fn decode(&mut self, packet: &Packet) -> Result<(), DecodeError> {
        let mut pending: Option<PendingPicture> = None;
        for nal in split_access_unit(&packet.data, self.length_size) {
            match nal {
                Ok(nal) if nal.len() >= 2 => self.add_nal(nal, packet, &mut pending)?,
                Ok(_) => {}
                Err(e) => {
                    log::warn!("H.265: packet pts {}: {e}", packet.pts);
                    if let Some(picture) = pending.as_mut() {
                        picture.broken = true;
                    }
                }
            }
        }
        if let Some(picture) = pending.take() {
            self.decode_picture(picture, packet)?;
        }
        Ok(())
    }

    fn next_frame(&mut self) -> Option<DecodedFrame> {
        self.ready.pop_front()
    }

    fn flush(&mut self) -> Result<(), DecodeError> {
        self.dpb.output_all(&mut self.ready);
        Ok(())
    }

    fn reset(&mut self) {
        self.dpb.clear();
        self.ready.clear();
        self.poc = PocState::default();
        self.need_irap = true;
        self.after_eos = false;
        self.skip_rasl = false;
        self.decoded = 0;
        if let Some(session) = self.session.as_mut() {
            session.reset();
        }
    }

    fn wait_for_capacity(&self, timeout: Duration) -> bool {
        match &self.session {
            Some(session) => session.wait_for_output(timeout),
            None => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn length_prefix(units: &[&[u8]]) -> Vec<u8> {
        let mut data = Vec::new();
        for unit in units {
            data.extend_from_slice(&(unit.len() as u32).to_be_bytes());
            data.extend_from_slice(unit);
        }
        data
    }

    #[test]
    fn needs_new_session_for_larger_or_other_streams() {
        let current = SessionConfig {
            codec: Codec::H265,
            profile: 1,
            bit_depth: 8,
            max_coded_extent: (1920, 1088),
            dpb_slots: 7,
            max_active_references: 6,
            output_pictures: 11,
            film_grain: false,
        };
        assert!(!needs_new_session(&current, &current));
        let smaller = SessionConfig {
            max_coded_extent: (1280, 720),
            dpb_slots: 5,
            ..current
        };
        assert!(!needs_new_session(&current, &smaller));
        let taller = SessionConfig {
            max_coded_extent: (1920, 1200),
            ..current
        };
        assert!(needs_new_session(&current, &taller));
        let ten_bits = SessionConfig {
            profile: 2,
            bit_depth: 10,
            ..current
        };
        assert!(needs_new_session(&current, &ten_bits));
        let more_slots = SessionConfig {
            dpb_slots: 8,
            ..current
        };
        assert!(needs_new_session(&current, &more_slots));
    }

    #[test]
    fn errors_that_end_decoding() {
        assert!(is_fatal(&DecodeError::Vulkan(hyperwm_vulkan::Error::Vk(
            vk::Result::ERROR_DEVICE_LOST
        ))));
        assert!(is_fatal(&DecodeError::Stalled));
        assert!(is_fatal(&DecodeError::Unsupported("x".into())));
        assert!(!is_fatal(&DecodeError::Vulkan(hyperwm_vulkan::Error::Vk(
            vk::Result::ERROR_OUT_OF_DEVICE_MEMORY
        ))));
        assert!(!is_fatal(&DecodeError::Bitstream(
            BitstreamError::Truncated
        )));
        assert!(fatal_parse(&BitstreamError::Unsupported("x".into())).is_some());
        assert!(fatal_parse(&BitstreamError::Truncated).is_none());
    }

    #[test]
    fn picture_info_fills_slots_and_flags() {
        let fields = PictureFields {
            irap: false,
            idr: false,
            short_term_ref_pic_set_sps_flag: false,
            num_delta_pocs_of_ref_rps_idx: 2,
            st_rps_bits: 11,
            vps_id: 1,
            sps_id: 2,
            pps_id: 3,
        };
        let sets = RefPicSets {
            st_curr_before: vec![Some(2), Some(0)],
            st_curr_after: vec![Some(4)],
            lt_curr: vec![],
            references: Vec::new(),
        };
        let info = picture_info(&fields, 21, &sets);
        assert_eq!(info.flags.IrapPicFlag(), 0);
        assert_eq!(info.flags.IdrPicFlag(), 0);
        assert_eq!(info.flags.IsReference(), 1);
        assert_eq!(info.flags.short_term_ref_pic_set_sps_flag(), 0);
        assert_eq!(info.sps_video_parameter_set_id, 1);
        assert_eq!(info.pps_seq_parameter_set_id, 2);
        assert_eq!(info.pps_pic_parameter_set_id, 3);
        assert_eq!(info.NumDeltaPocsOfRefRpsIdx, 2);
        assert_eq!(info.NumBitsForSTRefPicSetInSlice, 11);
        assert_eq!(info.PicOrderCntVal, 21);
        assert_eq!(
            info.RefPicSetStCurrBefore,
            [2, 0, 255, 255, 255, 255, 255, 255]
        );
        assert_eq!(
            info.RefPicSetStCurrAfter,
            [4, 255, 255, 255, 255, 255, 255, 255]
        );
        assert_eq!(info.RefPicSetLtCurr, [255; 8]);
        let idr = PictureFields {
            irap: true,
            idr: true,
            short_term_ref_pic_set_sps_flag: true,
            ..fields
        };
        let info = picture_info(&idr, 0, &RefPicSets::default());
        assert_eq!(info.flags.IrapPicFlag(), 1);
        assert_eq!(info.flags.IdrPicFlag(), 1);
        assert_eq!(info.flags.short_term_ref_pic_set_sps_flag(), 1);
        let reference = reference_info(-3, true);
        assert_eq!(reference.flags.used_for_long_term_reference(), 1);
        assert_eq!(reference.flags.unused_for_reference(), 0);
        assert_eq!(reference.PicOrderCntVal, -3);
    }

    #[test]
    fn access_units_split_by_length_or_start_code() {
        let a: &[u8] = &[0x40, 0x01, 0xAA];
        let b: &[u8] = &[0x26, 0x01, 0xBB, 0xCC];
        let prefixed = length_prefix(&[a, b]);
        let units: Vec<&[u8]> = split_access_unit(&prefixed, 4)
            .into_iter()
            .map(|u| u.expect("whole units"))
            .collect();
        assert_eq!(units, vec![a, b]);
        let mut annex = vec![0, 0, 0, 1];
        annex.extend_from_slice(a);
        annex.extend_from_slice(&[0, 0, 1]);
        annex.extend_from_slice(b);
        let units: Vec<&[u8]> = split_access_unit(&annex, 0)
            .into_iter()
            .map(|u| u.expect("whole units"))
            .collect();
        assert_eq!(units, vec![a, b]);
        // Truncated: the error is reported, nothing panics.
        let truncated = &prefixed[..prefixed.len() - 1];
        assert!(split_access_unit(truncated, 4).iter().any(Result::is_err));
    }
}
