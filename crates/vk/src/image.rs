//! HyperTK, no upstream counterpart: images (optimal, or with DRM format
//! modifiers for dmabuf export and import), buffers and dmabuf descriptions.

use std::io;
use std::os::fd::{AsFd, AsRawFd, IntoRawFd, OwnedFd};

use ash::vk;

use crate::context::Context;
use crate::error::{Error, Result};
use crate::format::{self, DRM_FORMAT_MOD_LINEAR};
use crate::memory::{self, Allocation, MappedPtr, ResourceKind};

/// One plane of a dmabuf.
#[derive(Debug)]
pub struct DmabufPlane {
    /// The dmabuf fd (each plane owns one; planes may share a buffer).
    pub fd: OwnedFd,
    /// Byte offset of the plane.
    pub offset: u32,
    /// Row pitch in bytes.
    pub stride: u32,
}

/// A dmabuf-backed image, as `zwp_linux_buffer_params_v1` describes it.
#[derive(Debug)]
pub struct Dmabuf {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// DRM fourcc.
    pub fourcc: u32,
    /// DRM format modifier.
    pub modifier: u64,
    /// The planes, in order.
    pub planes: Vec<DmabufPlane>,
}

impl Dmabuf {
    /// Duplicates every plane's fd.
    pub fn try_clone(&self) -> io::Result<Dmabuf> {
        let planes = self
            .planes
            .iter()
            .map(|p| {
                Ok(DmabufPlane {
                    fd: p.fd.try_clone()?,
                    offset: p.offset,
                    stride: p.stride,
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        Ok(Dmabuf {
            width: self.width,
            height: self.height,
            fourcc: self.fourcc,
            modifier: self.modifier,
            planes,
        })
    }
}

/// How to create an [`Image`].
#[derive(Clone, Debug)]
pub struct ImageDesc {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Format.
    pub format: vk::Format,
    /// Usage (color attachment, sampled, transfer, ...).
    pub usage: vk::ImageUsageFlags,
    /// Candidate DRM modifiers (the driver picks one,
    /// `VkImageDrmFormatModifierListCreateInfoEXT`); empty: optimal tiling.
    /// Without `VK_EXT_image_drm_format_modifier`, a list that contains
    /// `DRM_FORMAT_MOD_LINEAR` gives a linear image.
    pub modifiers: Vec<u64>,
    /// Allocates exportable dmabuf memory (requires `modifiers`).
    pub exportable: bool,
    /// Linear, host-visible, mapped memory (the `wl_shm` path and
    /// readbacks); excludes `modifiers`.
    pub host_visible: bool,
    /// Mip levels (1 for render targets).
    pub mip_levels: u32,
}

/// The memory behind an image.
enum ImageMemory {
    /// Suballocated.
    Sub(Allocation),
    /// Own memory objects (dedicated, exported or imported; one per plane
    /// for disjoint imports).
    Own(Vec<vk::DeviceMemory>),
}

/// A Vulkan image with its memory and a full-image view. Destroyed on drop
/// (the owner keeps it alive until the GPU is done with it).
pub struct Image {
    /// The image.
    pub raw: vk::Image,
    /// A 2D color view of all mip levels.
    pub view: vk::ImageView,
    /// Format.
    pub format: vk::Format,
    /// Size.
    pub extent: vk::Extent2D,
    /// The DRM modifier the driver chose, for modifier images.
    pub modifier: Option<u64>,
    /// Mip levels.
    pub mip_levels: u32,
    memory: Option<ImageMemory>,
    /// Mapped pixels and row pitch (host-visible images).
    mapped: Option<(MappedPtr, usize, usize)>,
    /// Memory planes (modifier images).
    plane_count: u32,
    /// Whether the memory can be exported as a dmabuf.
    exportable: bool,
    /// Whether the image was created with `DRM_FORMAT_MODIFIER_EXT` tiling
    /// (else linear for the dmabuf fallback).
    modifier_tiling: bool,
    _ctx: Context,
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Image")
            .field("raw", &self.raw)
            .field("format", &self.format)
            .field("extent", &self.extent)
            .field("modifier", &self.modifier)
            .finish()
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        let device = self._ctx.device();
        // SAFETY: the owner guarantees the GPU no longer uses the image
        // (documented on the type); the handles were created from `device`.
        unsafe {
            device.destroy_image_view(self.view, None);
            device.destroy_image(self.raw, None);
        }
        match self.memory.take() {
            Some(ImageMemory::Sub(a)) => self._ctx.free(a),
            Some(ImageMemory::Own(memories)) => {
                for m in memories {
                    // SAFETY: the image that used the memory is destroyed.
                    unsafe { device.free_memory(m, None) };
                }
            }
            None => {}
        }
    }
}

fn color_range(mip_levels: u32) -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: 0,
        level_count: mip_levels,
        base_array_layer: 0,
        layer_count: 1,
    }
}

/// The aspect of memory plane `i`.
fn memory_plane_aspect(i: usize) -> vk::ImageAspectFlags {
    [
        vk::ImageAspectFlags::MEMORY_PLANE_0_EXT,
        vk::ImageAspectFlags::MEMORY_PLANE_1_EXT,
        vk::ImageAspectFlags::MEMORY_PLANE_2_EXT,
        vk::ImageAspectFlags::MEMORY_PLANE_3_EXT,
    ][i]
}

/// Creates the full-image colour view of `raw`.
fn finish_image(
    ctx: &Context,
    raw: vk::Image,
    format: vk::Format,
    mip_levels: u32,
) -> Result<vk::ImageView> {
    let info = vk::ImageViewCreateInfo::default()
        .image(raw)
        .view_type(vk::ImageViewType::TYPE_2D)
        .format(format)
        .subresource_range(color_range(mip_levels));
    // SAFETY: `raw` is a bound image of this device.
    Ok(unsafe { ctx.device().create_image_view(&info, None)? })
}

impl Image {
    /// Creates an image.
    pub fn new(ctx: &Context, desc: &ImageDesc) -> Result<Image> {
        if desc.width == 0 || desc.height == 0 {
            return Err(Error::Unsupported("an image needs a non-zero size".into()));
        }
        let mip_levels = desc.mip_levels.max(1);
        let extent = vk::Extent2D {
            width: desc.width,
            height: desc.height,
        };
        if desc.host_visible {
            Image::new_host_visible(ctx, desc, extent)
        } else if !desc.modifiers.is_empty() {
            Image::new_with_modifiers(ctx, desc, extent)
        } else {
            if desc.exportable {
                return Err(Error::Unsupported(
                    "exportable images need a modifier list".into(),
                ));
            }
            Image::new_optimal(ctx, desc, extent, mip_levels)
        }
    }

    fn base_info(desc: &ImageDesc, mip_levels: u32) -> vk::ImageCreateInfo<'static> {
        vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(desc.format)
            .extent(vk::Extent3D {
                width: desc.width,
                height: desc.height,
                depth: 1,
            })
            .mip_levels(mip_levels)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .usage(desc.usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
    }

    /// Creates an image and binds suballocated memory to it.
    fn create_suballocated(
        ctx: &Context,
        info: &vk::ImageCreateInfo<'_>,
        required: vk::MemoryPropertyFlags,
        preferred: vk::MemoryPropertyFlags,
        kind: ResourceKind,
    ) -> Result<(vk::Image, Allocation)> {
        let device = ctx.device();
        // SAFETY: valid creation info for this device.
        let raw = unsafe { device.create_image(info, None)? };
        // SAFETY: `raw` is a live image of this device.
        let requirements = unsafe { device.get_image_memory_requirements(raw) };
        let allocation = match ctx.allocate(requirements, required, preferred, kind) {
            Ok(a) => a,
            Err(e) => {
                // SAFETY: the image is unused.
                unsafe { device.destroy_image(raw, None) };
                return Err(e);
            }
        };
        // SAFETY: the range satisfies the image's requirements.
        if let Err(e) =
            unsafe { device.bind_image_memory(raw, allocation.memory, allocation.offset) }
        {
            // SAFETY: the image is unused.
            unsafe { device.destroy_image(raw, None) };
            ctx.free(allocation);
            return Err(e.into());
        }
        Ok((raw, allocation))
    }

    fn new_optimal(
        ctx: &Context,
        desc: &ImageDesc,
        extent: vk::Extent2D,
        mip_levels: u32,
    ) -> Result<Image> {
        let info = Image::base_info(desc, mip_levels).tiling(vk::ImageTiling::OPTIMAL);
        let (raw, allocation) = Image::create_suballocated(
            ctx,
            &info,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
            vk::MemoryPropertyFlags::empty(),
            ResourceKind::Optimal,
        )?;
        let view = match finish_image(ctx, raw, desc.format, mip_levels) {
            Ok(v) => v,
            Err(e) => {
                // SAFETY: the image is unused.
                unsafe { ctx.device().destroy_image(raw, None) };
                ctx.free(allocation);
                return Err(e);
            }
        };
        Ok(Image {
            raw,
            view,
            format: desc.format,
            extent,
            modifier: None,
            mip_levels,
            memory: Some(ImageMemory::Sub(allocation)),
            mapped: None,
            plane_count: 1,
            exportable: false,
            modifier_tiling: false,
            _ctx: ctx.clone(),
        })
    }

    fn new_host_visible(ctx: &Context, desc: &ImageDesc, extent: vk::Extent2D) -> Result<Image> {
        if !desc.modifiers.is_empty() || desc.exportable {
            return Err(Error::Unsupported(
                "host-visible images take no modifiers and are not exportable".into(),
            ));
        }
        let info = Image::base_info(desc, 1).tiling(vk::ImageTiling::LINEAR);
        let (raw, allocation) = Image::create_suballocated(
            ctx,
            &info,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            vk::MemoryPropertyFlags::HOST_CACHED,
            ResourceKind::Linear,
        )?;
        let subresource = vk::ImageSubresource {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            mip_level: 0,
            array_layer: 0,
        };
        // SAFETY: `raw` is a linear image of this device.
        let layout = unsafe { ctx.device().get_image_subresource_layout(raw, subresource) };
        let base = allocation.mapped.expect("host-visible memory is mapped");
        // SAFETY: the subresource lies inside the allocation.
        let pixels = MappedPtr(unsafe {
            std::ptr::NonNull::new_unchecked(base.0.as_ptr().add(layout.offset as usize))
        });
        let len = (layout.row_pitch * u64::from(desc.height))
            .min(allocation.size.saturating_sub(layout.offset)) as usize;
        let view = match finish_image(ctx, raw, desc.format, 1) {
            Ok(v) => v,
            Err(e) => {
                // SAFETY: the image is unused.
                unsafe { ctx.device().destroy_image(raw, None) };
                ctx.free(allocation);
                return Err(e);
            }
        };
        Ok(Image {
            raw,
            view,
            format: desc.format,
            extent,
            modifier: None,
            mip_levels: 1,
            memory: Some(ImageMemory::Sub(allocation)),
            mapped: Some((pixels, len, layout.row_pitch as usize)),
            plane_count: 1,
            exportable: false,
            modifier_tiling: false,
            _ctx: ctx.clone(),
        })
    }

    fn new_with_modifiers(ctx: &Context, desc: &ImageDesc, extent: vk::Extent2D) -> Result<Image> {
        let exts = ctx.extensions();
        if desc.exportable && !exts.dmabuf {
            return Err(Error::Missing(
                "VK_EXT_external_memory_dma_buf (exportable images)".into(),
            ));
        }
        let modifier_tiling = exts.drm_format_modifier;
        if !modifier_tiling && !desc.modifiers.contains(&DRM_FORMAT_MOD_LINEAR) {
            return Err(Error::Missing(
                "VK_EXT_image_drm_format_modifier (and LINEAR is not a candidate)".into(),
            ));
        }
        let device = ctx.device();
        let mut list = vk::ImageDrmFormatModifierListCreateInfoEXT::default()
            .drm_format_modifiers(&desc.modifiers);
        let mut external = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let mut info = Image::base_info(desc, 1);
        if modifier_tiling {
            info = info
                .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
                .push_next(&mut list);
        } else {
            info = info.tiling(vk::ImageTiling::LINEAR);
        }
        if desc.exportable {
            info = info.push_next(&mut external);
        }
        // SAFETY: valid creation info; the modifier list and external info
        // are chained only when their extensions are enabled.
        let raw = unsafe { device.create_image(&info, None)? };
        let destroy = |e: Error| {
            // SAFETY: the image is unused.
            unsafe { device.destroy_image(raw, None) };
            e
        };

        let (modifier, plane_count) = if modifier_tiling {
            let loader = ctx.drm_format_modifier().expect("extension enabled");
            let mut props = vk::ImageDrmFormatModifierPropertiesEXT::default();
            // SAFETY: `raw` has DRM_FORMAT_MODIFIER_EXT tiling.
            unsafe { loader.get_image_drm_format_modifier_properties(raw, &mut props) }
                .map_err(|e| destroy(e.into()))?;
            let modifier = props.drm_format_modifier;
            let plane_count = ctx
                .format_modifiers(desc.format, vk::FormatFeatureFlags2::empty())
                .iter()
                .find(|m| m.modifier == modifier)
                .map_or(1, |m| m.plane_count.max(1));
            (modifier, plane_count)
        } else {
            (DRM_FORMAT_MOD_LINEAR, 1)
        };

        // Dedicated, own memory (exportable as a whole).
        let mut dedicated_reqs = vk::MemoryDedicatedRequirements::default();
        let mut reqs2 = vk::MemoryRequirements2::default().push_next(&mut dedicated_reqs);
        let reqs_info = vk::ImageMemoryRequirementsInfo2::default().image(raw);
        // SAFETY: `raw` is a live, non-disjoint image.
        unsafe { device.get_image_memory_requirements2(&reqs_info, &mut reqs2) };
        let requirements = reqs2.memory_requirements;
        let type_index = ctx
            .allocator()
            .find_type(
                requirements.memory_type_bits,
                vk::MemoryPropertyFlags::empty(),
                vk::MemoryPropertyFlags::DEVICE_LOCAL,
            )
            .ok_or_else(|| {
                destroy(Error::Unsupported(
                    "no memory type for a modifier image".into(),
                ))
            })?;
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(raw);
        let mut export = vk::ExportMemoryAllocateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let mut alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(type_index)
            .push_next(&mut dedicated);
        if desc.exportable {
            alloc = alloc.push_next(&mut export);
        }
        // SAFETY: valid allocation info for this device.
        let memory =
            unsafe { device.allocate_memory(&alloc, None) }.map_err(|e| destroy(e.into()))?;
        // SAFETY: dedicated memory of the right size and type for `raw`.
        if let Err(e) = unsafe { device.bind_image_memory(raw, memory, 0) } {
            // SAFETY: the memory is unused.
            unsafe { device.free_memory(memory, None) };
            return Err(destroy(e.into()));
        }
        let view = match finish_image(ctx, raw, desc.format, 1) {
            Ok(v) => v,
            Err(e) => {
                // SAFETY: the memory's image is destroyed right after.
                unsafe { device.free_memory(memory, None) };
                return Err(destroy(e));
            }
        };
        Ok(Image {
            raw,
            view,
            format: desc.format,
            extent,
            modifier: Some(modifier),
            mip_levels: 1,
            memory: Some(ImageMemory::Own(vec![memory])),
            mapped: None,
            plane_count,
            exportable: desc.exportable,
            modifier_tiling,
            _ctx: ctx.clone(),
        })
    }

    /// Imports a dmabuf (`VkImageDrmFormatModifierExplicitCreateInfoEXT`,
    /// `VkImportMemoryFdInfoKHR` per plane; the fds are duplicated).
    /// Without `VK_EXT_image_drm_format_modifier`, only single-plane linear
    /// dmabufs whose stride matches the driver's linear layout import.
    pub fn import_dmabuf(
        ctx: &Context,
        dmabuf: &Dmabuf,
        usage: vk::ImageUsageFlags,
    ) -> Result<Image> {
        let exts = ctx.extensions();
        let memory_fd = ctx
            .external_memory_fd()
            .ok_or_else(|| Error::Missing("VK_EXT_external_memory_dma_buf".into()))?;
        let info_fmt = format::format_info(dmabuf.fourcc)
            .ok_or_else(|| Error::Unsupported(format!("DRM format {:#010x}", dmabuf.fourcc)))?;
        if dmabuf.planes.is_empty() || dmabuf.planes.len() > 4 {
            return Err(Error::Unsupported(format!(
                "a dmabuf with {} planes",
                dmabuf.planes.len()
            )));
        }
        let modifier_tiling = exts.drm_format_modifier;
        if !modifier_tiling
            && (dmabuf.modifier != DRM_FORMAT_MOD_LINEAR || dmabuf.planes.len() != 1)
        {
            return Err(Error::Missing(
                "VK_EXT_image_drm_format_modifier (non-linear dmabuf)".into(),
            ));
        }
        // Planes in different buffers make a disjoint image.
        let disjoint = dmabuf.planes.len() > 1 && {
            let first = rustix::fs::fstat(&dmabuf.planes[0].fd).map_err(io::Error::from)?;
            let mut differ = false;
            for p in &dmabuf.planes[1..] {
                let s = rustix::fs::fstat(&p.fd).map_err(io::Error::from)?;
                differ |= s.st_ino != first.st_ino || s.st_dev != first.st_dev;
            }
            differ
        };

        let device = ctx.device();
        let layouts: Vec<vk::SubresourceLayout> = dmabuf
            .planes
            .iter()
            .map(|p| vk::SubresourceLayout {
                offset: u64::from(p.offset),
                size: 0,
                row_pitch: u64::from(p.stride),
                array_pitch: 0,
                depth_pitch: 0,
            })
            .collect();
        let mut explicit = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
            .drm_format_modifier(dmabuf.modifier)
            .plane_layouts(&layouts);
        let mut external = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let desc = ImageDesc {
            width: dmabuf.width,
            height: dmabuf.height,
            format: info_fmt.vk_format,
            usage,
            modifiers: Vec::new(),
            exportable: false,
            host_visible: false,
            mip_levels: 1,
        };
        let mut info = Image::base_info(&desc, 1).push_next(&mut external);
        if modifier_tiling {
            info = info
                .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
                .push_next(&mut explicit);
        } else {
            info = info.tiling(vk::ImageTiling::LINEAR);
        }
        if disjoint {
            info = info.flags(vk::ImageCreateFlags::DISJOINT);
        }
        // SAFETY: valid creation info; chained structures belong to enabled
        // extensions.
        let raw = unsafe { device.create_image(&info, None)? };
        let mut memories: Vec<vk::DeviceMemory> = Vec::new();
        let cleanup = |memories: &[vk::DeviceMemory], e: Error| {
            // SAFETY: nothing uses the image or the memory yet.
            unsafe {
                device.destroy_image(raw, None);
                for &m in memories {
                    device.free_memory(m, None);
                }
            }
            e
        };

        if !modifier_tiling {
            let subresource = vk::ImageSubresource {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                mip_level: 0,
                array_layer: 0,
            };
            // SAFETY: `raw` is a linear image.
            let layout = unsafe { device.get_image_subresource_layout(raw, subresource) };
            if layout.row_pitch != u64::from(dmabuf.planes[0].stride)
                || dmabuf.planes[0].offset != 0
            {
                return Err(cleanup(
                    &memories,
                    Error::Unsupported(format!(
                        "linear dmabuf stride {} offset {} (the driver needs stride {} at 0)",
                        dmabuf.planes[0].stride, dmabuf.planes[0].offset, layout.row_pitch
                    )),
                ));
            }
        }

        let memory_count = if disjoint { dmabuf.planes.len() } else { 1 };
        for i in 0..memory_count {
            let fd = match dmabuf.planes[i].fd.try_clone() {
                Ok(fd) => fd,
                Err(e) => return Err(cleanup(&memories, e.into())),
            };
            let mut fd_props = vk::MemoryFdPropertiesKHR::default();
            // SAFETY: `fd` is a dmabuf fd that stays open during the call.
            if let Err(e) = unsafe {
                memory_fd.get_memory_fd_properties(
                    vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
                    fd.as_raw_fd(),
                    &mut fd_props,
                )
            } {
                return Err(cleanup(&memories, e.into()));
            }
            let mut plane_info = vk::ImagePlaneMemoryRequirementsInfo::default()
                .plane_aspect(memory_plane_aspect(i));
            let mut reqs_info = vk::ImageMemoryRequirementsInfo2::default().image(raw);
            if disjoint {
                reqs_info = reqs_info.push_next(&mut plane_info);
            }
            let mut reqs2 = vk::MemoryRequirements2::default();
            // SAFETY: valid query; the plane info only for disjoint images.
            unsafe { device.get_image_memory_requirements2(&reqs_info, &mut reqs2) };
            let requirements = reqs2.memory_requirements;
            let Some(type_index) = ctx.allocator().find_type(
                requirements.memory_type_bits & fd_props.memory_type_bits,
                vk::MemoryPropertyFlags::empty(),
                vk::MemoryPropertyFlags::DEVICE_LOCAL,
            ) else {
                return Err(cleanup(
                    &memories,
                    Error::Unsupported("no memory type can import the dmabuf".into()),
                ));
            };
            let mut import = vk::ImportMemoryFdInfoKHR::default()
                .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
                .fd(fd.as_raw_fd());
            let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(raw);
            let mut alloc = vk::MemoryAllocateInfo::default()
                .allocation_size(requirements.size)
                .memory_type_index(type_index)
                .push_next(&mut import);
            if !disjoint {
                alloc = alloc.push_next(&mut dedicated);
            }
            // SAFETY: valid import; on success the driver owns the fd.
            match unsafe { device.allocate_memory(&alloc, None) } {
                Ok(m) => {
                    // Ownership of the fd moved to the driver.
                    let _ = fd.into_raw_fd();
                    memories.push(m);
                }
                Err(e) => return Err(cleanup(&memories, e.into())),
            }
        }

        let mut plane_infos: Vec<vk::BindImagePlaneMemoryInfo> = (0..memory_count)
            .map(|i| vk::BindImagePlaneMemoryInfo::default().plane_aspect(memory_plane_aspect(i)))
            .collect();
        let binds: Vec<vk::BindImageMemoryInfo> = memories
            .iter()
            .zip(plane_infos.iter_mut())
            .map(|(&m, plane)| {
                let bind = vk::BindImageMemoryInfo::default().image(raw).memory(m);
                if disjoint {
                    bind.push_next(plane)
                } else {
                    bind
                }
            })
            .collect();
        // SAFETY: each memory was imported for (a plane of) `raw`.
        if let Err(e) = unsafe { device.bind_image_memory2(&binds) } {
            return Err(cleanup(&memories, e.into()));
        }
        let view = match finish_image(ctx, raw, info_fmt.vk_format, 1) {
            Ok(v) => v,
            Err(e) => return Err(cleanup(&memories, e)),
        };
        Ok(Image {
            raw,
            view,
            format: info_fmt.vk_format,
            extent: vk::Extent2D {
                width: dmabuf.width,
                height: dmabuf.height,
            },
            modifier: Some(dmabuf.modifier),
            mip_levels: 1,
            memory: Some(ImageMemory::Own(memories)),
            mapped: None,
            plane_count: dmabuf.planes.len() as u32,
            exportable: false,
            modifier_tiling,
            _ctx: ctx.clone(),
        })
    }

    /// Exports an `exportable` image as a dmabuf (fd per plane, offsets and
    /// strides from `vkGetImageSubresourceLayout` on the memory planes). The
    /// fourcc is the alpha format of the image's `VkFormat`; callers
    /// presenting an opaque format replace it.
    pub fn export_dmabuf(&self) -> Result<Dmabuf> {
        if !self.exportable {
            return Err(Error::Unsupported(
                "the image was not created exportable".into(),
            ));
        }
        let memory_fd = self
            ._ctx
            .external_memory_fd()
            .ok_or_else(|| Error::Missing("VK_EXT_external_memory_dma_buf".into()))?;
        let Some(ImageMemory::Own(memories)) = &self.memory else {
            return Err(Error::Unsupported("the image has no own memory".into()));
        };
        let get_info = vk::MemoryGetFdInfoKHR::default()
            .memory(memories[0])
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        // SAFETY: the memory was allocated exportable as a dmabuf.
        let raw_fd = unsafe { memory_fd.get_memory_fd(&get_info)? };
        // SAFETY: the driver returned a new fd that we own.
        let fd = unsafe { <OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(raw_fd) };
        let fourcc = format::fourcc_for_vk_format(self.format)
            .ok_or_else(|| Error::Unsupported(format!("no DRM format for {:?}", self.format)))?;
        let mut planes = Vec::with_capacity(self.plane_count as usize);
        for i in 0..self.plane_count as usize {
            let aspect = if self.modifier_tiling {
                memory_plane_aspect(i)
            } else {
                vk::ImageAspectFlags::COLOR
            };
            let subresource = vk::ImageSubresource {
                aspect_mask: aspect,
                mip_level: 0,
                array_layer: 0,
            };
            // SAFETY: the aspect is a memory plane of the image's modifier.
            let layout = unsafe {
                self._ctx
                    .device()
                    .get_image_subresource_layout(self.raw, subresource)
            };
            let plane_fd = if i == 0 {
                fd.try_clone()?
            } else {
                rustix::io::fcntl_dupfd_cloexec(fd.as_fd(), 0).map_err(io::Error::from)?
            };
            planes.push(DmabufPlane {
                fd: plane_fd,
                offset: layout.offset as u32,
                stride: layout.row_pitch as u32,
            });
        }
        Ok(Dmabuf {
            width: self.extent.width,
            height: self.extent.height,
            fourcc,
            modifier: self.modifier.unwrap_or(DRM_FORMAT_MOD_LINEAR),
            planes,
        })
    }

    /// For `host_visible` images: the mapped pixels and row pitch.
    pub fn mapped(&self) -> Option<(&[u8], usize)> {
        self.mapped.map(|(p, len, pitch)| {
            // SAFETY: the mapping covers `len` bytes for the image's
            // lifetime; GPU writes are synchronised by the caller (fences).
            (
                unsafe { std::slice::from_raw_parts(p.0.as_ptr(), len) },
                pitch,
            )
        })
    }

    /// The context the image belongs to.
    pub fn context(&self) -> &Context {
        &self._ctx
    }
}

/// A Vulkan buffer with its memory; host-visible buffers stay mapped.
/// Destroyed on drop.
pub struct Buffer {
    /// The buffer.
    pub raw: vk::Buffer,
    /// Size in bytes.
    pub size: u64,
    allocation: Option<Allocation>,
    device_address: bool,
    _ctx: Context,
}

impl std::fmt::Debug for Buffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Buffer")
            .field("raw", &self.raw)
            .field("size", &self.size)
            .finish()
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: the owner guarantees the GPU no longer uses the buffer.
        unsafe { self._ctx.device().destroy_buffer(self.raw, None) };
        if let Some(a) = self.allocation.take() {
            self._ctx.free(a);
        }
    }
}

impl Buffer {
    /// Creates a buffer; `host_visible` gives coherent mapped memory.
    pub fn new(
        ctx: &Context,
        size: u64,
        usage: vk::BufferUsageFlags,
        host_visible: bool,
    ) -> Result<Buffer> {
        if size == 0 {
            return Err(Error::Unsupported("a buffer needs a non-zero size".into()));
        }
        let device = ctx.device();
        let info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        // SAFETY: valid creation info.
        let raw = unsafe { device.create_buffer(&info, None)? };
        // SAFETY: `raw` is a live buffer.
        let requirements = unsafe { device.get_buffer_memory_requirements(raw) };
        let (required, preferred) = if host_visible {
            (
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
                vk::MemoryPropertyFlags::HOST_CACHED,
            )
        } else {
            (
                vk::MemoryPropertyFlags::DEVICE_LOCAL,
                vk::MemoryPropertyFlags::empty(),
            )
        };
        let allocation = match ctx.allocate(requirements, required, preferred, ResourceKind::Linear)
        {
            Ok(a) => a,
            Err(e) => {
                // SAFETY: the buffer is unused.
                unsafe { device.destroy_buffer(raw, None) };
                return Err(e);
            }
        };
        // SAFETY: the range satisfies the buffer's requirements.
        if let Err(e) =
            unsafe { device.bind_buffer_memory(raw, allocation.memory, allocation.offset) }
        {
            // SAFETY: the buffer is unused.
            unsafe { device.destroy_buffer(raw, None) };
            ctx.free(allocation);
            return Err(e.into());
        }
        Ok(Buffer {
            raw,
            size,
            allocation: Some(allocation),
            device_address: ctx.buffer_device_address()
                && usage.contains(vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS),
            _ctx: ctx.clone(),
        })
    }

    fn mapped_range(&self, offset: u64, len: usize) -> *mut u8 {
        let allocation = self.allocation.as_ref().expect("live buffer");
        let mapped = allocation
            .mapped
            .expect("Buffer::write/read on a buffer that is not host-visible");
        let end = offset
            .checked_add(len as u64)
            .expect("buffer range overflows");
        assert!(
            end <= self.size,
            "buffer range {offset}..{end} out of bounds (size {})",
            self.size
        );
        memory::ptr(mapped)
            .cast::<u8>()
            .wrapping_add(offset as usize)
    }

    /// Copies `data` into a host-visible buffer at `offset`. Panics when
    /// the buffer is not host-visible or the range is out of bounds.
    pub fn write(&self, offset: u64, data: &[u8]) {
        let dst = self.mapped_range(offset, data.len());
        // SAFETY: the range was checked to lie in the mapped buffer; the
        // caller synchronises with GPU access.
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len()) };
    }

    /// Copies from a host-visible buffer into `out`.
    pub fn read(&self, offset: u64, out: &mut [u8]) {
        let src = self.mapped_range(offset, out.len());
        // SAFETY: as in `write`.
        unsafe { std::ptr::copy_nonoverlapping(src, out.as_mut_ptr(), out.len()) };
    }

    /// `vkGetBufferDeviceAddress` (buffers created with
    /// `SHADER_DEVICE_ADDRESS` on a device with `bufferDeviceAddress`; 0
    /// otherwise).
    pub fn device_address(&self) -> vk::DeviceAddress {
        if !self.device_address {
            return 0;
        }
        let info = vk::BufferDeviceAddressInfo::default().buffer(self.raw);
        // SAFETY: the buffer was created with SHADER_DEVICE_ADDRESS and the
        // feature (and the allocation flag) is enabled.
        unsafe { self._ctx.device().get_buffer_device_address(&info) }
    }
}
