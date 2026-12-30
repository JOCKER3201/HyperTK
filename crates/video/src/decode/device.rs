// HyperTK, no upstream counterpart: the video device and its capabilities,
// written from the Vulkan specification (VK_KHR_video_queue,
// VK_KHR_video_decode_queue, VK_KHR_video_decode_h264/h265/av1,
// VK_KHR_video_maintenance1); Mesa's radv_video.c and anv_video.c (MIT)
// show what drivers report. Owner: video-decode-core.
//! The video device: a second logical `VkDevice` on the Vulkan context's
//! physical device, with a video decode queue and a graphics queue.
//!
//! **Why a second device.** `hyperwm_vulkan::Context` creates its device with
//! one graphics queue and without the video extensions or the sampler
//! Y′CbCr conversion feature (the compositor shares that crate and its
//! device).
//! A second device on the same physical device (created from the
//! context's instance, which it keeps alive through a `Context` clone) has
//! everything decoding needs. Only RGB frames cross between the two
//! devices, as dmabufs synchronised with sync files (the player's
//! outputs); decoded pictures never leave this device.
//!
//! **Creation** ([`VideoDevice::new`]): queue families: the first with
//! `GRAPHICS | COMPUTE` (required) and the first with
//! `VIDEO_DECODE_KHR` whose `VkQueueFamilyVideoPropertiesKHR` lists at
//! least one of the H.264, H.265, AV1 decode operations (optional); one
//! queue of each (one queue when both are the same family). Extensions:
//! `VK_KHR_video_queue`, `VK_KHR_video_decode_queue` and whichever of
//! `VK_KHR_video_decode_h264`, `_h265`, `_av1` exist (all only with a
//! decode family); `VK_KHR_video_maintenance1` when present;
//! `VK_KHR_external_memory_fd` + `VK_EXT_external_memory_dma_buf`,
//! `VK_EXT_image_drm_format_modifier`, `VK_EXT_queue_family_foreign`,
//! `VK_KHR_external_semaphore_fd` when present (the player's outputs need
//! them; [`DeviceFeatures`] records them). Features: 1.1
//! `samplerYcbcrConversion` (required), 1.2 `timelineSemaphore`, 1.3
//! `synchronization2` and `dynamicRendering` (required). Without a decode
//! family the device is still created (the conversion tests run on
//! lavapipe) and [`VideoDevice::capabilities`] is empty.
//!
//! **Capabilities** ([`DecodeCapabilities::query`]): for each codec, each
//! profile the crate decodes (H.264 Baseline (66, as constrained
//! baseline), Main (77), High (100) at 8 bits and High 10 (110, which
//! `/usr/include/vk_video` names and ash 0.38 does not: pass the value) at
//! 10 bits, progressive; H.265 Main (1) at 8 and Main 10 (2) at 10 bits; AV1
//! Main (0) at 8 and 10 bits) with 4:2:0 chroma:
//! `vkGetPhysicalDeviceVideoCapabilitiesKHR` with the codec's profile
//! structure chained, then `vkGetPhysicalDeviceVideoFormatPropertiesKHR`
//! for the output (`VIDEO_DECODE_DST | SAMPLED | TRANSFER_SRC`) and DPB
//! (`VIDEO_DECODE_DPB`) usages. A profile is supported when both calls
//! succeed and a 2-plane 4:2:0 format of the bit depth is listed
//! (`G8_B8R8_2PLANE_420_UNORM`, `G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16`).
//! Instance-level only: it runs without creating a device.
//!
//! Where a profile has coinciding DPB and output pictures only (the
//! decode output *is* the DPB picture), the format queries use the usage
//! such pictures need instead: `VIDEO_DECODE_DPB | VIDEO_DECODE_DST |
//! TRANSFER_SRC` for both (the session copies them into the output
//! pictures, picture.rs).

pub(crate) mod caps;

use std::ffi::{CStr, c_char};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hyperwm_vulkan::{ash, vk};

use crate::decode::picture::{PictureState, SemaphorePoint};
use crate::error::DecodeError;
use crate::types::{ChromaFormat, Codec, StreamFormat};

/// What one codec profile can do on this device.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ProfileSupport {
    /// The codec.
    pub codec: Codec,
    /// The profile as in [`StreamFormat::profile`].
    pub profile: u8,
    /// Luma and chroma bit depth (8 or 10).
    pub bit_depth: u8,
    /// Highest level (`maxLevelIdc` of the codec capabilities: H.264
    /// `StdVideoH264LevelIdc`, H.265 `StdVideoH265LevelIdc`, AV1
    /// `StdVideoAV1Level`, converted to [`StreamFormat::level`]'s units).
    pub max_level: u8,
    /// Smallest coded size.
    pub min_coded_extent: (u32, u32),
    /// Largest coded size.
    pub max_coded_extent: (u32, u32),
    /// `maxDpbSlots`.
    pub max_dpb_slots: u32,
    /// `maxActiveReferencePictures`.
    pub max_active_references: u32,
    /// The decode output format (2-plane 4:2:0).
    pub output_format: vk::Format,
    /// The DPB format.
    pub dpb_format: vk::Format,
    /// `VK_VIDEO_DECODE_CAPABILITY_DPB_AND_OUTPUT_COINCIDE_BIT_KHR`.
    pub coincide: bool,
    /// `VK_VIDEO_DECODE_CAPABILITY_DPB_AND_OUTPUT_DISTINCT_BIT_KHR`.
    pub distinct: bool,
    /// `VK_VIDEO_CAPABILITY_SEPARATE_REFERENCE_IMAGES_BIT_KHR`.
    pub separate_reference_images: bool,
    /// AV1 `filmGrainSupport` (always false for H.264 and H.265).
    pub film_grain: bool,
}

/// Every profile the device decodes. Empty without a decode queue.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct DecodeCapabilities {
    /// The supported profiles.
    pub profiles: Vec<ProfileSupport>,
}

/// The name of a profile in the notices (`DecodeCapabilities::check`).
pub(crate) fn profile_name(codec: Codec, profile: u8) -> String {
    let name = match (codec, profile) {
        (Codec::H264, 66) => "Baseline",
        (Codec::H264, 77) => "Main",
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

/// The bit depth a profile name implies, when it implies one.
fn natural_bit_depth(codec: Codec, profile: u8) -> Option<u8> {
    match (codec, profile) {
        (Codec::H264, 66 | 77 | 88 | 100) => Some(8),
        (Codec::H264, 110) => Some(10),
        (Codec::H265, 1 | 3) => Some(8),
        (Codec::H265, 2) => Some(10),
        _ => None,
    }
}

/// A level in the notation of the codec's specification ("3.1", "1b",
/// "5.1").
pub(crate) fn level_name(codec: Codec, level: u8) -> String {
    match codec {
        Codec::H264 if level == 9 => "1b".to_owned(),
        Codec::H264 => format!("{}.{}", level / 10, level % 10),
        Codec::H265 if level.is_multiple_of(3) => format!("{}.{}", level / 30, (level % 30) / 3),
        Codec::H265 => level.to_string(),
        Codec::Av1 if level < 24 => format!("{}.{}", 2 + level / 4, level % 4),
        Codec::Av1 => level.to_string(),
    }
}

impl DecodeCapabilities {
    /// Queries the context's physical device (instance-level calls only).
    /// Empty when the device lacks `VK_KHR_video_queue` or a decode family.
    pub fn query(ctx: &hyperwm_vulkan::Context) -> DecodeCapabilities {
        query_physical(ctx.entry(), ctx.instance(), ctx.physical_device())
    }

    /// The profile entry for `codec`, `profile` and `bit_depth`.
    pub fn find(&self, codec: Codec, profile: u8, bit_depth: u8) -> Option<&ProfileSupport> {
        self.profiles
            .iter()
            .find(|p| p.codec == codec && p.profile == profile && p.bit_depth == bit_depth)
    }

    /// Whether the device decodes `format`; the error is the notice's
    /// reason, in this order of checks: "interlaced video is not supported",
    /// "<4:2:2|4:4:4|monochrome> chroma is not supported", "the graphics
    /// hardware cannot decode <codec> <profile name>[ at <n> bits]" (profile
    /// names: H.264 Baseline, Main, High, High 10, High 4:2:2, High 4:4:4;
    /// H.265 Main, Main 10, Main Still Picture, Range Extensions; AV1 Main,
    /// High, Professional; else "profile <n>"), "the graphics hardware
    /// cannot decode <codec> at level <level>", "<w>×<h> is outside the
    /// graphics hardware's sizes for <codec> (<min w>×<min h> to <max
    /// w>×<max h>)". H.264 Baseline streams are checked against the
    /// Constrained Baseline entry (Vulkan has no Baseline profile; FMO and
    /// ASO make decoding fail later).
    ///
    /// " at <n> bits" is added when the profile name does not imply the
    /// stream's bit depth (AV1 always; H.264 High 10 or H.265 Main 10 at 8
    /// bits, ...). Levels are written as the specifications write them
    /// (H.264 "3.1" or "1b", H.265 "5.1", AV1 "5.0"). A coded size of 0
    /// (unknown) skips the size check; AV1 `seq_level_idx` 31 (no level
    /// constraints) skips the level check.
    pub fn check(&self, format: &StreamFormat) -> Result<&ProfileSupport, String> {
        if format.interlaced {
            return Err("interlaced video is not supported".to_owned());
        }
        let chroma = match format.chroma_format {
            ChromaFormat::Yuv420 => None,
            ChromaFormat::Yuv422 => Some("4:2:2"),
            ChromaFormat::Yuv444 => Some("4:4:4"),
            ChromaFormat::Monochrome => Some("monochrome"),
        };
        if let Some(chroma) = chroma {
            return Err(format!("{chroma} chroma is not supported"));
        }
        let codec = format.codec;
        let Some(entry) = self.find(codec, format.profile, format.bit_depth) else {
            let bits = if natural_bit_depth(codec, format.profile) == Some(format.bit_depth) {
                String::new()
            } else {
                format!(" at {} bits", format.bit_depth)
            };
            return Err(format!(
                "the graphics hardware cannot decode {codec} {}{bits}",
                profile_name(codec, format.profile)
            ));
        };
        let level_checked = !(codec == Codec::Av1 && format.level == 31);
        if level_checked && format.level > entry.max_level {
            return Err(format!(
                "the graphics hardware cannot decode {codec} at level {}",
                level_name(codec, format.level)
            ));
        }
        let (w, h) = (format.coded_width, format.coded_height);
        let (min_w, min_h) = entry.min_coded_extent;
        let (max_w, max_h) = entry.max_coded_extent;
        if w != 0 && h != 0 && (w < min_w || h < min_h || w > max_w || h > max_h) {
            return Err(format!(
                "{w}×{h} is outside the graphics hardware's sizes for {codec} \
                 ({min_w}×{min_h} to {max_w}×{max_h})"
            ));
        }
        Ok(entry)
    }
}

/// [`DecodeCapabilities::query`] on a physical device.
fn query_physical(
    entry: &ash::Entry,
    instance: &ash::Instance,
    physical_device: vk::PhysicalDevice,
) -> DecodeCapabilities {
    let extensions = caps::device_extensions(instance, physical_device);
    let has = |name: &CStr| extensions.iter().any(|e| e.as_c_str() == name);
    if !(has(ash::khr::video_queue::NAME) && has(ash::khr::video_decode_queue::NAME)) {
        return DecodeCapabilities::default();
    }
    let families = caps::queue_families(instance, physical_device, true);
    let Some((_, operations)) = caps::decode_family(&families, &extensions) else {
        return DecodeCapabilities::default();
    };
    let fns = ash::khr::video_queue::Instance::new(entry, instance);
    let profiles = caps::CANDIDATES
        .iter()
        .filter(|(codec, _, _)| operations.contains(caps::codec_operation(*codec)))
        .filter_map(|&(codec, profile, bit_depth)| {
            caps::query_profile(&fns, physical_device, codec, profile, bit_depth)
        })
        .collect();
    DecodeCapabilities { profiles }
}

/// The optional device features the outputs depend on.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct DeviceFeatures {
    /// `VK_KHR_external_memory_fd` + `VK_EXT_external_memory_dma_buf`.
    pub dmabuf: bool,
    /// `VK_EXT_image_drm_format_modifier`.
    pub drm_format_modifier: bool,
    /// `VK_EXT_queue_family_foreign`.
    pub queue_family_foreign: bool,
    /// `VK_KHR_external_semaphore_fd` with `SYNC_FD` export and import.
    pub semaphore_sync_fd: bool,
    /// `VK_KHR_video_maintenance1`.
    pub video_maintenance1: bool,
}

/// One queue of the video device; submissions are serialised by a lock
/// (the decoding thread and the main thread share the graphics queue).
pub struct VideoQueue {
    family: u32,
    raw: vk::Queue,
    /// Shared by both queue objects when the graphics and decode families
    /// are one (then they are one queue).
    lock: Arc<Mutex<()>>,
    device: ash::Device,
}

impl VideoQueue {
    /// The queue family index.
    pub fn family(&self) -> u32 {
        self.family
    }

    /// The raw queue (use [`VideoQueue::submit`] to submit).
    pub fn raw(&self) -> vk::Queue {
        self.raw
    }

    /// `vkQueueSubmit2` under the queue's lock.
    pub fn submit(
        &self,
        submits: &[vk::SubmitInfo2<'_>],
        fence: vk::Fence,
    ) -> Result<(), DecodeError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the queue is externally synchronised by `lock`; the caller
        // passes valid submit structures for this device.
        unsafe { self.device.queue_submit2(self.raw, submits, fence)? };
        Ok(())
    }

    /// `vkQueueWaitIdle` under the queue's lock.
    pub fn wait_idle(&self) -> Result<(), DecodeError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the queue is externally synchronised by `lock`.
        unsafe { self.device.queue_wait_idle(self.raw)? };
        Ok(())
    }
}

/// Resources destroyed once their GPU work is done: dropping the box
/// destroys them (its `Drop` holds a copy of the device's function table,
/// never a [`VideoDevice`], so nothing keeps the device alive).
pub(crate) struct Garbage {
    /// Every point that must have passed.
    pub waits: Vec<SemaphorePoint>,
    /// The resources (only dropped).
    pub _item: Box<dyn Send>,
}

struct DeviceInner {
    ctx: hyperwm_vulkan::Context,
    device: ash::Device,
    /// The same function table, shared by pictures.
    shared_fns: Arc<ash::Device>,
    graphics: VideoQueue,
    decode: Option<VideoQueue>,
    decode_family: Option<caps::FamilyInfo>,
    capabilities: DecodeCapabilities,
    features: DeviceFeatures,
    memory_properties: vk::PhysicalDeviceMemoryProperties,
    video_instance_fns: Option<ash::khr::video_queue::Instance>,
    video_queue_fns: Option<ash::khr::video_queue::Device>,
    video_decode_fns: Option<ash::khr::video_decode_queue::Device>,
    external_memory_fd: Option<ash::khr::external_memory_fd::Device>,
    external_semaphore_fd: Option<ash::khr::external_semaphore_fd::Device>,
    drm_format_modifier: Option<ash::ext::image_drm_format_modifier::Device>,
    garbage: Mutex<Vec<Garbage>>,
    /// The use state of every picture of the device (pooled, held by a consumer, or waiting in `garbage`), so that
    /// [`VideoDevice::forget_semaphore`] can drop the release points naming a semaphore about to be destroyed.
    pictures: Mutex<Vec<std::sync::Weak<Mutex<PictureState>>>>,
    next_picture_id: AtomicU64,
}

impl Drop for DeviceInner {
    fn drop(&mut self) {
        // SAFETY: this is the last reference to the device: sessions and
        // pictures hold clones, so they are gone. Waiting for idle makes
        // every deferred resource unused before it is destroyed, and the
        // device is destroyed before the context (and its instance), which
        // is dropped after this body.
        unsafe {
            let _ = self.device.device_wait_idle();
            let garbage = std::mem::take(self.garbage.get_mut().unwrap_or_else(|e| e.into_inner()));
            drop(garbage);
            self.device.destroy_device(None);
        }
    }
}

/// The video device. Cheap to clone (an `Arc`); `Send + Sync`. The
/// `VkDevice` is destroyed with the last clone, after `vkDeviceWaitIdle`.
#[derive(Clone)]
pub struct VideoDevice {
    inner: Arc<DeviceInner>,
}

impl std::fmt::Debug for VideoDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VideoDevice").finish_non_exhaustive()
    }
}

/// A required feature or queue the device lacks (the Vulkan core's
/// `Error::Missing` holds static text only, so the device's name and the
/// feature go into an `Unsupported` error).
fn missing(what: impl Into<String>) -> DecodeError {
    DecodeError::Vulkan(hyperwm_vulkan::Error::Unsupported(format!(
        "missing vulkan feature: {}",
        what.into()
    )))
}

fn semaphore_supports_sync_fd(instance: &ash::Instance, pd: vk::PhysicalDevice) -> bool {
    let info = vk::PhysicalDeviceExternalSemaphoreInfo::default()
        .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
    let mut props = vk::ExternalSemaphoreProperties::default();
    // SAFETY: plain query of a valid physical device.
    unsafe { instance.get_physical_device_external_semaphore_properties(pd, &info, &mut props) };
    props.external_semaphore_features.contains(
        vk::ExternalSemaphoreFeatureFlags::EXPORTABLE
            | vk::ExternalSemaphoreFeatureFlags::IMPORTABLE,
    )
}

impl VideoDevice {
    /// Creates the device on `ctx`'s physical device (module docs).
    /// [`DecodeError::Vulkan`] when a required feature is missing
    /// (`Error::Unsupported` with `missing vulkan feature: ...` naming the
    /// device and the feature).
    pub fn new(ctx: &hyperwm_vulkan::Context) -> Result<VideoDevice, DecodeError> {
        // The context already opened the driver; keeping the slack in the
        // link costs nothing (hyperwm_vulkan::static_tls).
        hyperwm_vulkan::static_tls::reserve();
        let instance = ctx.instance();
        let pd = ctx.physical_device();
        let extensions = caps::device_extensions(instance, pd);
        let has = |name: &CStr| extensions.iter().any(|e| e.as_c_str() == name);
        let video = has(ash::khr::video_queue::NAME) && has(ash::khr::video_decode_queue::NAME);
        let families = caps::queue_families(instance, pd, video);
        let graphics_family = families
            .iter()
            .position(|f| {
                f.flags
                    .contains(vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE)
            })
            .ok_or_else(|| missing("a queue family with graphics and compute"))?
            as u32;
        let decode = caps::decode_family(&families, &extensions);

        let mut enabled: Vec<&CStr> = Vec::new();
        let mut features = DeviceFeatures::default();
        if let Some((_, operations)) = decode {
            enabled.push(ash::khr::video_queue::NAME);
            enabled.push(ash::khr::video_decode_queue::NAME);
            for codec in [Codec::H264, Codec::H265, Codec::Av1] {
                if operations.contains(caps::codec_operation(codec)) {
                    enabled.push(caps::codec_extension(codec));
                }
            }
            if has(ash::khr::video_maintenance1::NAME) {
                enabled.push(ash::khr::video_maintenance1::NAME);
                features.video_maintenance1 = true;
            }
        }
        if has(ash::khr::external_memory_fd::NAME) && has(ash::ext::external_memory_dma_buf::NAME) {
            enabled.push(ash::khr::external_memory_fd::NAME);
            enabled.push(ash::ext::external_memory_dma_buf::NAME);
            features.dmabuf = true;
        }
        if features.dmabuf && has(ash::ext::image_drm_format_modifier::NAME) {
            enabled.push(ash::ext::image_drm_format_modifier::NAME);
            features.drm_format_modifier = true;
        }
        if has(ash::ext::queue_family_foreign::NAME) {
            enabled.push(ash::ext::queue_family_foreign::NAME);
            features.queue_family_foreign = true;
        }
        if has(ash::khr::external_semaphore_fd::NAME) && semaphore_supports_sync_fd(instance, pd) {
            enabled.push(ash::khr::external_semaphore_fd::NAME);
            features.semaphore_sync_fd = true;
        }

        // Required and optional features.
        let mut supported11 = vk::PhysicalDeviceVulkan11Features::default();
        let mut supported12 = vk::PhysicalDeviceVulkan12Features::default();
        let mut supported13 = vk::PhysicalDeviceVulkan13Features::default();
        let mut supported_m1 = vk::PhysicalDeviceVideoMaintenance1FeaturesKHR::default();
        {
            let mut features2 = vk::PhysicalDeviceFeatures2::default()
                .push_next(&mut supported11)
                .push_next(&mut supported12)
                .push_next(&mut supported13);
            if features.video_maintenance1 {
                features2 = features2.push_next(&mut supported_m1);
            }
            // SAFETY: plain query with structures the device supports.
            unsafe { instance.get_physical_device_features2(pd, &mut features2) };
        }
        let name = &ctx.info().name;
        if supported11.sampler_ycbcr_conversion == vk::FALSE {
            return Err(missing(format!("{name} lacks samplerYcbcrConversion")));
        }
        if supported12.timeline_semaphore == vk::FALSE {
            return Err(missing(format!("{name} lacks timelineSemaphore")));
        }
        if supported13.synchronization2 == vk::FALSE {
            return Err(missing(format!("{name} lacks synchronization2")));
        }
        if supported13.dynamic_rendering == vk::FALSE {
            return Err(missing(format!("{name} lacks dynamicRendering")));
        }
        if features.video_maintenance1 && supported_m1.video_maintenance1 == vk::FALSE {
            // The extension without its feature: leave it out.
            enabled.retain(|e| *e != ash::khr::video_maintenance1::NAME);
            features.video_maintenance1 = false;
        }
        let mut features11 =
            vk::PhysicalDeviceVulkan11Features::default().sampler_ycbcr_conversion(true);
        let mut features12 = vk::PhysicalDeviceVulkan12Features::default().timeline_semaphore(true);
        let mut features13 = vk::PhysicalDeviceVulkan13Features::default()
            .synchronization2(true)
            .dynamic_rendering(true);
        let mut features_m1 =
            vk::PhysicalDeviceVideoMaintenance1FeaturesKHR::default().video_maintenance1(true);

        let priorities = [1.0f32];
        let mut queue_infos = vec![
            vk::DeviceQueueCreateInfo::default()
                .queue_family_index(graphics_family)
                .queue_priorities(&priorities),
        ];
        let decode_family = decode.map(|(family, _)| family);
        if let Some(family) = decode_family
            && family != graphics_family
        {
            queue_infos.push(
                vk::DeviceQueueCreateInfo::default()
                    .queue_family_index(family)
                    .queue_priorities(&priorities),
            );
        }
        let extension_ptrs: Vec<*const c_char> = enabled.iter().map(|e| e.as_ptr()).collect();
        let mut device_info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queue_infos)
            .enabled_extension_names(&extension_ptrs)
            .push_next(&mut features11)
            .push_next(&mut features12)
            .push_next(&mut features13);
        if features.video_maintenance1 {
            device_info = device_info.push_next(&mut features_m1);
        }
        // SAFETY: the physical device belongs to the context's instance; the
        // extensions and features were checked to be supported.
        let device = unsafe { instance.create_device(pd, &device_info, None)? };

        // SAFETY: queue 0 of each family was requested at creation.
        let graphics_raw = unsafe { device.get_device_queue(graphics_family, 0) };
        let graphics_lock = Arc::new(Mutex::new(()));
        let graphics = VideoQueue {
            family: graphics_family,
            raw: graphics_raw,
            lock: graphics_lock.clone(),
            device: device.clone(),
        };
        let decode_queue = decode_family.map(|family| {
            if family == graphics_family {
                VideoQueue {
                    family,
                    raw: graphics_raw,
                    lock: graphics_lock.clone(),
                    device: device.clone(),
                }
            } else {
                // SAFETY: queue 0 of the decode family was requested.
                let raw = unsafe { device.get_device_queue(family, 0) };
                VideoQueue {
                    family,
                    raw,
                    lock: Arc::new(Mutex::new(())),
                    device: device.clone(),
                }
            }
        });

        let (video_instance_fns, video_queue_fns, video_decode_fns) = if decode.is_some() {
            (
                Some(ash::khr::video_queue::Instance::new(ctx.entry(), instance)),
                Some(ash::khr::video_queue::Device::new(instance, &device)),
                Some(ash::khr::video_decode_queue::Device::new(instance, &device)),
            )
        } else {
            (None, None, None)
        };
        let capabilities = if decode.is_some() {
            query_physical(ctx.entry(), instance, pd)
        } else {
            DecodeCapabilities::default()
        };
        // SAFETY: plain query of a valid physical device.
        let memory_properties = unsafe { instance.get_physical_device_memory_properties(pd) };
        let external_memory_fd = features
            .dmabuf
            .then(|| ash::khr::external_memory_fd::Device::new(instance, &device));
        let external_semaphore_fd = features
            .semaphore_sync_fd
            .then(|| ash::khr::external_semaphore_fd::Device::new(instance, &device));
        let drm_format_modifier = features
            .drm_format_modifier
            .then(|| ash::ext::image_drm_format_modifier::Device::new(instance, &device));
        log::info!(
            "video device on {name}: decode family {decode_family:?}, {} profiles, {features:?}",
            capabilities.profiles.len()
        );
        Ok(VideoDevice {
            inner: Arc::new(DeviceInner {
                ctx: ctx.clone(),
                shared_fns: Arc::new(device.clone()),
                device,
                graphics,
                decode: decode_queue,
                decode_family: decode_family.map(|f| families[f as usize]),
                capabilities,
                features,
                memory_properties,
                video_instance_fns,
                video_queue_fns,
                video_decode_fns,
                external_memory_fd,
                external_semaphore_fd,
                drm_format_modifier,
                garbage: Mutex::new(Vec::new()),
                pictures: Mutex::new(Vec::new()),
                next_picture_id: AtomicU64::new(1),
            }),
        })
    }

    /// The Vulkan context it was created from.
    pub fn context(&self) -> &hyperwm_vulkan::Context {
        &self.inner.ctx
    }

    /// The instance (the context's).
    pub fn instance(&self) -> &ash::Instance {
        self.inner.ctx.instance()
    }

    /// The physical device (the context's).
    pub fn physical_device(&self) -> vk::PhysicalDevice {
        self.inner.ctx.physical_device()
    }

    /// The logical device.
    pub fn device(&self) -> &ash::Device {
        &self.inner.device
    }

    /// The graphics + compute queue (conversion, peak detection, copies).
    pub fn graphics_queue(&self) -> &VideoQueue {
        &self.inner.graphics
    }

    /// The video decode queue, when the device has one.
    pub fn decode_queue(&self) -> Option<&VideoQueue> {
        self.inner.decode.as_ref()
    }

    /// What the device decodes (empty without a decode queue).
    pub fn capabilities(&self) -> &DecodeCapabilities {
        &self.inner.capabilities
    }

    /// The optional features that were enabled.
    pub fn features(&self) -> DeviceFeatures {
        self.inner.features
    }

    /// A memory type index with `properties` among `type_bits`.
    pub fn memory_type_index(
        &self,
        type_bits: u32,
        properties: vk::MemoryPropertyFlags,
    ) -> Option<u32> {
        let props = &self.inner.memory_properties;
        (0..props.memory_type_count).find(|&i| {
            type_bits & (1 << i) != 0
                && props.memory_types[i as usize]
                    .property_flags
                    .contains(properties)
        })
    }

    /// `VK_KHR_video_queue`'s device functions (`None` without a decode
    /// queue).
    pub fn video_queue_fns(&self) -> Option<&ash::khr::video_queue::Device> {
        self.inner.video_queue_fns.as_ref()
    }

    /// `VK_KHR_video_decode_queue`'s device functions.
    pub fn video_decode_fns(&self) -> Option<&ash::khr::video_decode_queue::Device> {
        self.inner.video_decode_fns.as_ref()
    }

    /// `VK_KHR_external_memory_fd`'s functions, with dmabuf.
    pub fn external_memory_fd(&self) -> Option<&ash::khr::external_memory_fd::Device> {
        self.inner.external_memory_fd.as_ref()
    }

    /// `VK_KHR_external_semaphore_fd`'s functions, with sync files.
    pub fn external_semaphore_fd(&self) -> Option<&ash::khr::external_semaphore_fd::Device> {
        self.inner.external_semaphore_fd.as_ref()
    }

    /// `VK_EXT_image_drm_format_modifier`'s functions.
    pub fn drm_format_modifier(&self) -> Option<&ash::ext::image_drm_format_modifier::Device> {
        self.inner.drm_format_modifier.as_ref()
    }

    /// `vkDeviceWaitIdle`.
    pub fn wait_idle(&self) -> Result<(), DecodeError> {
        // Every queue is locked while the device waits (vkDeviceWaitIdle
        // requires external synchronisation of all queues).
        let _graphics = self
            .inner
            .graphics
            .lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _decode = self
            .inner
            .decode
            .as_ref()
            .filter(|q| !Arc::ptr_eq(&q.lock, &self.inner.graphics.lock))
            .map(|q| q.lock.lock().unwrap_or_else(|e| e.into_inner()));
        // SAFETY: every queue of the device is locked.
        unsafe { self.inner.device.device_wait_idle()? };
        drop(_decode);
        drop(_graphics);
        self.collect_garbage();
        Ok(())
    }

    /// Waits up to `timeout` for a timeline semaphore of this device to
    /// reach `value`; `Ok(false)` on timeout.
    pub fn wait_semaphore(
        &self,
        semaphore: vk::Semaphore,
        value: u64,
        timeout: Option<Duration>,
    ) -> Result<bool, DecodeError> {
        let semaphores = [semaphore];
        let values = [value];
        let info = vk::SemaphoreWaitInfo::default()
            .semaphores(&semaphores)
            .values(&values);
        let nanos = timeout.map_or(u64::MAX, |t| {
            u64::try_from(t.as_nanos()).unwrap_or(u64::MAX)
        });
        // SAFETY: the semaphore is a timeline semaphore of this device (the
        // caller's contract).
        match unsafe { self.inner.device.wait_semaphores(&info, nanos) } {
            Ok(()) => Ok(true),
            Err(vk::Result::TIMEOUT) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// The decode family's properties, when there is one.
    pub(crate) fn decode_family_info(&self) -> Option<caps::FamilyInfo> {
        self.inner.decode_family
    }

    /// `VK_KHR_video_queue`'s instance functions (`None` without a decode
    /// queue).
    pub(crate) fn video_instance_fns(&self) -> Option<&ash::khr::video_queue::Instance> {
        self.inner.video_instance_fns.as_ref()
    }

    /// The device's function table, shared (it does not own the device).
    pub(crate) fn shared_fns(&self) -> Arc<ash::Device> {
        self.inner.shared_fns.clone()
    }

    /// A fresh id for a picture image.
    pub(crate) fn next_picture_id(&self) -> u64 {
        self.inner.next_picture_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Allocates memory for `requirements`, preferring `preferred`
    /// properties and falling back to `required` ones.
    pub(crate) fn allocate(
        &self,
        requirements: vk::MemoryRequirements,
        preferred: vk::MemoryPropertyFlags,
        required: vk::MemoryPropertyFlags,
        dedicated_image: Option<vk::Image>,
    ) -> Result<vk::DeviceMemory, DecodeError> {
        let index = self
            .memory_type_index(requirements.memory_type_bits, preferred | required)
            .or_else(|| self.memory_type_index(requirements.memory_type_bits, required))
            .ok_or_else(|| {
                DecodeError::Vulkan(hyperwm_vulkan::Error::Unsupported(format!(
                    "no memory type with {required:?} for bits {:#x}",
                    requirements.memory_type_bits
                )))
            })?;
        let mut dedicated =
            vk::MemoryDedicatedAllocateInfo::default().image(dedicated_image.unwrap_or_default());
        let mut info = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(index);
        if dedicated_image.is_some() {
            info = info.push_next(&mut dedicated);
        }
        // SAFETY: valid allocation parameters for a memory type of this
        // device; the dedicated image (when given) belongs to it.
        let memory = unsafe { self.inner.device.allocate_memory(&info, None)? };
        Ok(memory)
    }

    /// A timeline semaphore with `initial` as its value.
    pub(crate) fn create_timeline(&self, initial: u64) -> Result<vk::Semaphore, DecodeError> {
        let mut timeline = vk::SemaphoreTypeCreateInfo::default()
            .semaphore_type(vk::SemaphoreType::TIMELINE)
            .initial_value(initial);
        let info = vk::SemaphoreCreateInfo::default().push_next(&mut timeline);
        // SAFETY: valid creation parameters; timeline semaphores are enabled.
        let semaphore = unsafe { self.inner.device.create_semaphore(&info, None)? };
        Ok(semaphore)
    }

    /// Hands `item` over for destruction once every point in `waits` has
    /// passed (checked without blocking by [`VideoDevice::collect_garbage`],
    /// and at the latest when the device is destroyed).
    pub(crate) fn defer_destroy(&self, waits: Vec<SemaphorePoint>, item: Box<dyn Send>) {
        self.inner
            .garbage
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Garbage { waits, _item: item });
        self.collect_garbage();
    }

    /// Destroys the deferred resources whose points have passed.
    pub(crate) fn collect_garbage(&self) {
        let finished: Vec<Garbage> = {
            let mut garbage = self.inner.garbage.lock().unwrap_or_else(|e| e.into_inner());
            if garbage.is_empty() {
                return;
            }
            let device = &self.inner.device;
            let reached = |point: &SemaphorePoint| {
                // SAFETY: deferred points name semaphores of this device
                // that live at least as long as the item waiting for them
                // (the item owns them, or their owner registered them as
                // release points and keeps them alive until it destroys
                // them, after waiting for them and calling
                // `forget_semaphore`, which removes their points from here).
                // A failed query (device loss) counts as passed: nothing
                // runs any more.
                unsafe { device.get_semaphore_counter_value(point.semaphore) }
                    .map_or(true, |value| value >= point.value)
            };
            let (done, pending): (Vec<Garbage>, Vec<Garbage>) = std::mem::take(&mut *garbage)
                .into_iter()
                .partition(|g| g.waits.iter().all(reached));
            *garbage = pending;
            done
        };
        // Dropped outside the lock: an item may hold the last reference to
        // a semaphore another pending item waits on only if it owns it, in
        // which case that other item is this one (see `reached`).
        drop(finished);
    }

    /// Keeps the use state of a new picture, so that [`VideoDevice::forget_semaphore`] reaches its release points.
    pub(crate) fn register_picture(&self, state: &Arc<Mutex<PictureState>>) {
        let mut pictures = self
            .inner
            .pictures
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // Pictures gone are pruned now and then; the list stays near the number of live pictures.
        if pictures.len() >= 64 && pictures.len().is_power_of_two() {
            pictures.retain(|picture| picture.strong_count() > 0);
        }
        pictures.push(Arc::downgrade(state));
    }

    /// Forgets every point that names `semaphore`, a semaphore of this device its owner is about to destroy after
    /// waiting until every value it signals has passed: the release points of every picture (pooled, held by a
    /// consumer, or waiting in the deferred destruction) and the points the deferred resources wait for. They have
    /// passed, and a point naming a destroyed semaphore must never be used again: the deferred destruction would
    /// query it (a use after free in the driver) and the next decode into a pooled picture would wait on it. Then
    /// destroys the deferred resources that wait for nothing any more.
    pub(crate) fn forget_semaphore(&self, semaphore: vk::Semaphore) {
        if semaphore == vk::Semaphore::null() {
            return;
        }
        {
            let mut pictures = self
                .inner
                .pictures
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            pictures.retain(|picture| {
                let Some(state) = picture.upgrade() else {
                    return false;
                };
                let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
                state.releases.retain(|point| point.semaphore != semaphore);
                if state.ready.semaphore == semaphore {
                    state.ready = SemaphorePoint::NONE;
                }
                true
            });
        }
        {
            let mut garbage = self.inner.garbage.lock().unwrap_or_else(|e| e.into_inner());
            for item in garbage.iter_mut() {
                item.waits.retain(|point| point.semaphore != semaphore);
            }
        }
        self.collect_garbage();
    }
}

/// The chroma formats the decoders output.
pub const SUPPORTED_CHROMA: ChromaFormat = ChromaFormat::Yuv420;

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(codec: Codec, profile: u8, bit_depth: u8) -> ProfileSupport {
        ProfileSupport {
            codec,
            profile,
            bit_depth,
            max_level: match codec {
                Codec::H264 => 52,
                Codec::H265 => 183,
                Codec::Av1 => 23,
            },
            min_coded_extent: (48, 64),
            max_coded_extent: (8192, 8192),
            max_dpb_slots: 17,
            max_active_references: 16,
            output_format: caps::planar_format(bit_depth),
            dpb_format: caps::planar_format(bit_depth),
            coincide: true,
            distinct: false,
            separate_reference_images: true,
            film_grain: false,
        }
    }

    fn format(codec: Codec, profile: u8, bit_depth: u8) -> StreamFormat {
        StreamFormat {
            codec,
            profile,
            level: 40,
            bit_depth,
            chroma_format: ChromaFormat::Yuv420,
            coded_width: 1920,
            coded_height: 1088,
            interlaced: false,
        }
    }

    fn caps() -> DecodeCapabilities {
        DecodeCapabilities {
            profiles: vec![
                entry(Codec::H264, 66, 8),
                entry(Codec::H264, 100, 8),
                entry(Codec::H265, 1, 8),
                entry(Codec::Av1, 0, 8),
            ],
        }
    }

    #[test]
    fn check_reasons_in_order() {
        let caps = caps();
        let mut f = format(Codec::H264, 100, 8);
        assert!(caps.check(&f).is_ok());
        f.interlaced = true;
        f.chroma_format = ChromaFormat::Yuv422;
        assert_eq!(
            caps.check(&f).unwrap_err(),
            "interlaced video is not supported"
        );
        f.interlaced = false;
        assert_eq!(caps.check(&f).unwrap_err(), "4:2:2 chroma is not supported");
        f.chroma_format = ChromaFormat::Monochrome;
        assert_eq!(
            caps.check(&f).unwrap_err(),
            "monochrome chroma is not supported"
        );
        f.chroma_format = ChromaFormat::Yuv444;
        assert_eq!(caps.check(&f).unwrap_err(), "4:4:4 chroma is not supported");

        let f = format(Codec::H264, 110, 10);
        assert_eq!(
            caps.check(&f).unwrap_err(),
            "the graphics hardware cannot decode H.264 High 10"
        );
        let f = format(Codec::H265, 2, 10);
        assert_eq!(
            caps.check(&f).unwrap_err(),
            "the graphics hardware cannot decode H.265 Main 10"
        );
        let f = format(Codec::H265, 2, 8);
        assert_eq!(
            caps.check(&f).unwrap_err(),
            "the graphics hardware cannot decode H.265 Main 10 at 8 bits"
        );
        let f = format(Codec::Av1, 0, 10);
        assert_eq!(
            caps.check(&f).unwrap_err(),
            "the graphics hardware cannot decode AV1 Main at 10 bits"
        );
        let f = format(Codec::H264, 88, 8);
        assert_eq!(
            caps.check(&f).unwrap_err(),
            "the graphics hardware cannot decode H.264 profile 88"
        );
        let f = format(Codec::H265, 4, 8);
        assert_eq!(
            caps.check(&f).unwrap_err(),
            "the graphics hardware cannot decode H.265 Range Extensions at 8 bits"
        );

        let mut f = format(Codec::H264, 100, 8);
        f.level = 60;
        assert_eq!(
            caps.check(&f).unwrap_err(),
            "the graphics hardware cannot decode H.264 at level 6.0"
        );
        let mut f = format(Codec::H265, 1, 8);
        f.level = 186;
        assert_eq!(
            caps.check(&f).unwrap_err(),
            "the graphics hardware cannot decode H.265 at level 6.2"
        );
        let mut f = format(Codec::Av1, 0, 8);
        f.level = 31;
        assert!(caps.check(&f).is_ok(), "seq_level_idx 31 has no constraint");

        let mut f = format(Codec::H264, 66, 8);
        f.coded_width = 32;
        f.coded_height = 32;
        assert_eq!(
            caps.check(&f).unwrap_err(),
            "32×32 is outside the graphics hardware's sizes for H.264 (48×64 to 8192×8192)"
        );
        f.coded_width = 16384;
        f.coded_height = 2160;
        assert_eq!(
            caps.check(&f).unwrap_err(),
            "16384×2160 is outside the graphics hardware's sizes for H.264 (48×64 to 8192×8192)"
        );
        f.coded_width = 0;
        f.coded_height = 0;
        assert!(caps.check(&f).is_ok(), "an unknown size is not checked");
    }

    #[test]
    fn level_names_follow_the_specifications() {
        assert_eq!(level_name(Codec::H264, 31), "3.1");
        assert_eq!(level_name(Codec::H264, 9), "1b");
        assert_eq!(level_name(Codec::H265, 153), "5.1");
        assert_eq!(level_name(Codec::H265, 90), "3.0");
        assert_eq!(level_name(Codec::Av1, 12), "5.0");
        assert_eq!(level_name(Codec::Av1, 23), "7.3");
    }

    #[test]
    fn video_device_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<VideoDevice>();
        assert_send_sync::<VideoQueue>();
    }
}
