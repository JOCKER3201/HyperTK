// HyperTK, no upstream counterpart: AV1 decoding on Vulkan Video, written
// from the AV1 Bitstream & Decoding Process Specification (1.0.0 with
// Errata 1) 7.20 and 7.21 (reference frame update and loading), 7.18.2
// (show_existing_frame) and the Vulkan specification
// (VK_KHR_video_decode_av1). The specification's text is not in the tree.
// Owner: video-decode-hevc-av1.
//! The AV1 decoder.
//!
//! Per packet (temporal unit): `bitstream::av1::Parser::parse_temporal_unit`
//! (the `av1C` config OBUs first); a new sequence header renews the
//! session parameters (another bit depth, profile or film grain mode
//! drops the session). The session is created at the first decoded frame
//! for its size and recreated for a larger frame (**Sizes**). For each
//! frame: with
//! `show_existing_frame`, output the slot's kept picture (a key frame also
//! refreshes every slot with it, as the parser does); otherwise allocate a
//! setup slot, map `ref_frame_idx` to the slots that hold those frames
//! (`referenceNameSlotIndices`), fill the reference information of the
//! setup slot (`frame_type`, `RefFrameSignBias`, `OrderHint`,
//! `SavedOrderHints`, the CDF and segmentation flags), take the frame
//! header's `PictureStd`, upload `header_obu_offset..end` with the frame
//! header and tile offsets rebased, decode with `output` = `show_frame ||
//! showable_frame`, then apply `refresh_frame_flags` to the eight
//! reference slots (a slot's picture is released when no reference name
//! and no showable frame needs it). Film grain: applied by the device when
//! the profile supports it (distinct output only), otherwise ignored with
//! one warning per stream; `show_existing_frame` shows the kept output
//! picture as it was decoded (with the grain the device applied then,
//! with the frame's own grain parameters, which `load_grain_params` would
//! load for it). DPB slots: 9 (8 references + the frame being decoded).
//!
//! **Details.** Intra frames name no references (every
//! `referenceNameSlotIndices` entry −1). The coded extent of a decode is
//! `UpscaledWidth` × `FrameHeight`, which is also the visible rectangle.
//! A frame shown at once (`show_frame`) hands its output picture to the
//! consumer, so a later `show_existing_frame` of it (allowed for shown
//! inter frames, which have `showable_frame` 1) cannot show it again: it
//! is skipped with one warning per stream. Frames that cannot be decoded
//! (skipped while waiting for a shown key frame, missing references, a
//! failed decode) empty the slots of their `refresh_frame_flags`, so the
//! parser's slots and the decoder's stay the same. Waiting for a random
//! access point ends at a key frame with `show_frame`, or at
//! `show_existing_frame` of a key frame the decoder holds (it then fills
//! every slot); a packet that fails to parse empties every slot.
//!
//! **Sizes.** `max_frame_width_minus_1` and `max_frame_height_minus_1`
//! of the sequence header are only upper bounds (AV1 5.5.1, 5.9.5 and
//! 7.21): with `frame_size_override_flag` every frame codes its own size,
//! and encoders may write maxima far beyond the real frames (SVT-AV1 with
//! switch frames writes 16384 × 8704 for a 320 × 176 video). So the
//! sequence header's format is checked against the device's capabilities
//! without a size (profile, bit depth, chroma, level), and each frame's
//! `UpscaledWidth` × `FrameHeight` when it is decoded (a size outside the
//! device's range is `Unsupported`). The session is created at the first
//! decoded frame (contract section 6, session lifetime): at the sequence
//! header's maximum when the device decodes that size (no later frame of
//! the sequence can need more, so frames that change size within a
//! sequence decode in one session), otherwise at the frame's size, and
//! then recreated, larger, for a frame that does not fit. A recreated
//! session has none of the old one's references: an intra frame that
//! needs it is decoded in it (the slots it does not refresh become
//! empty), an inter frame is skipped and decoding waits for a shown key
//! frame. [`Decoder::format`] reports the largest frame size decoded with
//! the session as the coded size, 0 × 0 (unknown) before the first frame.

mod refs;

use std::collections::VecDeque;
use std::time::Duration;

use ash::vk::native::{StdVideoDecodeAV1PictureInfo, StdVideoDecodeAV1ReferenceInfo};
use hyperwm_vulkan::{ash, vk};

use crate::bitstream::av1::{
    Av1Config, Frame, FrameHeader, FrameType, Parser, SequenceHeader, SequenceStd, metadata_hdr,
};
use crate::decode::{
    CodecPicture, DecodePicture, DecodeSession, DecodedFrame, Decoder, DecoderConfig,
    OutputPicture, ProfileSupport, ReferenceInfo, SessionConfig, SessionParameters, VideoDevice,
};
use crate::error::{BitstreamError, DecodeError};
use crate::types::{Codec, ColorInfo, HdrMetadata, Packet, Std, StreamFormat};

use refs::{DPB_SLOTS, REFS_PER_FRAME, RefFrame, RefSlots};

/// Whether an error ends decoding (device loss, a format the device
/// cannot decode, a stalled consumer) instead of failing one frame.
fn is_fatal(error: &DecodeError) -> bool {
    matches!(
        error,
        DecodeError::Vulkan(hyperwm_vulkan::Error::Vk(vk::Result::ERROR_DEVICE_LOST))
            | DecodeError::NoVideoDecode
            | DecodeError::Unsupported(_)
            | DecodeError::Stalled
    )
}

/// Whether a session made for `current` cannot decode what `wanted`
/// describes.
fn needs_new_session(current: &SessionConfig, wanted: &SessionConfig) -> bool {
    current.profile != wanted.profile
        || current.bit_depth != wanted.bit_depth
        || wanted.max_coded_extent.0 > current.max_coded_extent.0
        || wanted.max_coded_extent.1 > current.max_coded_extent.1
        || wanted.dpb_slots > current.dpb_slots
        || wanted.film_grain != current.film_grain
}

/// `format` with another coded size.
fn with_coded_size(format: StreamFormat, (width, height): (u32, u32)) -> StreamFormat {
    StreamFormat {
        coded_width: width,
        coded_height: height,
        ..format
    }
}

/// The value of `frame_type` in Vulkan's std structures.
fn frame_type_value(frame_type: FrameType) -> u8 {
    match frame_type {
        FrameType::Key => 0,
        FrameType::Inter => 1,
        FrameType::IntraOnly => 2,
        FrameType::Switch => 3,
    }
}

/// The values of a frame header the reference information keeps.
#[derive(Clone, Copy, Debug)]
struct ReferenceFields {
    frame_type: FrameType,
    disable_frame_end_update_cdf: bool,
    segmentation_enabled: bool,
    order_hint: u32,
    order_hints: [u32; 8],
    ref_frame_sign_bias: [bool; 8],
}

impl ReferenceFields {
    fn of(header: &FrameHeader) -> ReferenceFields {
        ReferenceFields {
            frame_type: header.frame_type,
            disable_frame_end_update_cdf: header.disable_frame_end_update_cdf,
            segmentation_enabled: header.segmentation_enabled,
            order_hint: header.order_hint,
            order_hints: header.order_hints,
            ref_frame_sign_bias: header.ref_frame_sign_bias,
        }
    }
}

/// `StdVideoDecodeAV1ReferenceInfo` of a frame: the values its DPB slot
/// keeps for the frames that reference it (`RefFrameSignBias` as a bit
/// mask, bit `i` for `RefFrameSignBias[i]`; `SavedOrderHints` the frame's
/// `OrderHints`).
fn reference_info(fields: &ReferenceFields) -> StdVideoDecodeAV1ReferenceInfo {
    // SAFETY: a plain C structure of integers, arrays and bit fields; all
    // zeros is a valid value.
    let mut info: StdVideoDecodeAV1ReferenceInfo = unsafe { std::mem::zeroed() };
    info.flags
        .set_disable_frame_end_update_cdf(u32::from(fields.disable_frame_end_update_cdf));
    info.flags
        .set_segmentation_enabled(u32::from(fields.segmentation_enabled));
    info.frame_type = frame_type_value(fields.frame_type);
    info.RefFrameSignBias = fields
        .ref_frame_sign_bias
        .iter()
        .enumerate()
        .fold(0u8, |mask, (i, &bias)| mask | (u8::from(bias) << i));
    // Order hints have at most 8 bits (`OrderHintBits` ≤ 8).
    info.OrderHint = fields.order_hint as u8;
    info.SavedOrderHints = fields.order_hints.map(|hint| hint as u8);
    info
}

/// The picture information without film grain application (the session
/// cannot apply it). The pointers still point into the same owner.
fn without_grain<'a>(
    std: Std<'a, StdVideoDecodeAV1PictureInfo>,
) -> Std<'a, StdVideoDecodeAV1PictureInfo> {
    let mut value = *std.get();
    value.flags.set_apply_grain(0);
    // SAFETY: `value` is a copy of `std`'s structure with one flag
    // cleared; its pointers are the ones `std` guaranteed valid for 'a.
    unsafe { Std::new(value) }
}

/// The tile offsets (rebased to `base`) and sizes of a frame, checked to
/// lie within `base..end`. `None` when tiles are missing or out of range.
fn tile_ranges(frame: &Frame, expected: u32) -> Option<(Vec<u32>, Vec<u32>)> {
    let base = frame.header_obu_offset;
    let mut offsets = Vec::new();
    let mut sizes = Vec::new();
    for tile in frame.tile_groups.iter().flat_map(|g| &g.tiles) {
        let end = tile.offset.checked_add(tile.size)?;
        if tile.offset < base || end > frame.end {
            return None;
        }
        offsets.push(u32::try_from(tile.offset - base).ok()?);
        sizes.push(u32::try_from(tile.size).ok()?);
    }
    (offsets.len() == expected as usize && !offsets.is_empty()).then_some((offsets, sizes))
}

/// The AV1 decoder. `Send`.
pub struct Av1Decoder {
    format: Option<StreamFormat>,
    device: VideoDevice,
    config: DecoderConfig,
    parser: Parser,
    session: Option<DecodeSession>,
    /// The sequence header changed since the session parameters were set.
    params_dirty: bool,
    /// The std structures of the session parameters in use, kept as long
    /// as the parameters: the NVIDIA driver reads what the sequence header
    /// points to after the parameters were created
    /// (session.rs module docs, **Details**).
    sequence_std: Option<SequenceStd>,
    /// The largest `UpscaledWidth` × `FrameHeight` decoded with the
    /// session (the coded size of [`Decoder::format`]); 0 × 0 before the
    /// first frame.
    largest_frame: (u32, u32),
    refs: RefSlots<StdVideoDecodeAV1ReferenceInfo, OutputPicture>,
    ready: VecDeque<DecodedFrame>,
    /// Frames are skipped until a key frame with `show_frame` (start,
    /// reset, errors).
    need_key: bool,
    /// The latest HDR metadata OBUs.
    stream_hdr: HdrMetadata,
    /// Frames decoded since creation or the last reset.
    decoded: u64,
    next_frame_id: u64,
    warned_grain: bool,
    warned_reshow: bool,
}

impl Av1Decoder {
    /// Parses the track's `av1C` (its sequence header), checks the format
    /// against the device's capabilities and creates the session.
    pub fn new(device: &VideoDevice, config: &DecoderConfig) -> Result<Av1Decoder, DecodeError> {
        if device.decode_queue().is_none() {
            return Err(DecodeError::NoVideoDecode);
        }
        if let Some(codec) = config.track.codec
            && codec != Codec::Av1
        {
            return Err(DecodeError::Unsupported(format!(
                "the {} track ({}) is not AV1",
                codec, config.track.codec_id
            )));
        }
        let mut decoder = Av1Decoder {
            format: None,
            device: device.clone(),
            config: config.clone(),
            parser: Parser::new(),
            session: None,
            params_dirty: false,
            sequence_std: None,
            largest_frame: (0, 0),
            refs: RefSlots::default(),
            ready: VecDeque::new(),
            need_key: true,
            stream_hdr: HdrMetadata::default(),
            decoded: 0,
            next_frame_id: 0,
            warned_grain: false,
            warned_reshow: false,
        };
        if !config.track.codec_config.is_empty() {
            let record = Av1Config::parse(&config.track.codec_config)?;
            if !record.config_obus.is_empty() {
                match decoder.parser.parse_config_obus(&record.config_obus) {
                    Ok(()) => {}
                    Err(BitstreamError::Unsupported(what)) => {
                        return Err(DecodeError::Unsupported(
                            BitstreamError::Unsupported(what).to_string(),
                        ));
                    }
                    Err(e) => log::warn!("AV1: the av1C configuration OBUs: {e}"),
                }
            }
        }
        if decoder.parser.sequence_header().is_some() {
            decoder.on_sequence_header()?;
        }
        Ok(decoder)
    }

    /// A new sequence header: checks its format without a size (module
    /// docs, **Sizes**), renews the session parameters and drops the
    /// session when it no longer fits (another profile, bit depth or film
    /// grain mode, or a larger maximum frame size the device decodes); the
    /// next decoded frame creates it again.
    fn on_sequence_header(&mut self) -> Result<(), DecodeError> {
        let Some(sequence) = self.parser.sequence_header() else {
            return Ok(());
        };
        let format = with_coded_size(sequence.format(), self.largest_frame);
        // 0 × 0: `check` skips the size.
        let support = *self
            .device
            .capabilities()
            .check(&with_coded_size(format, (0, 0)))
            .map_err(DecodeError::Unsupported)?;
        let wanted = self.session_config(&support, sequence, &format)?;
        // A larger maximum the device decodes: the next key frame (a new
        // coded video sequence starts with one) gets a session of that
        // size, as the first frame of a stream does.
        let (max_width, max_height) = support.max_coded_extent;
        let larger_maximum = |current: &SessionConfig| {
            sequence.max_frame_width <= max_width
                && sequence.max_frame_height <= max_height
                && (sequence.max_frame_width > current.max_coded_extent.0
                    || sequence.max_frame_height > current.max_coded_extent.1)
        };
        if let Some(session) = &self.session
            && (needs_new_session(session.config(), &wanted) || larger_maximum(session.config()))
        {
            // A new coded video sequence: references of the old session
            // are gone; the next frame is a key frame.
            drop(self.refs.clear());
            self.need_key = true;
            self.session = None;
            self.largest_frame = (0, 0);
        }
        self.params_dirty = true;
        self.format = Some(with_coded_size(format, self.largest_frame));
        Ok(())
    }

    /// Makes sure the session can decode a frame of `header`'s size
    /// (module docs, **Sizes**): checks the frame's size against the
    /// device, creates the session at the first frame and recreates it,
    /// larger, for a frame that does not fit. Whether the reference slots
    /// were emptied (a session was replaced).
    fn prepare_session(&mut self, header: &FrameHeader) -> Result<bool, DecodeError> {
        let Some(sequence) = self.parser.sequence_header() else {
            return Ok(false);
        };
        let frame = (header.upscaled_width, header.frame_height);
        let format = with_coded_size(sequence.format(), frame);
        let support = *self
            .device
            .capabilities()
            .check(&format)
            .map_err(DecodeError::Unsupported)?;
        let mut wanted = self.session_config(&support, sequence, &format)?;
        let fits = self
            .session
            .as_ref()
            .is_some_and(|session| !needs_new_session(session.config(), &wanted));
        let replaced = !fits && self.session.is_some();
        if !fits {
            // The sequence header's maximum bounds every frame of the
            // sequence: a session of that size is never recreated for a
            // larger frame. A maximum beyond the device's sizes is no real
            // frame size: the session then follows the frames.
            let (max_width, max_height) = support.max_coded_extent;
            if sequence.max_frame_width <= max_width && sequence.max_frame_height <= max_height {
                wanted.max_coded_extent.0 = wanted.max_coded_extent.0.max(sequence.max_frame_width);
                wanted.max_coded_extent.1 =
                    wanted.max_coded_extent.1.max(sequence.max_frame_height);
            }
            if replaced {
                // Pictures of the old session stay valid until dropped; its
                // DPB slots cannot be referenced from the new one.
                drop(self.refs.clear());
            }
            self.session = None;
            self.session = Some(DecodeSession::new(&self.device, &wanted)?);
            self.params_dirty = true;
            if !replaced {
                self.largest_frame = (0, 0);
            }
        }
        self.largest_frame = (
            self.largest_frame.0.max(frame.0),
            self.largest_frame.1.max(frame.1),
        );
        self.format = Some(with_coded_size(format, self.largest_frame));
        Ok(replaced)
    }

    /// The session a sequence needs for frames up to `format`'s coded
    /// size (9 DPB slots, the output pool on top, film grain when the
    /// device applies it); never smaller than the current session of the
    /// same profile and bit depth.
    fn session_config(
        &self,
        support: &ProfileSupport,
        sequence: &SequenceHeader,
        format: &StreamFormat,
    ) -> Result<SessionConfig, DecodeError> {
        if support.max_dpb_slots < DPB_SLOTS {
            return Err(DecodeError::Unsupported(format!(
                "the graphics hardware keeps {} AV1 reference frames, decoding needs {DPB_SLOTS}",
                support.max_dpb_slots
            )));
        }
        let film_grain =
            sequence.film_grain_params_present && support.film_grain && support.distinct;
        let mut extent = (format.coded_width, format.coded_height);
        if let Some(session) = &self.session {
            let current = session.config();
            if current.profile == format.profile && current.bit_depth == format.bit_depth {
                extent.0 = extent.0.max(current.max_coded_extent.0);
                extent.1 = extent.1.max(current.max_coded_extent.1);
            }
        }
        Ok(SessionConfig {
            codec: Codec::Av1,
            profile: format.profile,
            bit_depth: format.bit_depth,
            max_coded_extent: extent,
            dpb_slots: DPB_SLOTS,
            max_active_references: support
                .max_active_references
                .min(REFS_PER_FRAME as u32)
                .max(1),
            output_pictures: DPB_SLOTS + self.config.extra_pictures,
            film_grain,
        })
    }

    /// The frame of a decoded picture as the consumer gets it.
    fn frame(
        &self,
        picture: OutputPicture,
        packet: &Packet,
        key_frame: bool,
        decode_index: u64,
    ) -> DecodedFrame {
        let color = self
            .parser
            .sequence_header()
            .map_or(ColorInfo::UNSPECIFIED, |s| s.color);
        DecodedFrame {
            picture,
            pts: packet.pts,
            duration: packet.duration,
            time_base: packet.time_base,
            color: color.or(self.config.track.color.unwrap_or(ColorInfo::UNSPECIFIED)),
            hdr: self.stream_hdr.or(self.config.track.hdr),
            // AV1 has no sample aspect ratio of its own: the container's.
            sample_aspect: self.config.track.sample_aspect.unwrap_or((1, 1)),
            keyframe: key_frame,
            decode_index,
        }
    }

    /// A frame that is not decoded: the parser stored it in the slots of
    /// its `refresh_frame_flags`, which become empty here.
    fn skip_frame(&mut self, header: &FrameHeader) {
        drop(self.refs.invalidate(header.refresh_frame_flags));
    }

    /// `show_existing_frame`.
    fn show_existing(&mut self, header: &FrameHeader, packet: &Packet) {
        let (shown, released) = self
            .refs
            .show_existing(usize::from(header.frame_to_show_map_idx));
        drop(released);
        if shown.as_ref().is_some_and(|s| s.key_frame) {
            // A decoded key frame now fills every slot, here and in the
            // parser: the frames after it decode (a forward key frame is a
            // random access point too).
            self.need_key = false;
        }
        match shown {
            Some(shown) => match shown.kept {
                Some(picture) => {
                    let frame = self.frame(picture, packet, shown.key_frame, shown.decode_index);
                    self.ready.push_back(frame);
                }
                None => {
                    if !self.need_key && !self.warned_reshow {
                        self.warned_reshow = true;
                        log::warn!(
                            "AV1: show_existing_frame of a frame that was already shown or is not \
                             showable (pts {}); it is skipped",
                            packet.pts
                        );
                    }
                }
            },
            None => {
                if !self.need_key {
                    log::warn!(
                        "AV1: show_existing_frame of an empty slot {} (pts {})",
                        header.frame_to_show_map_idx,
                        packet.pts
                    );
                }
            }
        }
    }

    /// Decodes one frame of a temporal unit; only fatal errors are
    /// returned.
    fn decode_frame(&mut self, frame: &Frame, packet: &Packet) -> Result<(), DecodeError> {
        let header = &frame.header;
        if header.show_existing_frame {
            self.show_existing(header, packet);
            return Ok(());
        }
        if self.need_key {
            if header.frame_type == FrameType::Key && header.show_frame {
                self.need_key = false;
            } else {
                log::debug!(
                    "AV1: skipping a frame before a key frame (pts {})",
                    packet.pts
                );
                self.skip_frame(header);
                return Ok(());
            }
        }
        if self.prepare_session(header)? && !header.frame_is_intra {
            log::warn!(
                "AV1: a frame larger than the decoding session needs a new session, which has \
                 none of its references; waiting for a key frame (pts {})",
                packet.pts
            );
            self.skip_frame(header);
            self.need_key = true;
            return Ok(());
        }
        let Some(config) = self.session.as_ref().map(|s| *s.config()) else {
            self.skip_frame(header);
            return Ok(());
        };
        if self.params_dirty {
            let result = match (self.session.as_mut(), self.parser.sequence_header()) {
                (Some(session), Some(sequence)) => {
                    let sequence_std = sequence.to_std();
                    let result = session.set_parameters(&SessionParameters::Av1 {
                        sequence: sequence_std.raw(),
                    });
                    if result.is_ok() {
                        self.sequence_std = Some(sequence_std);
                    }
                    result
                }
                _ => Ok(()),
            };
            match result {
                Ok(()) => self.params_dirty = false,
                Err(e) if is_fatal(&e) => return Err(e),
                Err(e) => {
                    log::warn!("AV1: session parameters (pts {}): {e}", packet.pts);
                    self.skip_frame(header);
                    self.need_key = true;
                    return Ok(());
                }
            }
        }

        let (reference_name_slots, references) = if header.frame_is_intra {
            ([-1; REFS_PER_FRAME], Vec::new())
        } else {
            match self.refs.references(&header.ref_frame_idx) {
                Some(found) => found,
                None => {
                    log::warn!(
                        "AV1: dropping a frame with missing references (pts {})",
                        packet.pts
                    );
                    self.skip_frame(header);
                    self.need_key = true;
                    return Ok(());
                }
            }
        };
        if references.len() > config.max_active_references as usize {
            log::warn!(
                "AV1: a frame uses {} references, the device {} (pts {})",
                references.len(),
                config.max_active_references,
                packet.pts
            );
            self.skip_frame(header);
            self.need_key = true;
            return Ok(());
        }
        let Some(setup_slot) = self.refs.free_dpb_slot(config.dpb_slots) else {
            log::warn!("AV1: no free DPB slot (pts {})", packet.pts);
            self.skip_frame(header);
            self.need_key = true;
            return Ok(());
        };
        let Some((tile_offsets, tile_sizes)) = tile_ranges(frame, header.tile_count) else {
            log::warn!(
                "AV1: a frame with missing or broken tiles (pts {})",
                packet.pts
            );
            self.skip_frame(header);
            self.need_key = true;
            return Ok(());
        };
        let Some(data) = packet.data.get(frame.header_obu_offset..frame.end) else {
            self.skip_frame(header);
            self.need_key = true;
            return Ok(());
        };
        let Some(sequence) = self.parser.sequence_header() else {
            self.skip_frame(header);
            return Ok(());
        };
        if header.apply_grain && !config.film_grain && !self.warned_grain {
            self.warned_grain = true;
            log::warn!(
                "AV1: the stream has film grain; the graphics hardware does not apply it, so \
                 frames are shown without"
            );
        }

        let fields = ReferenceFields::of(header);
        let setup_info = reference_info(&fields);
        let picture_std = header.to_std(sequence);
        let std = if header.apply_grain && !config.film_grain {
            without_grain(picture_std.raw())
        } else {
            picture_std.raw()
        };
        let references: Vec<(u32, ReferenceInfo)> = references
            .into_iter()
            .map(|(slot, info)| (slot, ReferenceInfo::Av1(info)))
            .collect();
        let decode = DecodePicture {
            bitstream: data,
            codec: CodecPicture::Av1 {
                std,
                reference_name_slots,
                frame_header_offset: 0,
                tile_offsets: &tile_offsets,
                tile_sizes: &tile_sizes,
            },
            coded_extent: (header.upscaled_width, header.frame_height),
            setup_slot,
            setup_info: ReferenceInfo::Av1(setup_info),
            reference: header.refresh_frame_flags != 0,
            references: &references,
            output: header.show_frame || header.showable_frame,
            visible: (0, 0, header.upscaled_width, header.frame_height),
        };
        let Some(session) = self.session.as_mut() else {
            return Ok(());
        };
        let output = match session.decode(&decode) {
            Ok(output) => output,
            Err(e) if is_fatal(&e) => {
                self.need_key = true;
                return Err(e);
            }
            Err(e) => {
                log::warn!("AV1: decoding the frame of pts {} failed: {e}", packet.pts);
                self.skip_frame(header);
                self.need_key = true;
                return Ok(());
            }
        };
        let decode_index = self.decoded;
        self.decoded += 1;
        let key_frame = header.frame_type == FrameType::Key;
        let mut kept = None;
        if let Some(picture) = output {
            if header.show_frame {
                let frame = self.frame(picture, packet, key_frame, decode_index);
                self.ready.push_back(frame);
            } else if header.showable_frame {
                kept = Some(picture);
            }
        }
        let id = self.next_frame_id;
        self.next_frame_id += 1;
        let released = self.refs.store(
            RefFrame {
                id,
                dpb_slot: setup_slot,
                info: setup_info,
                key_frame,
                decode_index,
                kept,
            },
            header.refresh_frame_flags,
        );
        drop(released);
        Ok(())
    }
}

impl Decoder for Av1Decoder {
    fn codec(&self) -> Codec {
        Codec::Av1
    }

    fn format(&self) -> Option<StreamFormat> {
        self.format
    }

    fn decode(&mut self, packet: &Packet) -> Result<(), DecodeError> {
        let unit = match self.parser.parse_temporal_unit(&packet.data, None) {
            Ok(unit) => unit,
            Err(BitstreamError::Unsupported(what)) => {
                return Err(DecodeError::Unsupported(
                    BitstreamError::Unsupported(what).to_string(),
                ));
            }
            Err(e) => {
                // The parser may have stored some of the unit's frames:
                // nothing of the slots can be trusted until a key frame.
                log::warn!("AV1: dropping packet pts {}: {e}", packet.pts);
                drop(self.refs.clear());
                self.need_key = true;
                return Ok(());
            }
        };
        if unit.new_sequence_header {
            self.on_sequence_header()?;
        }
        if !unit.metadata.is_empty() {
            self.stream_hdr = metadata_hdr(&unit.metadata).or(self.stream_hdr);
        }
        for frame in &unit.frames {
            self.decode_frame(frame, packet)?;
        }
        Ok(())
    }

    fn next_frame(&mut self) -> Option<DecodedFrame> {
        self.ready.pop_front()
    }

    fn flush(&mut self) -> Result<(), DecodeError> {
        // Shown frames are output at once; hidden frames never shown are
        // not output (as in the specification's output process).
        Ok(())
    }

    fn reset(&mut self) {
        self.parser.reset();
        drop(self.refs.clear());
        self.ready.clear();
        self.need_key = true;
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

    #[test]
    fn reference_info_packs_the_frame_values() {
        let fields = ReferenceFields {
            frame_type: FrameType::Inter,
            disable_frame_end_update_cdf: true,
            segmentation_enabled: false,
            order_hint: 0x1_23,
            order_hints: [0, 3, 2, 1, 0, 7, 6, 5],
            ref_frame_sign_bias: [false, false, false, false, false, true, true, true],
        };
        let info = reference_info(&fields);
        assert_eq!(info.flags.disable_frame_end_update_cdf(), 1);
        assert_eq!(info.flags.segmentation_enabled(), 0);
        assert_eq!(info.frame_type, 1);
        assert_eq!(info.RefFrameSignBias, 0b1110_0000);
        assert_eq!(info.OrderHint, 0x23);
        assert_eq!(info.SavedOrderHints, [0, 3, 2, 1, 0, 7, 6, 5]);
        assert_eq!(frame_type_value(FrameType::Key), 0);
        assert_eq!(frame_type_value(FrameType::IntraOnly), 2);
        assert_eq!(frame_type_value(FrameType::Switch), 3);
    }

    #[test]
    fn grain_is_cleared_in_a_copy() {
        // SAFETY: plain data; all zeros is valid and holds no pointers.
        let mut value: StdVideoDecodeAV1PictureInfo = unsafe { std::mem::zeroed() };
        value.flags.set_apply_grain(1);
        value.OrderHint = 9;
        // SAFETY: every pointer is null.
        let std = unsafe { Std::new(value) };
        let cleared = without_grain(std);
        assert_eq!(cleared.flags.apply_grain(), 0);
        assert_eq!(cleared.OrderHint, 9);
    }

    #[test]
    fn needs_new_session_for_other_sequences() {
        let current = SessionConfig {
            codec: Codec::Av1,
            profile: 0,
            bit_depth: 8,
            max_coded_extent: (1920, 1080),
            dpb_slots: 9,
            max_active_references: 7,
            output_pictures: 13,
            film_grain: false,
        };
        assert!(!needs_new_session(&current, &current));
        assert!(needs_new_session(
            &current,
            &SessionConfig {
                bit_depth: 10,
                ..current
            }
        ));
        assert!(needs_new_session(
            &current,
            &SessionConfig {
                film_grain: true,
                ..current
            }
        ));
        assert!(needs_new_session(
            &current,
            &SessionConfig {
                max_coded_extent: (3840, 2160),
                ..current
            }
        ));
        assert!(!needs_new_session(
            &current,
            &SessionConfig {
                max_coded_extent: (640, 360),
                ..current
            }
        ));
        assert!(is_fatal(&DecodeError::Stalled));
        assert!(!is_fatal(&DecodeError::Vulkan(hyperwm_vulkan::Error::Vk(
            vk::Result::ERROR_INITIALIZATION_FAILED
        ))));
    }
}
