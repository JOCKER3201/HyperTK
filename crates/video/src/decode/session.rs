// HyperTK, no upstream counterpart: video sessions, session parameters,
// the decoded picture buffer and decode commands, written from the Vulkan
// specification (video coding scopes, DPB slots, picture resources,
// VK_KHR_video_decode_queue and the codec extensions); Mesa's
// src/vulkan/runtime/vk_video.c (MIT) shows how drivers read them. Owner:
// video-decode-core.
//! The framework the codec decoders build on: one [`DecodeSession`] per
//! stream configuration.
//!
//! **What the session does.** Creates the `VkVideoSessionKHR` for the
//! profile (with `VkVideoDecodeH264ProfileInfoKHR` progressive picture
//! layout, `VkVideoDecodeH265ProfileInfoKHR`, or
//! `VkVideoDecodeAV1ProfileInfoKHR` with `filmGrainSupport`), binds its
//! memory, allocates the DPB (one image per slot with
//! `SEPARATE_REFERENCE_IMAGES`, else one image with a layer per slot), the
//! output pictures (picture.rs), a ring of host-visible bitstream buffers
//! (`VIDEO_DECODE_SRC` usage, the profile list chained, grown to the
//! largest picture, offsets and sizes aligned to
//! `minBitstreamBufferOffsetAlignment`/`SizeAlignment`, padding zeroed), a
//! result-status query pool when the decode family supports it, a
//! timeline semaphore on the decode queue and one on the graphics queue
//! (the coincide copies). Each [`DecodeSession::decode`] records one
//! command buffer on the decode queue: begin coding (the active reference
//! slots plus the setup slot; a reset control on the first scope and after
//! [`DecodeSession::reset`]), the layout transitions of the setup and
//! output images, `vkCmdDecodeVideoKHR`, end coding; submits it waiting
//! for the release points of the output picture it reuses and signalling
//! the next timeline value. The result status of a decode is read without
//! blocking once its point has passed (at the latest before its query slot
//! is reused); a failure is logged as a warning with the slot and the
//! picture is still output. Session parameters are created anew on every
//! [`DecodeSession::set_parameters`] (old ones are destroyed once no
//! submission uses them), so redefining a parameter set id is always
//! valid.
//!
//! **What the codec decoder does.** Parses, keeps the codec's reference
//! state and chooses slots: every picture is decoded with a setup slot
//! (`setup_slot`, `setup_info`); `reference` says whether the slot stays
//! active as a reference afterwards; `references` lists the active slots
//! the picture uses with their std reference information. Slots are
//! integers below [`SessionConfig::dpb_slots`]; the session tracks which
//! are active and fails with [`DecodeError::Unsupported`] (a decoder bug)
//! when a reference names an inactive slot.
//!
//! **Details of this implementation.**
//! - Distinct output pictures are used when the profile has
//!   `DPB_AND_OUTPUT_DISTINCT`; otherwise the decode output is the setup
//!   slot's DPB picture and a command buffer on the graphics queue copies
//!   it into the output picture (the DPB images are then `CONCURRENT`
//!   over both families, the copy waits for the decode, and the next
//!   decode waits for the last copy, so the copy's layout transitions of
//!   the DPB never race a decode). With distinct outputs, decodes whose
//!   picture is not output write into a scratch picture of the session.
//! - In the begin-coding scope the setup slot's picture resource is bound
//!   with slot index −1 (it is activated by the decode); the references
//!   keep their indices.
//! - The output pictures are created on demand, up to
//!   [`SessionConfig::output_pictures`].
//! - Dropping the session never blocks: its objects are destroyed by the
//!   device once the session's last decode and copy have finished.
//! - The session's size (and its pictures') is never exactly the
//!   profile's minimum: where the aligned size would equal it, it is one
//!   granularity step larger. The NVIDIA driver (620) fails every picture
//!   of a session whose height is its reported minimum (64 lines for
//!   H.264) in `vkEndCommandBuffer` with
//!   `VK_ERROR_INVALID_VIDEO_STD_PARAMETERS_KHR`; the same pictures in a
//!   taller session decode exactly.
//! - The std structures a parameters object is created from stay alive
//!   as long as the decoder uses that object (the decoders keep their
//!   owners next to the session): Vulkan says the implementation copies
//!   them at creation, but with NVIDIA's driver 620 AV1 decoding reads
//!   what the sequence header points to (its colour configuration and
//!   timing info) later, at decode time. With the owner dropped
//!   right after `vkCreateVideoSessionParametersKHR`, an 8-bit 256×144
//!   libaom screen-content stream decoded after a series of H.264 and
//!   H.265 sessions gave, in 4 to 10 of every 60 decodes, frames whose
//!   luma was exact and whose chroma was off by small amounts (mostly ±1)
//!   over the whole picture (as if the colour configuration, read from
//!   freed memory, were sometimes wrong), starting
//!   at a random frame and carried on to the frames that reference it;
//!   with the owner kept, every decode is exact (test `decode_av1`'s
//!   `screen_content_after_other_sessions`). Zeroing the DPB or session
//!   memory, or waiting for every decode, does not change it. H.264 and
//!   H.265 keep theirs the same way, as a precaution.
//! - The blocking waits of the session (a ring entry's previous decode,
//!   [`DecodeSession::wait_idle`]) and of `OutputPicture::read_back` are
//!   bounded at ten seconds and fail with `VK_TIMEOUT`.

mod params;

use std::sync::Arc;
use std::time::Duration;

use ash::vk::native::{
    StdVideoAV1SequenceHeader, StdVideoDecodeAV1PictureInfo, StdVideoDecodeAV1ReferenceInfo,
    StdVideoDecodeH264PictureInfo, StdVideoDecodeH264ReferenceInfo, StdVideoDecodeH265PictureInfo,
    StdVideoDecodeH265ReferenceInfo, StdVideoH264PictureParameterSet,
    StdVideoH264SequenceParameterSet, StdVideoH265PictureParameterSet,
    StdVideoH265SequenceParameterSet, StdVideoH265VideoParameterSet,
};
use hyperwm_vulkan::{ash, vk};

use crate::decode::device::caps::{self, ProfileDesc};
use crate::decode::device::profile_name;
use crate::decode::picture::{
    self, Acquired, GPU_WAIT, HostBuffer, ImageSpec, PictureEntry, Pool, SemaphorePoint, Timelines,
};
use crate::decode::{OutputPicture, VideoDevice};
use crate::error::DecodeError;
use crate::types::{Codec, Std};

/// What a session is created for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SessionConfig {
    /// The codec.
    pub codec: Codec,
    /// The profile ([`crate::types::StreamFormat::profile`]).
    pub profile: u8,
    /// 8 or 10.
    pub bit_depth: u8,
    /// The largest coded size the session decodes (the DPB and output
    /// images are this size, aligned to the capabilities'
    /// `pictureAccessGranularity`; a size that would equal the profile's
    /// minimum is one granularity step larger, module docs).
    pub max_coded_extent: (u32, u32),
    /// DPB slots (at most the profile's `max_dpb_slots`).
    pub dpb_slots: u32,
    /// Active references per picture (at most `max_active_references`).
    pub max_active_references: u32,
    /// Output pictures in the pool: what the codec holds for reordering
    /// plus what the consumer may hold ([`crate::decode::DecoderConfig::extra_pictures`]).
    pub output_pictures: u32,
    /// AV1: create the session with film grain application (needs the
    /// profile's `film_grain` and distinct output).
    pub film_grain: bool,
}

/// The parameter sets a session decodes with; every set the stream has
/// defined so far (ids may repeat across calls).
#[derive(Debug)]
pub enum SessionParameters<'a> {
    /// H.264.
    H264 {
        /// Every SPS.
        sps: &'a [Std<'a, StdVideoH264SequenceParameterSet>],
        /// Every PPS.
        pps: &'a [Std<'a, StdVideoH264PictureParameterSet>],
    },
    /// H.265.
    H265 {
        /// Every VPS.
        vps: &'a [Std<'a, StdVideoH265VideoParameterSet>],
        /// Every SPS.
        sps: &'a [Std<'a, StdVideoH265SequenceParameterSet>],
        /// Every PPS.
        pps: &'a [Std<'a, StdVideoH265PictureParameterSet>],
    },
    /// AV1: the sequence header.
    Av1 {
        /// The sequence header.
        sequence: Std<'a, StdVideoAV1SequenceHeader>,
    },
}

/// The std reference information of a DPB slot.
#[derive(Clone, Copy, Debug)]
pub enum ReferenceInfo {
    /// H.264 (`VkVideoDecodeH264DpbSlotInfoKHR`).
    H264(StdVideoDecodeH264ReferenceInfo),
    /// H.265 (`VkVideoDecodeH265DpbSlotInfoKHR`).
    H265(StdVideoDecodeH265ReferenceInfo),
    /// AV1 (`VkVideoDecodeAV1DpbSlotInfoKHR`).
    Av1(StdVideoDecodeAV1ReferenceInfo),
}

/// The codec-specific part of a decode.
#[derive(Debug)]
pub enum CodecPicture<'a> {
    /// `VkVideoDecodeH264PictureInfoKHR`.
    H264 {
        /// The picture information.
        std: StdVideoDecodeH264PictureInfo,
        /// Offset of each slice's NAL unit (its start code) in the
        /// bitstream.
        slice_offsets: &'a [u32],
    },
    /// `VkVideoDecodeH265PictureInfoKHR`.
    H265 {
        /// The picture information.
        std: StdVideoDecodeH265PictureInfo,
        /// Offset of each slice segment's NAL unit (its start code).
        slice_segment_offsets: &'a [u32],
    },
    /// `VkVideoDecodeAV1PictureInfoKHR`.
    Av1 {
        /// The picture information (from `bitstream::av1::PictureStd`).
        std: Std<'a, StdVideoDecodeAV1PictureInfo>,
        /// `referenceNameSlotIndices`: the DPB slot of LAST_FRAME ..
        /// ALTREF_FRAME, −1 when unused.
        reference_name_slots: [i32; 7],
        /// Offset of the frame header OBU in the bitstream.
        frame_header_offset: u32,
        /// Offset of each tile's data.
        tile_offsets: &'a [u32],
        /// Size of each tile's data.
        tile_sizes: &'a [u32],
    },
}

/// One decode.
#[derive(Debug)]
pub struct DecodePicture<'a> {
    /// The coded data: H.264/H.265 NAL units each with a 3-byte start code
    /// (Annex B), AV1 OBUs as in the temporal unit.
    pub bitstream: &'a [u8],
    /// The codec part.
    pub codec: CodecPicture<'a>,
    /// This picture's coded size (at most the session's).
    pub coded_extent: (u32, u32),
    /// The slot the reconstructed picture goes to.
    pub setup_slot: u32,
    /// The std reference information of the setup slot.
    pub setup_info: ReferenceInfo,
    /// The slot stays active as a reference after this decode.
    pub reference: bool,
    /// The active slots this picture references, with their information.
    pub references: &'a [(u32, ReferenceInfo)],
    /// The picture is (or may later be) shown: an output picture is
    /// returned.
    pub output: bool,
    /// The visible rectangle `(x, y, width, height)` the output picture
    /// reports.
    pub visible: (u32, u32, u32, u32),
}

/// Decodes in flight at most (command buffers, bitstream buffers, query
/// slots).
const RING: usize = 8;
/// How long `decode` waits for a free output picture.
const OUTPUT_WAIT: Duration = Duration::from_secs(1);
/// The smallest bitstream buffer.
const MIN_BITSTREAM: u64 = 64 << 10;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    /// The decode writes the output picture.
    Distinct,
    /// The decode writes the DPB picture; the graphics queue copies it.
    Coincide,
}

fn bug(what: impl std::fmt::Display) -> DecodeError {
    DecodeError::Unsupported(format!("{what} (a decoder bug)"))
}

/// The objects of a session, destroyed together.
struct Resources {
    device: ash::Device,
    video: ash::khr::video_queue::Device,
    session: vk::VideoSessionKHR,
    session_memory: Vec<vk::DeviceMemory>,
    parameters: Vec<vk::VideoSessionParametersKHR>,
    dpb_views: Vec<vk::ImageView>,
    dpb_images: Vec<vk::Image>,
    dpb_memory: Vec<vk::DeviceMemory>,
    decode_pool: vk::CommandPool,
    graphics_pool: vk::CommandPool,
    query_pool: vk::QueryPool,
    bitstreams: Vec<HostBuffer>,
    scratch: Option<PictureEntry>,
    sync: Option<Arc<Timelines>>,
}

impl Resources {
    fn new(device: &ash::Device, video: &ash::khr::video_queue::Device) -> Resources {
        Resources {
            device: device.clone(),
            video: video.clone(),
            session: vk::VideoSessionKHR::null(),
            session_memory: Vec::new(),
            parameters: Vec::new(),
            dpb_views: Vec::new(),
            dpb_images: Vec::new(),
            dpb_memory: Vec::new(),
            decode_pool: vk::CommandPool::null(),
            graphics_pool: vk::CommandPool::null(),
            query_pool: vk::QueryPool::null(),
            bitstreams: Vec::new(),
            scratch: None,
            sync: None,
        }
    }
}

impl Drop for Resources {
    fn drop(&mut self) {
        let device = &self.device;
        // SAFETY: destroyed only before any submission (creation errors) or
        // once the session's last decode and copy finished (the device's
        // deferred list waits for their points); null handles are skipped
        // or ignored by Vulkan.
        unsafe {
            for &parameters in &self.parameters {
                (self.video.fp().destroy_video_session_parameters_khr)(
                    device.handle(),
                    parameters,
                    std::ptr::null(),
                );
            }
            if self.session != vk::VideoSessionKHR::null() {
                (self.video.fp().destroy_video_session_khr)(
                    device.handle(),
                    self.session,
                    std::ptr::null(),
                );
            }
            for &memory in &self.session_memory {
                device.free_memory(memory, None);
            }
            for &view in &self.dpb_views {
                device.destroy_image_view(view, None);
            }
            for &image in &self.dpb_images {
                device.destroy_image(image, None);
            }
            for &memory in &self.dpb_memory {
                device.free_memory(memory, None);
            }
            device.destroy_command_pool(self.decode_pool, None);
            device.destroy_command_pool(self.graphics_pool, None);
            device.destroy_query_pool(self.query_pool, None);
        }
        self.bitstreams.clear();
        self.scratch = None;
    }
}

/// One in-flight decode's objects.
struct RingEntry {
    decode_cmd: vk::CommandBuffer,
    copy_cmd: vk::CommandBuffer,
    bitstream: Option<HostBuffer>,
    /// The decode timeline's value of its last decode (0: none yet).
    decode_value: u64,
    /// The graphics timeline's value of its last copy (0: none).
    copy_value: u64,
    /// Its query slot holds a result not read yet.
    query_pending: bool,
    /// The setup slot of its last decode (for warnings).
    setup_slot: u32,
}

/// The codec's DPB slot information chained to a reference slot.
enum SlotStd<'a> {
    H264(vk::VideoDecodeH264DpbSlotInfoKHR<'a>),
    H265(vk::VideoDecodeH265DpbSlotInfoKHR<'a>),
    Av1(vk::VideoDecodeAV1DpbSlotInfoKHR<'a>),
}

impl<'a> SlotStd<'a> {
    fn new(info: &'a ReferenceInfo) -> SlotStd<'a> {
        match info {
            ReferenceInfo::H264(std) => {
                SlotStd::H264(vk::VideoDecodeH264DpbSlotInfoKHR::default().std_reference_info(std))
            }
            ReferenceInfo::H265(std) => {
                SlotStd::H265(vk::VideoDecodeH265DpbSlotInfoKHR::default().std_reference_info(std))
            }
            ReferenceInfo::Av1(std) => {
                SlotStd::Av1(vk::VideoDecodeAV1DpbSlotInfoKHR::default().std_reference_info(std))
            }
        }
    }

    fn codec(&self) -> Codec {
        match self {
            SlotStd::H264(_) => Codec::H264,
            SlotStd::H265(_) => Codec::H265,
            SlotStd::Av1(_) => Codec::Av1,
        }
    }

    fn chain<'b>(
        &'b mut self,
        slot: vk::VideoReferenceSlotInfoKHR<'b>,
    ) -> vk::VideoReferenceSlotInfoKHR<'b>
    where
        'a: 'b,
    {
        match self {
            SlotStd::H264(s) => slot.push_next(s),
            SlotStd::H265(s) => slot.push_next(s),
            SlotStd::Av1(s) => slot.push_next(s),
        }
    }
}

/// The codec's picture information chained to the decode.
enum PictureStd<'a> {
    H264(vk::VideoDecodeH264PictureInfoKHR<'a>),
    H265(vk::VideoDecodeH265PictureInfoKHR<'a>),
    Av1(vk::VideoDecodeAV1PictureInfoKHR<'a>),
}

impl<'a> PictureStd<'a> {
    fn new(codec: &'a CodecPicture<'a>) -> PictureStd<'a> {
        match codec {
            CodecPicture::H264 { std, slice_offsets } => PictureStd::H264(
                vk::VideoDecodeH264PictureInfoKHR::default()
                    .std_picture_info(std)
                    .slice_offsets(slice_offsets),
            ),
            CodecPicture::H265 {
                std,
                slice_segment_offsets,
            } => PictureStd::H265(
                vk::VideoDecodeH265PictureInfoKHR::default()
                    .std_picture_info(std)
                    .slice_segment_offsets(slice_segment_offsets),
            ),
            CodecPicture::Av1 {
                std,
                reference_name_slots,
                frame_header_offset,
                tile_offsets,
                tile_sizes,
            } => PictureStd::Av1(
                vk::VideoDecodeAV1PictureInfoKHR::default()
                    .std_picture_info(std.get())
                    .reference_name_slot_indices(*reference_name_slots)
                    .frame_header_offset(*frame_header_offset)
                    .tile_offsets(tile_offsets)
                    .tile_sizes(tile_sizes),
            ),
        }
    }

    fn chain<'b>(&'b mut self, info: vk::VideoDecodeInfoKHR<'b>) -> vk::VideoDecodeInfoKHR<'b>
    where
        'a: 'b,
    {
        match self {
            PictureStd::H264(p) => info.push_next(p),
            PictureStd::H265(p) => info.push_next(p),
            PictureStd::Av1(p) => info.push_next(p),
        }
    }
}

fn codec_of_picture(codec: &CodecPicture<'_>) -> Codec {
    match codec {
        CodecPicture::H264 { .. } => Codec::H264,
        CodecPicture::H265 { .. } => Codec::H265,
        CodecPicture::Av1 { .. } => Codec::Av1,
    }
}

fn layer_range(layer: u32) -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: layer,
        layer_count: 1,
    }
}

fn extent2d((width, height): (u32, u32)) -> vk::Extent2D {
    vk::Extent2D { width, height }
}

/// The session's (and its pictures') size for pictures up to `coded`:
/// aligned to the picture access granularity, at least the minimum, and
/// one granularity step above the minimum where it would equal it (the
/// NVIDIA driver 620 refuses every picture of a session whose height is
/// exactly the minimum it reports: `vkEndCommandBuffer` fails with
/// `VK_ERROR_INVALID_VIDEO_STD_PARAMETERS_KHR`; a taller session decodes
/// the same pictures exactly). Never above the maximum when the request
/// fits.
fn session_extent(
    (w, h): (u32, u32),
    granularity: vk::Extent2D,
    min: vk::Extent2D,
    max: vk::Extent2D,
) -> vk::Extent2D {
    let fit = |value: u32, step: u32, min: u32, max: u32| {
        let step = step.max(1);
        let aligned = value.next_multiple_of(step).max(min);
        if aligned <= min && min + step <= max {
            min + step
        } else {
            aligned
        }
    };
    vk::Extent2D {
        width: fit(w, granularity.width, min.width, max.width),
        height: fit(h, granularity.height, min.height, max.height),
    }
}

/// A video session with its DPB, output pool and bitstream buffers.
/// `Send`; used by one decoder on the decoding thread.
pub struct DecodeSession {
    config: SessionConfig,
    device: VideoDevice,
    desc: ProfileDesc,
    mode: Mode,
    /// The DPB and output pictures' size.
    extent: vk::Extent2D,
    size_alignment: u64,
    output_format: vk::Format,
    output_tiling: vk::ImageTiling,
    families: [u32; 2],
    res: Resources,
    ring: Vec<RingEntry>,
    next_ring: usize,
    parameters: vk::VideoSessionParametersKHR,
    /// The decode value of the last submission using `parameters`.
    parameters_used: u64,
    /// Replaced parameters and the decode value of their last use.
    retired: Vec<(vk::VideoSessionParametersKHR, u64)>,
    dpb_layered: bool,
    slot_layouts: Vec<vk::ImageLayout>,
    slot_extents: Vec<vk::Extent2D>,
    active: Vec<bool>,
    pool: Arc<Pool>,
    decode_timeline: vk::Semaphore,
    decode_value: u64,
    graphics_timeline: vk::Semaphore,
    graphics_value: u64,
    needs_reset: bool,
}

impl Drop for DecodeSession {
    fn drop(&mut self) {
        let empty = Resources::new(&self.res.device, &self.res.video);
        let mut res = std::mem::replace(&mut self.res, empty);
        res.parameters.push(self.parameters);
        res.parameters
            .extend(self.retired.drain(..).map(|(parameters, _)| parameters));
        res.bitstreams
            .extend(self.ring.iter_mut().filter_map(|e| e.bitstream.take()));
        let waits = vec![
            SemaphorePoint {
                semaphore: self.decode_timeline,
                value: self.decode_value,
            },
            SemaphorePoint {
                semaphore: self.graphics_timeline,
                value: self.graphics_value,
            },
        ];
        for entry in self.pool.close() {
            picture::retire(&self.device, entry);
        }
        self.device.defer_destroy(waits, Box::new(res));
    }
}

impl DecodeSession {
    /// Creates the session (module docs). [`DecodeError::Unsupported`] when
    /// the device lacks the profile or the sizes.
    pub fn new(device: &VideoDevice, config: &SessionConfig) -> Result<DecodeSession, DecodeError> {
        let (Some(decode_queue), Some(video), Some(instance_fns)) = (
            device.decode_queue(),
            device.video_queue_fns(),
            device.video_instance_fns(),
        ) else {
            return Err(DecodeError::NoVideoDecode);
        };
        let codec = config.codec;
        let unsupported_profile = || {
            DecodeError::Unsupported(format!(
                "the graphics hardware cannot decode {codec} {} at {} bits",
                profile_name(codec, config.profile),
                config.bit_depth
            ))
        };
        let entry = *device
            .capabilities()
            .find(codec, config.profile, config.bit_depth)
            .ok_or_else(unsupported_profile)?;
        if config.film_grain && !(entry.film_grain && entry.distinct) {
            return Err(DecodeError::Unsupported(
                "the graphics hardware cannot apply AV1 film grain".to_owned(),
            ));
        }
        let desc = ProfileDesc {
            codec,
            profile: config.profile,
            bit_depth: config.bit_depth,
            film_grain: config.film_grain,
        };
        let pd = device.physical_device();
        let caps = caps::profile_caps(instance_fns, pd, desc).ok_or_else(unsupported_profile)?;
        let mode = if caps
            .decode_flags
            .contains(vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_DISTINCT)
        {
            Mode::Distinct
        } else if caps
            .decode_flags
            .contains(vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_COINCIDE)
        {
            Mode::Coincide
        } else {
            return Err(unsupported_profile());
        };

        let (w, h) = config.max_coded_extent;
        if w == 0 || h == 0 {
            return Err(bug("a session for an empty picture size"));
        }
        let extent = session_extent(
            (w, h),
            caps.granularity,
            caps.min_coded_extent,
            caps.max_coded_extent,
        );
        if w > caps.max_coded_extent.width
            || h > caps.max_coded_extent.height
            || extent.width > caps.max_coded_extent.width
            || extent.height > caps.max_coded_extent.height
        {
            return Err(DecodeError::Unsupported(format!(
                "{w}×{h} is outside the graphics hardware's sizes for {codec} ({}×{} to {}×{})",
                caps.min_coded_extent.width,
                caps.min_coded_extent.height,
                caps.max_coded_extent.width,
                caps.max_coded_extent.height
            )));
        }
        if config.dpb_slots == 0 || config.dpb_slots > caps.max_dpb_slots {
            return Err(DecodeError::Unsupported(format!(
                "the graphics hardware cannot decode {codec} with {} DPB slots (at most {})",
                config.dpb_slots, caps.max_dpb_slots
            )));
        }
        if config.max_active_references > caps.max_active_references {
            return Err(DecodeError::Unsupported(format!(
                "the graphics hardware cannot decode {codec} with {} reference pictures (at most {})",
                config.max_active_references, caps.max_active_references
            )));
        }
        if config.output_pictures == 0 {
            return Err(bug("a session without output pictures"));
        }

        let (output_usage, dpb_usage) = caps::usages(caps.decode_flags);
        let target = caps::planar_format(config.bit_depth);
        let dpb = caps::video_formats(instance_fns, pd, desc, dpb_usage)
            .and_then(|formats| caps::pick_format(&formats, target))
            .ok_or_else(unsupported_profile)?;
        let (output_format, output_tiling) = match mode {
            Mode::Distinct => {
                let output = caps::video_formats(instance_fns, pd, desc, output_usage)
                    .and_then(|formats| caps::pick_format(&formats, target))
                    .ok_or_else(unsupported_profile)?;
                (output.format, output.tiling)
            }
            Mode::Coincide => (dpb.format, vk::ImageTiling::OPTIMAL),
        };
        let decode_family = decode_queue.family();
        let graphics_family = device.graphics_queue().family();
        let vk_device = device.device();
        let mut res = Resources::new(vk_device, video);

        // The session and its memory.
        let session_format = match mode {
            Mode::Distinct => output_format,
            Mode::Coincide => dpb.format,
        };
        let session = caps::with_profile(desc, |profile| {
            let info = vk::VideoSessionCreateInfoKHR::default()
                .queue_family_index(decode_family)
                .video_profile(profile)
                .picture_format(session_format)
                .max_coded_extent(extent)
                .reference_picture_format(dpb.format)
                .max_dpb_slots(config.dpb_slots)
                .max_active_reference_pictures(config.max_active_references)
                .std_header_version(&caps.std_header_version);
            let mut session = vk::VideoSessionKHR::null();
            // SAFETY: valid creation parameters checked against the
            // profile's capabilities.
            let result = unsafe {
                (video.fp().create_video_session_khr)(
                    vk_device.handle(),
                    &info,
                    std::ptr::null(),
                    &mut session,
                )
            };
            if result == vk::Result::SUCCESS {
                Ok(session)
            } else {
                Err(DecodeError::from(result))
            }
        })?;
        res.session = session;
        Self::bind_session_memory(device, video, &mut res)?;

        // The DPB.
        let dpb_layered = !caps
            .flags
            .contains(vk::VideoCapabilityFlagsKHR::SEPARATE_REFERENCE_IMAGES);
        let dpb_families: &[u32] = match mode {
            Mode::Distinct => &[decode_family],
            Mode::Coincide => &[decode_family, graphics_family],
        };
        let dpb_view_usage = match mode {
            Mode::Distinct => vk::ImageUsageFlags::VIDEO_DECODE_DPB_KHR,
            Mode::Coincide => {
                vk::ImageUsageFlags::VIDEO_DECODE_DPB_KHR
                    | vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR
            }
        };
        let (images, layers) = if dpb_layered {
            (1, config.dpb_slots)
        } else {
            (config.dpb_slots, 1)
        };
        for _ in 0..images {
            let (image, memory) = picture::create_image(
                device,
                &ImageSpec {
                    format: dpb.format,
                    extent,
                    layers,
                    usage: dpb_usage,
                    tiling: dpb.tiling,
                    families: dpb_families,
                    profile: Some(desc),
                },
            )?;
            res.dpb_images.push(image);
            res.dpb_memory.push(memory);
            let view = picture::create_view(device, image, dpb.format, layers, dpb_view_usage)?;
            res.dpb_views.push(view);
        }

        // Command buffers.
        let pool_info = vk::CommandPoolCreateInfo::default()
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER)
            .queue_family_index(decode_family);
        // SAFETY: valid creation parameters.
        res.decode_pool = unsafe { vk_device.create_command_pool(&pool_info, None)? };
        let alloc = vk::CommandBufferAllocateInfo::default()
            .command_pool(res.decode_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(RING as u32);
        // SAFETY: the pool was just created.
        let decode_cmds = unsafe { vk_device.allocate_command_buffers(&alloc)? };
        let copy_cmds = if mode == Mode::Coincide {
            let pool_info = vk::CommandPoolCreateInfo::default()
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER)
                .queue_family_index(graphics_family);
            // SAFETY: valid creation parameters.
            res.graphics_pool = unsafe { vk_device.create_command_pool(&pool_info, None)? };
            let alloc = vk::CommandBufferAllocateInfo::default()
                .command_pool(res.graphics_pool)
                .level(vk::CommandBufferLevel::PRIMARY)
                .command_buffer_count(RING as u32);
            // SAFETY: the pool was just created.
            unsafe { vk_device.allocate_command_buffers(&alloc)? }
        } else {
            vec![vk::CommandBuffer::null(); RING]
        };
        let ring = decode_cmds
            .into_iter()
            .zip(copy_cmds)
            .map(|(decode_cmd, copy_cmd)| RingEntry {
                decode_cmd,
                copy_cmd,
                bitstream: None,
                decode_value: 0,
                copy_value: 0,
                query_pending: false,
                setup_slot: 0,
            })
            .collect();

        // Result status queries.
        if device
            .decode_family_info()
            .is_some_and(|family| family.result_status)
        {
            res.query_pool = caps::with_profile(desc, |profile| {
                let mut profile = *profile;
                let info = vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::RESULT_STATUS_ONLY_KHR)
                    .query_count(RING as u32)
                    .push_next(&mut profile);
                // SAFETY: valid creation parameters; the profile chain
                // lives for the call.
                unsafe { vk_device.create_query_pool(&info, None) }
            })?;
        }

        // Timelines.
        let decode_timeline = device.create_timeline(0)?;
        let graphics_timeline = match device.create_timeline(0) {
            Ok(s) => s,
            Err(e) => {
                // SAFETY: unused.
                unsafe { vk_device.destroy_semaphore(decode_timeline, None) };
                return Err(e);
            }
        };
        let sync = Arc::new(Timelines::new(
            vk_device,
            vec![decode_timeline, graphics_timeline],
        ));
        res.sync = Some(sync);

        log::debug!(
            "video session: {codec} {} {}-bit {}×{} ({mode:?}), {} DPB slots{}, {} output pictures",
            profile_name(codec, config.profile),
            config.bit_depth,
            extent.width,
            extent.height,
            config.dpb_slots,
            if dpb_layered { " (layers)" } else { "" },
            config.output_pictures
        );
        let slots = config.dpb_slots as usize;
        Ok(DecodeSession {
            config: *config,
            device: device.clone(),
            desc,
            mode,
            extent,
            size_alignment: caps
                .bitstream_size_alignment
                .max(caps.bitstream_offset_alignment),
            output_format,
            output_tiling,
            families: [decode_family, graphics_family],
            res,
            ring,
            next_ring: 0,
            parameters: vk::VideoSessionParametersKHR::null(),
            parameters_used: 0,
            retired: Vec::new(),
            dpb_layered,
            slot_layouts: vec![vk::ImageLayout::UNDEFINED; slots],
            slot_extents: vec![extent; slots],
            active: vec![false; slots],
            pool: Pool::new(config.output_pictures),
            decode_timeline,
            decode_value: 0,
            graphics_timeline,
            graphics_value: 0,
            needs_reset: true,
        })
    }

    fn bind_session_memory(
        device: &VideoDevice,
        video: &ash::khr::video_queue::Device,
        res: &mut Resources,
    ) -> Result<(), DecodeError> {
        let vk_device = device.device();
        let mut count = 0u32;
        // SAFETY: a null array asks for the count.
        let result = unsafe {
            (video.fp().get_video_session_memory_requirements_khr)(
                vk_device.handle(),
                res.session,
                &mut count,
                std::ptr::null_mut(),
            )
        };
        if result != vk::Result::SUCCESS {
            return Err(result.into());
        }
        let mut requirements =
            vec![vk::VideoSessionMemoryRequirementsKHR::default(); count as usize];
        // SAFETY: room for `count` entries.
        let result = unsafe {
            (video.fp().get_video_session_memory_requirements_khr)(
                vk_device.handle(),
                res.session,
                &mut count,
                requirements.as_mut_ptr(),
            )
        };
        if result != vk::Result::SUCCESS {
            return Err(result.into());
        }
        requirements.truncate(count as usize);
        let mut binds = Vec::with_capacity(requirements.len());
        for requirement in &requirements {
            let memory = device.allocate(
                requirement.memory_requirements,
                vk::MemoryPropertyFlags::DEVICE_LOCAL,
                vk::MemoryPropertyFlags::empty(),
                None,
            )?;
            res.session_memory.push(memory);
            binds.push(
                vk::BindVideoSessionMemoryInfoKHR::default()
                    .memory_bind_index(requirement.memory_bind_index)
                    .memory(memory)
                    .memory_offset(0)
                    .memory_size(requirement.memory_requirements.size),
            );
        }
        if binds.is_empty() {
            return Ok(());
        }
        // SAFETY: each memory was allocated for its bind index's
        // requirements.
        let result = unsafe {
            (video.fp().bind_video_session_memory_khr)(
                vk_device.handle(),
                res.session,
                binds.len() as u32,
                binds.as_ptr(),
            )
        };
        if result != vk::Result::SUCCESS {
            return Err(result.into());
        }
        Ok(())
    }

    /// What it was created for.
    pub fn config(&self) -> &SessionConfig {
        &self.config
    }

    /// The device.
    pub fn device(&self) -> &VideoDevice {
        &self.device
    }

    /// Replaces the session parameters (module docs); the codec must match.
    pub fn set_parameters(
        &mut self,
        parameters: &SessionParameters<'_>,
    ) -> Result<(), DecodeError> {
        let codec = params::codec_of(parameters);
        if codec != self.config.codec {
            return Err(bug(format!(
                "{codec} parameters for a {} session",
                self.config.codec
            )));
        }
        let new = params::create(
            &self.res.device,
            &self.res.video,
            self.res.session,
            parameters,
        )
        .inspect_err(|e| log::debug!("creating {codec} session parameters: {e}"))?;
        if self.parameters != vk::VideoSessionParametersKHR::null() {
            self.retired.push((self.parameters, self.parameters_used));
        }
        self.parameters = new;
        self.parameters_used = 0;
        self.poll();
        Ok(())
    }

    /// Whether `slot` holds an active reference picture (decoded with
    /// `reference` and not reset since).
    pub(crate) fn is_active(&self, slot: u32) -> bool {
        self.active.get(slot as usize).copied().unwrap_or(false)
    }

    fn check_picture(&self, picture: &DecodePicture<'_>) -> Result<(), DecodeError> {
        let codec = codec_of_picture(&picture.codec);
        if codec != self.config.codec {
            return Err(bug(format!(
                "a {codec} picture for a {} session",
                self.config.codec
            )));
        }
        if self.parameters == vk::VideoSessionParametersKHR::null() {
            return Err(bug("a decode before the session parameters were set"));
        }
        let slots = self.config.dpb_slots;
        if picture.setup_slot >= slots {
            return Err(bug(format!("setup slot {} of {slots}", picture.setup_slot)));
        }
        if SlotStd::new(&picture.setup_info).codec() != codec {
            return Err(bug("setup reference information of another codec"));
        }
        if picture.references.len() > self.config.max_active_references as usize {
            return Err(bug(format!(
                "{} references, at most {}",
                picture.references.len(),
                self.config.max_active_references
            )));
        }
        for (i, (slot, info)) in picture.references.iter().enumerate() {
            if *slot >= slots || !self.is_active(*slot) {
                return Err(bug(format!("a reference to inactive DPB slot {slot}")));
            }
            if *slot == picture.setup_slot {
                return Err(bug(format!("DPB slot {slot} is both reference and setup")));
            }
            if picture.references[..i].iter().any(|(s, _)| s == slot) {
                return Err(bug(format!("DPB slot {slot} referenced twice")));
            }
            if SlotStd::new(info).codec() != codec {
                return Err(bug("reference information of another codec"));
            }
        }
        let (w, h) = picture.coded_extent;
        if w == 0 || h == 0 || w > self.extent.width || h > self.extent.height {
            return Err(bug(format!(
                "a {w}×{h} picture in a {}×{} session",
                self.extent.width, self.extent.height
            )));
        }
        Ok(())
    }

    /// The decode timeline's current value.
    fn completed(&self) -> u64 {
        // SAFETY: the session's own timeline.
        unsafe {
            self.device
                .device()
                .get_semaphore_counter_value(self.decode_timeline)
        }
        .unwrap_or(self.decode_value)
    }

    /// Reads finished result statuses and destroys parameters nothing uses
    /// any more, without blocking.
    fn poll(&mut self) {
        let completed = self.completed();
        for index in 0..self.ring.len() {
            if self.ring[index].query_pending && self.ring[index].decode_value <= completed {
                self.read_query(index);
            }
        }
        let video = &self.res.video;
        let device = &self.res.device;
        self.retired.retain(|&(parameters, used)| {
            if used > completed {
                return true;
            }
            // SAFETY: no submission that uses them is pending.
            unsafe {
                (video.fp().destroy_video_session_parameters_khr)(
                    device.handle(),
                    parameters,
                    std::ptr::null(),
                );
            }
            false
        });
    }

    fn read_query(&mut self, index: usize) {
        let entry = &mut self.ring[index];
        if !entry.query_pending {
            return;
        }
        entry.query_pending = false;
        let mut status = [0i32; 1];
        // SAFETY: the query was written by a finished submission.
        let result = unsafe {
            self.res.device.get_query_pool_results(
                self.res.query_pool,
                index as u32,
                &mut status,
                vk::QueryResultFlags::WITH_STATUS_KHR,
            )
        };
        match result {
            Ok(()) if status[0] < 0 => log::warn!(
                "{} decode into DPB slot {} failed (result status {})",
                self.config.codec,
                entry.setup_slot,
                status[0]
            ),
            Ok(()) => {}
            Err(e) => log::debug!("reading a decode's result status: {e}"),
        }
    }

    /// Waits until ring entry `index` may be reused.
    fn wait_ring(&mut self, index: usize) -> Result<(), DecodeError> {
        let (decode_value, copy_value) =
            (self.ring[index].decode_value, self.ring[index].copy_value);
        if decode_value > 0
            && !self
                .device
                .wait_semaphore(self.decode_timeline, decode_value, Some(GPU_WAIT))?
        {
            return Err(vk::Result::TIMEOUT.into());
        }
        if copy_value > 0
            && !self
                .device
                .wait_semaphore(self.graphics_timeline, copy_value, Some(GPU_WAIT))?
        {
            return Err(vk::Result::TIMEOUT.into());
        }
        self.read_query(index);
        Ok(())
    }

    /// An output picture to decode or copy into (waits up to a second).
    fn acquire_output(&mut self) -> Result<PictureEntry, DecodeError> {
        match self.pool.acquire(OUTPUT_WAIT) {
            Some(Acquired::Entry(entry)) => Ok(entry),
            Some(Acquired::Create) => match self.create_output() {
                Ok(entry) => Ok(entry),
                Err(e) => {
                    self.pool.creation_failed();
                    Err(e)
                }
            },
            None => Err(DecodeError::Stalled),
        }
    }

    fn create_output(&self) -> Result<PictureEntry, DecodeError> {
        let (usage, profile, view) = match self.mode {
            Mode::Distinct => (
                vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR
                    | vk::ImageUsageFlags::SAMPLED
                    | vk::ImageUsageFlags::TRANSFER_SRC,
                Some(self.desc),
                Some(vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR),
            ),
            Mode::Coincide => (
                vk::ImageUsageFlags::SAMPLED
                    | vk::ImageUsageFlags::TRANSFER_SRC
                    | vk::ImageUsageFlags::TRANSFER_DST,
                None,
                None,
            ),
        };
        picture::create_entry(
            &self.device,
            &ImageSpec {
                format: self.output_format,
                extent: self.extent,
                layers: 1,
                usage,
                tiling: self.output_tiling,
                families: &self.families,
                profile,
            },
            self.config.bit_depth,
            view,
            self.res.sync.clone(),
        )
    }

    /// Copies `data` into ring entry `index`'s bitstream buffer (grown when
    /// needed, padding zeroed); returns the aligned range.
    fn upload_bitstream(&mut self, index: usize, data: &[u8]) -> Result<u64, DecodeError> {
        let alignment = self.size_alignment.max(1);
        let range = (data.len() as u64).max(1).next_multiple_of(alignment);
        let entry = &mut self.ring[index];
        if entry.bitstream.as_ref().is_none_or(|b| b.size < range) {
            let size = range
                .max(MIN_BITSTREAM)
                .next_power_of_two()
                .next_multiple_of(alignment);
            entry.bitstream = None;
            entry.bitstream = Some(HostBuffer::new(
                &self.device,
                size,
                vk::BufferUsageFlags::VIDEO_DECODE_SRC_KHR,
                Some(self.desc),
                false,
            )?);
        }
        let buffer = entry
            .bitstream
            .as_mut()
            .expect("the bitstream buffer was just created");
        let bytes = buffer.bytes_mut();
        bytes[..data.len()].copy_from_slice(data);
        bytes[data.len()..range as usize].fill(0);
        Ok(range)
    }

    /// The picture resource of DPB slot `slot` with `extent`.
    fn slot_resource(
        &self,
        slot: u32,
        extent: vk::Extent2D,
    ) -> vk::VideoPictureResourceInfoKHR<'static> {
        let (view, layer) = if self.dpb_layered {
            (self.res.dpb_views[0], slot)
        } else {
            (self.res.dpb_views[slot as usize], 0)
        };
        vk::VideoPictureResourceInfoKHR::default()
            .coded_offset(vk::Offset2D::default())
            .coded_extent(extent)
            .base_array_layer(layer)
            .image_view_binding(view)
    }

    /// The image and layer of DPB slot `slot`.
    fn slot_image(&self, slot: u32) -> (vk::Image, u32) {
        if self.dpb_layered {
            (self.res.dpb_images[0], slot)
        } else {
            (self.res.dpb_images[slot as usize], 0)
        }
    }

    /// Decodes one picture; returns its output picture when
    /// [`DecodePicture::output`]. Waits up to one second for a free output
    /// picture ([`DecodeError::Stalled`] after that). Parameters must have
    /// been set.
    pub fn decode(
        &mut self,
        picture: &DecodePicture<'_>,
    ) -> Result<Option<OutputPicture>, DecodeError> {
        self.device.collect_garbage();
        self.poll();
        self.check_picture(picture)?;
        let index = self.next_ring;
        self.next_ring = (index + 1) % RING;
        self.wait_ring(index)?;

        // The picture written by the decode (distinct) or the copy.
        let target = if picture.output {
            Some(self.acquire_output()?)
        } else {
            None
        };
        if self.mode == Mode::Distinct && target.is_none() && self.res.scratch.is_none() {
            self.res.scratch = Some(self.create_output()?);
        }
        let range = match self.upload_bitstream(index, picture.bitstream) {
            Ok(range) => range,
            Err(e) => {
                if let Some(entry) = target {
                    drop(OutputPicture::from_entry(
                        &self.device,
                        entry,
                        Some(self.pool.clone()),
                    ));
                }
                return Err(e);
            }
        };
        let releases = target
            .as_ref()
            .map(PictureEntry::take_releases)
            .unwrap_or_default();
        let coded = extent2d(picture.coded_extent);
        let decode_value = self.decode_value + 1;

        let result = self.record_and_submit_decode(
            index,
            picture,
            target.as_ref(),
            range,
            &releases,
            decode_value,
        );
        if let Err(e) = result {
            if let Some(entry) = target {
                drop(OutputPicture::from_entry(
                    &self.device,
                    entry,
                    Some(self.pool.clone()),
                ));
            }
            return Err(e);
        }
        self.decode_value = decode_value;
        self.parameters_used = decode_value;
        self.needs_reset = false;
        let slot = picture.setup_slot as usize;
        self.active[slot] = picture.reference;
        self.slot_extents[slot] = coded;
        self.slot_layouts[slot] = vk::ImageLayout::VIDEO_DECODE_DPB_KHR;
        let ring = &mut self.ring[index];
        ring.decode_value = decode_value;
        ring.copy_value = 0;
        ring.query_pending = self.res.query_pool != vk::QueryPool::null();
        ring.setup_slot = picture.setup_slot;

        let (x, y, w, h) = picture.visible;
        let visible = vk::Rect2D {
            offset: vk::Offset2D {
                x: x as i32,
                y: y as i32,
            },
            extent: vk::Extent2D {
                width: w,
                height: h,
            },
        };
        let Some(entry) = target else {
            return Ok(None);
        };
        match self.mode {
            Mode::Distinct => {
                entry.set_written(
                    SemaphorePoint {
                        semaphore: self.decode_timeline,
                        value: decode_value,
                    },
                    vk::ImageLayout::VIDEO_DECODE_DST_KHR,
                    visible,
                );
            }
            Mode::Coincide => {
                let copy_value = self.graphics_value + 1;
                if let Err(e) = self.record_and_submit_copy(
                    index,
                    picture,
                    &entry,
                    &releases,
                    decode_value,
                    copy_value,
                ) {
                    drop(OutputPicture::from_entry(
                        &self.device,
                        entry,
                        Some(self.pool.clone()),
                    ));
                    return Err(e);
                }
                self.graphics_value = copy_value;
                self.ring[index].copy_value = copy_value;
                entry.set_written(
                    SemaphorePoint {
                        semaphore: self.graphics_timeline,
                        value: copy_value,
                    },
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    visible,
                );
            }
        }
        Ok(Some(OutputPicture::from_entry(
            &self.device,
            entry,
            Some(self.pool.clone()),
        )))
    }

    fn record_and_submit_decode(
        &self,
        index: usize,
        picture: &DecodePicture<'_>,
        target: Option<&PictureEntry>,
        range: u64,
        releases: &[SemaphorePoint],
        decode_value: u64,
    ) -> Result<(), DecodeError> {
        let device = &self.res.device;
        let video = &self.res.video;
        let decode_fns = self
            .device
            .video_decode_fns()
            .ok_or(DecodeError::NoVideoDecode)?;
        let queue = self
            .device
            .decode_queue()
            .ok_or(DecodeError::NoVideoDecode)?;
        let ring = &self.ring[index];
        let cmd = ring.decode_cmd;
        let bitstream = ring
            .bitstream
            .as_ref()
            .map(|b| b.buffer)
            .ok_or_else(|| bug("no bitstream buffer"))?;
        let coded = extent2d(picture.coded_extent);

        // Barriers: earlier decodes of this queue before this one; the
        // setup slot into the DPB layout on its first use; a distinct
        // output picture's contents discarded.
        let memory = [vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::VIDEO_DECODE_KHR)
            .src_access_mask(vk::AccessFlags2::VIDEO_DECODE_WRITE_KHR)
            .dst_stage_mask(vk::PipelineStageFlags2::VIDEO_DECODE_KHR)
            .dst_access_mask(
                vk::AccessFlags2::VIDEO_DECODE_READ_KHR | vk::AccessFlags2::VIDEO_DECODE_WRITE_KHR,
            )];
        let mut images: Vec<vk::ImageMemoryBarrier2<'_>> = Vec::new();
        let video_access =
            vk::AccessFlags2::VIDEO_DECODE_READ_KHR | vk::AccessFlags2::VIDEO_DECODE_WRITE_KHR;
        if self.slot_layouts[picture.setup_slot as usize] == vk::ImageLayout::UNDEFINED {
            let (image, layer) = self.slot_image(picture.setup_slot);
            images.push(
                picture::picture_barrier(
                    image,
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::VIDEO_DECODE_DPB_KHR,
                    vk::PipelineStageFlags2::VIDEO_DECODE_KHR,
                    video_access,
                )
                .subresource_range(layer_range(layer)),
            );
        }
        let dst_entry = match self.mode {
            Mode::Distinct => target.or(self.res.scratch.as_ref()),
            Mode::Coincide => None,
        };
        if let Some(entry) = dst_entry {
            images.push(picture::picture_barrier(
                entry.image.image,
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::VIDEO_DECODE_DST_KHR,
                vk::PipelineStageFlags2::VIDEO_DECODE_KHR,
                video_access,
            ));
        }

        // Slots.
        let mut reference_std: Vec<SlotStd<'_>> = picture
            .references
            .iter()
            .map(|(_, info)| SlotStd::new(info))
            .collect();
        let reference_resources: Vec<vk::VideoPictureResourceInfoKHR<'_>> = picture
            .references
            .iter()
            .map(|(slot, _)| self.slot_resource(*slot, self.slot_extents[*slot as usize]))
            .collect();
        let reference_slots: Vec<vk::VideoReferenceSlotInfoKHR<'_>> = reference_std
            .iter_mut()
            .zip(&reference_resources)
            .zip(picture.references)
            .map(|((std, resource), (slot, _))| {
                std.chain(
                    vk::VideoReferenceSlotInfoKHR::default()
                        .slot_index(*slot as i32)
                        .picture_resource(resource),
                )
            })
            .collect();
        let setup_resource = self.slot_resource(picture.setup_slot, coded);
        let mut setup_std = SlotStd::new(&picture.setup_info);
        let setup_slot = setup_std.chain(
            vk::VideoReferenceSlotInfoKHR::default()
                .slot_index(picture.setup_slot as i32)
                .picture_resource(&setup_resource),
        );
        // The setup slot's resource is bound in the scope without an index
        // (the decode activates it).
        let mut begin_slots: Vec<vk::VideoReferenceSlotInfoKHR<'_>> = reference_slots.clone();
        begin_slots.push(
            vk::VideoReferenceSlotInfoKHR::default()
                .slot_index(-1)
                .picture_resource(&setup_resource),
        );
        let dst_resource = match dst_entry {
            Some(entry) => vk::VideoPictureResourceInfoKHR::default()
                .coded_offset(vk::Offset2D::default())
                .coded_extent(coded)
                .base_array_layer(0)
                .image_view_binding(entry.image.decode_view),
            None => setup_resource,
        };
        let mut picture_std = PictureStd::new(&picture.codec);
        let decode_info = picture_std.chain(
            vk::VideoDecodeInfoKHR::default()
                .src_buffer(bitstream)
                .src_buffer_offset(0)
                .src_buffer_range(range)
                .dst_picture_resource(dst_resource)
                .setup_reference_slot(&setup_slot)
                .reference_slots(&reference_slots),
        );
        let begin = vk::VideoBeginCodingInfoKHR::default()
            .video_session(self.res.session)
            .video_session_parameters(self.parameters)
            .reference_slots(&begin_slots);
        let control =
            vk::VideoCodingControlInfoKHR::default().flags(vk::VideoCodingControlFlagsKHR::RESET);
        let end = vk::VideoEndCodingInfoKHR::default();
        let query_pool = self.res.query_pool;
        let begin_cmd = vk::CommandBufferBeginInfo::default()
            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        // SAFETY: the command buffer's last submission finished (wait_ring);
        // every structure is valid for this session (check_picture) and
        // lives until the commands are recorded.
        unsafe {
            device.begin_command_buffer(cmd, &begin_cmd)?;
            if query_pool != vk::QueryPool::null() {
                device.cmd_reset_query_pool(cmd, query_pool, index as u32, 1);
            }
            device.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default()
                    .memory_barriers(&memory)
                    .image_memory_barriers(&images),
            );
            (video.fp().cmd_begin_video_coding_khr)(cmd, &begin);
            if self.needs_reset {
                (video.fp().cmd_control_video_coding_khr)(cmd, &control);
            }
            if query_pool != vk::QueryPool::null() {
                device.cmd_begin_query(
                    cmd,
                    query_pool,
                    index as u32,
                    vk::QueryControlFlags::empty(),
                );
            }
            (decode_fns.fp().cmd_decode_video_khr)(cmd, &decode_info);
            if query_pool != vk::QueryPool::null() {
                device.cmd_end_query(cmd, query_pool, index as u32);
            }
            (video.fp().cmd_end_video_coding_khr)(cmd, &end);
            device.end_command_buffer(cmd)?;
        }

        let mut waits: Vec<vk::SemaphoreSubmitInfo<'_>> = Vec::new();
        match self.mode {
            Mode::Distinct => waits.extend(releases.iter().map(|p| {
                vk::SemaphoreSubmitInfo::default()
                    .semaphore(p.semaphore)
                    .value(p.value)
                    .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            })),
            Mode::Coincide if self.graphics_value > 0 => waits.push(
                vk::SemaphoreSubmitInfo::default()
                    .semaphore(self.graphics_timeline)
                    .value(self.graphics_value)
                    .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
            ),
            Mode::Coincide => {}
        }
        let signals = [vk::SemaphoreSubmitInfo::default()
            .semaphore(self.decode_timeline)
            .value(decode_value)
            .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
        let cmds = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
        let submit = vk::SubmitInfo2::default()
            .wait_semaphore_infos(&waits)
            .command_buffer_infos(&cmds)
            .signal_semaphore_infos(&signals);
        queue.submit(&[submit], vk::Fence::null())
    }

    fn record_and_submit_copy(
        &self,
        index: usize,
        picture: &DecodePicture<'_>,
        target: &PictureEntry,
        releases: &[SemaphorePoint],
        decode_value: u64,
        copy_value: u64,
    ) -> Result<(), DecodeError> {
        let device = &self.res.device;
        let cmd = self.ring[index].copy_cmd;
        let (image, layer) = self.slot_image(picture.setup_slot);
        let coded = extent2d(picture.coded_extent);
        let to_copy = [
            vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                .src_access_mask(vk::AccessFlags2::NONE)
                .dst_stage_mask(vk::PipelineStageFlags2::COPY)
                .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)
                .old_layout(vk::ImageLayout::VIDEO_DECODE_DPB_KHR)
                .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(image)
                .subresource_range(layer_range(layer)),
            picture::picture_barrier(
                target.image.image,
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::PipelineStageFlags2::COPY,
                vk::AccessFlags2::TRANSFER_WRITE,
            ),
        ];
        let back = [vk::ImageMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COPY)
            .src_access_mask(vk::AccessFlags2::NONE)
            .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .dst_access_mask(vk::AccessFlags2::NONE)
            .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
            .new_layout(vk::ImageLayout::VIDEO_DECODE_DPB_KHR)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(image)
            .subresource_range(layer_range(layer))];
        let chroma = vk::Extent2D {
            width: coded.width.div_ceil(2).min(self.extent.width / 2),
            height: coded.height.div_ceil(2).min(self.extent.height / 2),
        };
        let region = |aspect: vk::ImageAspectFlags, extent: vk::Extent2D| vk::ImageCopy {
            src_subresource: vk::ImageSubresourceLayers {
                aspect_mask: aspect,
                mip_level: 0,
                base_array_layer: layer,
                layer_count: 1,
            },
            src_offset: vk::Offset3D::default(),
            dst_subresource: vk::ImageSubresourceLayers {
                aspect_mask: aspect,
                mip_level: 0,
                base_array_layer: 0,
                layer_count: 1,
            },
            dst_offset: vk::Offset3D::default(),
            extent: vk::Extent3D {
                width: extent.width,
                height: extent.height,
                depth: 1,
            },
        };
        let regions = [
            region(vk::ImageAspectFlags::PLANE_0, coded),
            region(vk::ImageAspectFlags::PLANE_1, chroma),
        ];
        let begin_cmd = vk::CommandBufferBeginInfo::default()
            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        // SAFETY: the command buffer's last submission finished (wait_ring);
        // both images belong to this device, the regions lie inside them.
        unsafe {
            device.begin_command_buffer(cmd, &begin_cmd)?;
            device.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().image_memory_barriers(&to_copy),
            );
            device.cmd_copy_image(
                cmd,
                image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                target.image.image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &regions,
            );
            device.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().image_memory_barriers(&back),
            );
            device.end_command_buffer(cmd)?;
        }
        let mut waits: Vec<vk::SemaphoreSubmitInfo<'_>> = vec![
            vk::SemaphoreSubmitInfo::default()
                .semaphore(self.decode_timeline)
                .value(decode_value)
                .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
        ];
        waits.extend(releases.iter().map(|p| {
            vk::SemaphoreSubmitInfo::default()
                .semaphore(p.semaphore)
                .value(p.value)
                .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        }));
        let signals = [vk::SemaphoreSubmitInfo::default()
            .semaphore(self.graphics_timeline)
            .value(copy_value)
            .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
        let cmds = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
        let submit = vk::SubmitInfo2::default()
            .wait_semaphore_infos(&waits)
            .command_buffer_infos(&cmds)
            .signal_semaphore_infos(&signals);
        self.device
            .graphics_queue()
            .submit(&[submit], vk::Fence::null())
    }

    /// Every slot becomes inactive; the next coding scope resets the
    /// session (loop, seek, a new IDR/IRAP with no output of prior
    /// pictures is the decoder's business).
    pub fn reset(&mut self) {
        self.active.fill(false);
        self.needs_reset = true;
    }

    /// Output pictures not held by anyone.
    pub fn free_outputs(&self) -> u32 {
        self.pool.free()
    }

    /// Blocks up to `timeout` until an output picture is free; whether one
    /// is.
    pub fn wait_for_output(&self, timeout: Duration) -> bool {
        self.pool.wait_free(timeout)
    }

    /// Waits until every submission of the session finished.
    ///
    /// Each wait is bounded (ten seconds); a GPU that takes longer fails
    /// with `VK_TIMEOUT`.
    pub fn wait_idle(&self) -> Result<(), DecodeError> {
        if self.decode_value > 0
            && !self.device.wait_semaphore(
                self.decode_timeline,
                self.decode_value,
                Some(GPU_WAIT),
            )?
        {
            return Err(vk::Result::TIMEOUT.into());
        }
        if self.graphics_value > 0
            && !self.device.wait_semaphore(
                self.graphics_timeline,
                self.graphics_value,
                Some(GPU_WAIT),
            )?
        {
            return Err(vk::Result::TIMEOUT.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_extents_step_over_the_minimum() {
        let granularity = vk::Extent2D {
            width: 16,
            height: 16,
        };
        let min = vk::Extent2D {
            width: 48,
            height: 64,
        };
        let max = vk::Extent2D {
            width: 8192,
            height: 8192,
        };
        let e = |w, h| {
            let e = session_extent((w, h), granularity, min, max);
            (e.width, e.height)
        };
        assert_eq!(e(256, 144), (256, 144));
        assert_eq!(e(200, 90), (208, 96));
        assert_eq!(e(128, 64), (128, 80));
        assert_eq!(e(16, 16), (64, 80));
        assert_eq!(e(8192, 8192), (8192, 8192));
        // A minimum equal to the maximum stays.
        assert_eq!(
            session_extent(
                (64, 64),
                granularity,
                min,
                vk::Extent2D {
                    width: 48,
                    height: 64
                }
            ),
            vk::Extent2D {
                width: 64,
                height: 64
            }
        );
    }

    #[test]
    fn sessions_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<DecodeSession>();
    }
}
