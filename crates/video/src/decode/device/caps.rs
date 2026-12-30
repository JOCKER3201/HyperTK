// HyperTK, no upstream counterpart: video profiles, queue family video
// properties and the per-profile capability and format queries, written
// from the Vulkan specification (VK_KHR_video_queue,
// VK_KHR_video_decode_queue, VK_KHR_video_decode_h264/h265/av1).
//! Instance-level queries of the video device: which queue families decode,
//! and what each profile the crate decodes can do.
//!
//! Profile structures (`VkVideoProfileInfoKHR` with the codec's profile
//! structure chained) hold raw pointers, so they are built on the stack
//! for each call ([`with_profile`]) instead of being stored: the session
//! and the pictures stay `Send`.

use std::ffi::CStr;

use hyperwm_vulkan::{ash, vk};

use crate::decode::device::ProfileSupport;
use crate::types::Codec;

/// `STD_VIDEO_H264_PROFILE_IDC_HIGH_10`'s value: `/usr/include/vk_video`
/// names it, ash 0.38 does not.
pub(crate) const H264_PROFILE_HIGH_10: u8 = 110;

/// A video profile the crate decodes, as plain data.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct ProfileDesc {
    /// The codec.
    pub codec: Codec,
    /// `StreamFormat::profile` (H.264 `profile_idc`, H.265
    /// `general_profile_idc`, AV1 `seq_profile`).
    pub profile: u8,
    /// 8 or 10.
    pub bit_depth: u8,
    /// AV1 `filmGrainSupport`.
    pub film_grain: bool,
}

impl ProfileDesc {
    /// The decode operation of the codec.
    pub fn operation(&self) -> vk::VideoCodecOperationFlagsKHR {
        codec_operation(self.codec)
    }
}

/// The decode operation of `codec`.
pub(crate) fn codec_operation(codec: Codec) -> vk::VideoCodecOperationFlagsKHR {
    match codec {
        Codec::H264 => vk::VideoCodecOperationFlagsKHR::DECODE_H264,
        Codec::H265 => vk::VideoCodecOperationFlagsKHR::DECODE_H265,
        Codec::Av1 => vk::VideoCodecOperationFlagsKHR::DECODE_AV1,
    }
}

/// The device extension of `codec`'s decoding.
pub(crate) fn codec_extension(codec: Codec) -> &'static CStr {
    match codec {
        Codec::H264 => ash::khr::video_decode_h264::NAME,
        Codec::H265 => ash::khr::video_decode_h265::NAME,
        Codec::Av1 => ash::khr::video_decode_av1::NAME,
    }
}

/// The 2-plane 4:2:0 format of `bit_depth` (8 or 10).
pub(crate) fn planar_format(bit_depth: u8) -> vk::Format {
    if bit_depth > 8 {
        vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16
    } else {
        vk::Format::G8_B8R8_2PLANE_420_UNORM
    }
}

fn component_depth(bit_depth: u8) -> vk::VideoComponentBitDepthFlagsKHR {
    match bit_depth {
        10 => vk::VideoComponentBitDepthFlagsKHR::TYPE_10,
        12 => vk::VideoComponentBitDepthFlagsKHR::TYPE_12,
        _ => vk::VideoComponentBitDepthFlagsKHR::TYPE_8,
    }
}

/// Calls `f` with the `VkVideoProfileInfoKHR` of `desc` (4:2:0, the codec's
/// profile structure chained: H.264 progressive, AV1 with
/// `filmGrainSupport`).
pub(crate) fn with_profile<R>(
    desc: ProfileDesc,
    f: impl FnOnce(&vk::VideoProfileInfoKHR<'_>) -> R,
) -> R {
    let mut h264 = vk::VideoDecodeH264ProfileInfoKHR::default()
        .std_profile_idc(u32::from(desc.profile))
        .picture_layout(vk::VideoDecodeH264PictureLayoutFlagsKHR::PROGRESSIVE);
    let mut h265 =
        vk::VideoDecodeH265ProfileInfoKHR::default().std_profile_idc(u32::from(desc.profile));
    let mut av1 = vk::VideoDecodeAV1ProfileInfoKHR::default()
        .std_profile(u32::from(desc.profile))
        .film_grain_support(desc.film_grain);
    let base = vk::VideoProfileInfoKHR::default()
        .video_codec_operation(desc.operation())
        .chroma_subsampling(vk::VideoChromaSubsamplingFlagsKHR::TYPE_420)
        .luma_bit_depth(component_depth(desc.bit_depth))
        .chroma_bit_depth(component_depth(desc.bit_depth));
    let info = match desc.codec {
        Codec::H264 => base.push_next(&mut h264),
        Codec::H265 => base.push_next(&mut h265),
        Codec::Av1 => base.push_next(&mut av1),
    };
    f(&info)
}

/// Calls `f` with a `VkVideoProfileListInfoKHR` holding `desc`'s profile
/// (for the `pNext` of images, buffers and format queries).
pub(crate) fn with_profile_list<R>(
    desc: ProfileDesc,
    f: impl FnOnce(&mut vk::VideoProfileListInfoKHR<'_>) -> R,
) -> R {
    with_profile(desc, |info| {
        let infos = [*info];
        let mut list = vk::VideoProfileListInfoKHR::default().profiles(&infos);
        f(&mut list)
    })
}

/// What one queue family offers.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FamilyInfo {
    /// `queueFlags`.
    pub flags: vk::QueueFlags,
    /// `VkQueueFamilyVideoPropertiesKHR::videoCodecOperations` (empty
    /// without `VK_KHR_video_queue`).
    pub video_operations: vk::VideoCodecOperationFlagsKHR,
    /// `VkQueueFamilyQueryResultStatusPropertiesKHR::queryResultStatusSupport`.
    pub result_status: bool,
}

/// The queue families of `physical_device`; the video properties are
/// queried only when `video` (the device has `VK_KHR_video_queue`).
pub(crate) fn queue_families(
    instance: &ash::Instance,
    physical_device: vk::PhysicalDevice,
    video: bool,
) -> Vec<FamilyInfo> {
    // SAFETY: plain query of a valid physical device.
    let count =
        unsafe { instance.get_physical_device_queue_family_properties2_len(physical_device) };
    let mut video_props = vec![vk::QueueFamilyVideoPropertiesKHR::default(); count];
    let mut status_props = vec![vk::QueueFamilyQueryResultStatusPropertiesKHR::default(); count];
    let mut props: Vec<vk::QueueFamilyProperties2<'_>> = if video {
        video_props
            .iter_mut()
            .zip(status_props.iter_mut())
            .map(|(v, s)| {
                vk::QueueFamilyProperties2::default()
                    .push_next(v)
                    .push_next(s)
            })
            .collect()
    } else {
        vec![vk::QueueFamilyProperties2::default(); count]
    };
    // SAFETY: `props` has `count` elements whose chains are valid
    // structures the device's extensions define.
    unsafe {
        instance.get_physical_device_queue_family_properties2(physical_device, &mut props);
    }
    let basic: Vec<vk::QueueFamilyProperties> =
        props.iter().map(|p| p.queue_family_properties).collect();
    drop(props);
    basic
        .iter()
        .enumerate()
        .map(|(i, p)| FamilyInfo {
            flags: p.queue_flags,
            video_operations: if video {
                video_props[i].video_codec_operations
            } else {
                vk::VideoCodecOperationFlagsKHR::empty()
            },
            result_status: video && status_props[i].query_result_status_support != vk::FALSE,
        })
        .collect()
}

/// The device extensions of `physical_device`.
pub(crate) fn device_extensions(
    instance: &ash::Instance,
    physical_device: vk::PhysicalDevice,
) -> Vec<std::ffi::CString> {
    // SAFETY: plain query of a valid physical device.
    let props = unsafe { instance.enumerate_device_extension_properties(physical_device) }
        .unwrap_or_default();
    props
        .iter()
        .filter_map(|p| p.extension_name_as_c_str().ok().map(CStr::to_owned))
        .collect()
}

/// The decode operations the device can use: those of the first decode
/// family whose codec extension exists. `(family index, operations)`.
pub(crate) fn decode_family(
    families: &[FamilyInfo],
    extensions: &[std::ffi::CString],
) -> Option<(u32, vk::VideoCodecOperationFlagsKHR)> {
    let has = |name: &CStr| extensions.iter().any(|e| e.as_c_str() == name);
    if !(has(ash::khr::video_queue::NAME) && has(ash::khr::video_decode_queue::NAME)) {
        return None;
    }
    let mut wanted = vk::VideoCodecOperationFlagsKHR::empty();
    for codec in [Codec::H264, Codec::H265, Codec::Av1] {
        if has(codec_extension(codec)) {
            wanted |= codec_operation(codec);
        }
    }
    families.iter().enumerate().find_map(|(i, f)| {
        let ops = f.video_operations & wanted;
        (f.flags.contains(vk::QueueFlags::VIDEO_DECODE_KHR) && !ops.is_empty())
            .then_some((i as u32, ops))
    })
}

/// The full capabilities of one profile (`VkVideoCapabilitiesKHR` and the
/// decode and codec structures), as plain values.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ProfileCaps {
    pub flags: vk::VideoCapabilityFlagsKHR,
    pub decode_flags: vk::VideoDecodeCapabilityFlagsKHR,
    pub bitstream_offset_alignment: u64,
    pub bitstream_size_alignment: u64,
    pub granularity: vk::Extent2D,
    pub min_coded_extent: vk::Extent2D,
    pub max_coded_extent: vk::Extent2D,
    pub max_dpb_slots: u32,
    pub max_active_references: u32,
    pub std_header_version: vk::ExtensionProperties,
    /// In [`crate::types::StreamFormat::level`]'s units.
    pub max_level: u8,
}

/// H.264 `StdVideoH264LevelIdc` → `level_idc`.
const H264_LEVELS: [u8; 19] = [
    10, 11, 12, 13, 20, 21, 22, 30, 31, 32, 40, 41, 42, 50, 51, 52, 60, 61, 62,
];
/// H.265 `StdVideoH265LevelIdc` → `general_level_idc` (30 × level).
const H265_LEVELS: [u8; 13] = [30, 60, 63, 90, 93, 120, 123, 150, 153, 156, 180, 183, 186];

fn level_from_std(codec: Codec, level: u32) -> u8 {
    let index = level as usize;
    match codec {
        Codec::H264 => H264_LEVELS
            .get(index)
            .copied()
            .unwrap_or(*H264_LEVELS.last().unwrap_or(&62)),
        Codec::H265 => H265_LEVELS
            .get(index)
            .copied()
            .unwrap_or(*H265_LEVELS.last().unwrap_or(&186)),
        Codec::Av1 => u8::try_from(level.min(31)).unwrap_or(31),
    }
}

/// `vkGetPhysicalDeviceVideoCapabilitiesKHR` for `desc`; `None` when the
/// call fails (the profile is not supported).
pub(crate) fn profile_caps(
    fns: &ash::khr::video_queue::Instance,
    physical_device: vk::PhysicalDevice,
    desc: ProfileDesc,
) -> Option<ProfileCaps> {
    with_profile(desc, |info| {
        let mut h264 = vk::VideoDecodeH264CapabilitiesKHR::default();
        let mut h265 = vk::VideoDecodeH265CapabilitiesKHR::default();
        let mut av1 = vk::VideoDecodeAV1CapabilitiesKHR::default();
        let mut decode = vk::VideoDecodeCapabilitiesKHR::default();
        let caps = vk::VideoCapabilitiesKHR::default().push_next(&mut decode);
        let mut caps = match desc.codec {
            Codec::H264 => caps.push_next(&mut h264),
            Codec::H265 => caps.push_next(&mut h265),
            Codec::Av1 => caps.push_next(&mut av1),
        };
        // SAFETY: the profile and the capability chain are valid structures
        // of the extensions the physical device reports.
        let result = unsafe {
            (fns.fp().get_physical_device_video_capabilities_khr)(physical_device, info, &mut caps)
        };
        if result != vk::Result::SUCCESS {
            return None;
        }
        let flags = caps.flags;
        let bitstream_offset_alignment = caps.min_bitstream_buffer_offset_alignment.max(1);
        let bitstream_size_alignment = caps.min_bitstream_buffer_size_alignment.max(1);
        let granularity = caps.picture_access_granularity;
        let min_coded_extent = caps.min_coded_extent;
        let max_coded_extent = caps.max_coded_extent;
        let max_dpb_slots = caps.max_dpb_slots;
        let max_active_references = caps.max_active_reference_pictures;
        let std_header_version = caps.std_header_version;
        let max_level = match desc.codec {
            Codec::H264 => level_from_std(desc.codec, h264.max_level_idc),
            Codec::H265 => level_from_std(desc.codec, h265.max_level_idc),
            Codec::Av1 => level_from_std(desc.codec, av1.max_level),
        };
        Some(ProfileCaps {
            flags,
            decode_flags: decode.flags,
            bitstream_offset_alignment,
            bitstream_size_alignment,
            granularity,
            min_coded_extent,
            max_coded_extent,
            max_dpb_slots,
            max_active_references,
            std_header_version,
            max_level,
        })
    })
}

/// One entry of `vkGetPhysicalDeviceVideoFormatPropertiesKHR`, as plain
/// values.
#[derive(Clone, Copy, Debug)]
pub(crate) struct VideoFormat {
    pub format: vk::Format,
    pub tiling: vk::ImageTiling,
}

/// The formats `desc` supports for images with `usage`; `None` when the
/// query fails.
pub(crate) fn video_formats(
    fns: &ash::khr::video_queue::Instance,
    physical_device: vk::PhysicalDevice,
    desc: ProfileDesc,
    usage: vk::ImageUsageFlags,
) -> Option<Vec<VideoFormat>> {
    with_profile_list(desc, |list| {
        let format_info = vk::PhysicalDeviceVideoFormatInfoKHR::default()
            .image_usage(usage)
            .push_next(list);
        let mut count = 0u32;
        // SAFETY: valid query structures; a null array asks for the count.
        let result = unsafe {
            (fns.fp().get_physical_device_video_format_properties_khr)(
                physical_device,
                &format_info,
                &mut count,
                std::ptr::null_mut(),
            )
        };
        if result != vk::Result::SUCCESS {
            return None;
        }
        let mut props = vec![vk::VideoFormatPropertiesKHR::default(); count as usize];
        // SAFETY: `props` has room for `count` entries.
        let result = unsafe {
            (fns.fp().get_physical_device_video_format_properties_khr)(
                physical_device,
                &format_info,
                &mut count,
                props.as_mut_ptr(),
            )
        };
        if result != vk::Result::SUCCESS && result != vk::Result::INCOMPLETE {
            return None;
        }
        props.truncate(count as usize);
        Some(
            props
                .iter()
                .map(|p| VideoFormat {
                    format: p.format,
                    tiling: p.image_tiling,
                })
                .collect(),
        )
    })
}

/// The entry for `format` among `formats`, optimal tiling first.
pub(crate) fn pick_format(formats: &[VideoFormat], format: vk::Format) -> Option<VideoFormat> {
    formats
        .iter()
        .filter(|f| f.format == format)
        .min_by_key(|f| u8::from(f.tiling != vk::ImageTiling::OPTIMAL))
        .copied()
}

/// The image usages of decode outputs and DPB pictures for a profile
/// whose capabilities are `decode_flags`: `(output, dpb)`. With distinct
/// outputs the output is a video image of its own; with coinciding ones
/// the DPB picture is the decode output and the copy source.
pub(crate) fn usages(
    decode_flags: vk::VideoDecodeCapabilityFlagsKHR,
) -> (vk::ImageUsageFlags, vk::ImageUsageFlags) {
    if decode_flags.contains(vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_DISTINCT) {
        (
            vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_SRC,
            vk::ImageUsageFlags::VIDEO_DECODE_DPB_KHR,
        )
    } else {
        let dpb = vk::ImageUsageFlags::VIDEO_DECODE_DPB_KHR
            | vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR
            | vk::ImageUsageFlags::TRANSFER_SRC;
        (dpb, dpb)
    }
}

/// The profiles the crate decodes (device.rs module docs).
pub(crate) const CANDIDATES: [(Codec, u8, u8); 8] = [
    (Codec::H264, 66, 8),
    (Codec::H264, 77, 8),
    (Codec::H264, 100, 8),
    (Codec::H264, H264_PROFILE_HIGH_10, 10),
    (Codec::H265, 1, 8),
    (Codec::H265, 2, 10),
    (Codec::Av1, 0, 8),
    (Codec::Av1, 0, 10),
];

/// The support entry of one candidate profile, `None` when the device
/// cannot decode it.
pub(crate) fn query_profile(
    fns: &ash::khr::video_queue::Instance,
    physical_device: vk::PhysicalDevice,
    codec: Codec,
    profile: u8,
    bit_depth: u8,
) -> Option<ProfileSupport> {
    // AV1: with film grain application when the device has it.
    let attempts: &[bool] = if codec == Codec::Av1 {
        &[true, false]
    } else {
        &[false]
    };
    for &film_grain in attempts {
        let desc = ProfileDesc {
            codec,
            profile,
            bit_depth,
            film_grain,
        };
        let Some(caps) = profile_caps(fns, physical_device, desc) else {
            continue;
        };
        let (output_usage, dpb_usage) = usages(caps.decode_flags);
        let target = planar_format(bit_depth);
        let Some(output) = video_formats(fns, physical_device, desc, output_usage)
            .and_then(|formats| pick_format(&formats, target))
        else {
            continue;
        };
        let Some(dpb) = video_formats(fns, physical_device, desc, dpb_usage)
            .and_then(|formats| pick_format(&formats, target))
        else {
            continue;
        };
        return Some(ProfileSupport {
            codec,
            profile,
            bit_depth,
            max_level: caps.max_level,
            min_coded_extent: (caps.min_coded_extent.width, caps.min_coded_extent.height),
            max_coded_extent: (caps.max_coded_extent.width, caps.max_coded_extent.height),
            max_dpb_slots: caps.max_dpb_slots,
            max_active_references: caps.max_active_references,
            output_format: output.format,
            dpb_format: dpb.format,
            coincide: caps
                .decode_flags
                .contains(vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_COINCIDE),
            distinct: caps
                .decode_flags
                .contains(vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_DISTINCT),
            separate_reference_images: caps
                .flags
                .contains(vk::VideoCapabilityFlagsKHR::SEPARATE_REFERENCE_IMAGES),
            film_grain,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn std_levels_map_to_bitstream_units() {
        // StdVideoH264LevelIdc 0 is 1.0, 15 is 5.2, 18 is 6.2.
        assert_eq!(level_from_std(Codec::H264, 0), 10);
        assert_eq!(level_from_std(Codec::H264, 15), 52);
        assert_eq!(level_from_std(Codec::H264, 18), 62);
        // StdVideoH265LevelIdc 11 is 6.1: general_level_idc 183.
        assert_eq!(level_from_std(Codec::H265, 11), 183);
        assert_eq!(level_from_std(Codec::H265, 0), 30);
        // StdVideoAV1Level is seq_level_idx (7.3 is 23).
        assert_eq!(level_from_std(Codec::Av1, 23), 23);
    }

    #[test]
    fn coinciding_outputs_are_dpb_pictures() {
        let (output, dpb) = usages(vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_COINCIDE);
        assert_eq!(output, dpb);
        assert!(dpb.contains(vk::ImageUsageFlags::TRANSFER_SRC));
        let (output, dpb) = usages(
            vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_DISTINCT
                | vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_COINCIDE,
        );
        assert!(output.contains(vk::ImageUsageFlags::SAMPLED));
        assert_eq!(dpb, vk::ImageUsageFlags::VIDEO_DECODE_DPB_KHR);
    }
}
