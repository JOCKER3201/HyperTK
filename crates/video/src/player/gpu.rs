// HyperTK, no upstream counterpart: Vulkan helpers of the player on the
// video device (semaphores, sync files, buffers, dmabuf imports), written
// from the Vulkan specification (VK_KHR_external_semaphore_fd,
// VK_EXT_external_memory_dma_buf, VK_EXT_image_drm_format_modifier).
// hyperwm-vulkan has the same for the main context; the video device is a
// second `VkDevice`, so the player keeps its own. Owner: video-player.
//! Video-device resources of the player: timeline and binary semaphores,
//! sync-file import and export, buffers, and conversion targets imported
//! from dmabufs of the main context.

use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};

use hypertk_present::drm::DRM_FORMAT_MOD_LINEAR;
use hyperwm_vulkan::{Dmabuf, vk};

use crate::decode::VideoDevice;
use crate::error::Error;

/// A timeline semaphore of `device` starting at 0.
pub(crate) fn create_timeline(device: &VideoDevice) -> Result<vk::Semaphore, Error> {
    let mut kind = vk::SemaphoreTypeCreateInfo::default()
        .semaphore_type(vk::SemaphoreType::TIMELINE)
        .initial_value(0);
    let info = vk::SemaphoreCreateInfo::default().push_next(&mut kind);
    // SAFETY: valid creation info; timeline semaphores are a required
    // feature of the video device.
    Ok(unsafe { device.device().create_semaphore(&info, None) }?)
}

/// A binary semaphore of `device`, importable and exportable as a sync file
/// when `external`.
pub(crate) fn create_binary(device: &VideoDevice, external: bool) -> Result<vk::Semaphore, Error> {
    let mut export = vk::ExportSemaphoreCreateInfo::default()
        .handle_types(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
    let mut info = vk::SemaphoreCreateInfo::default();
    if external {
        info = info.push_next(&mut export);
    }
    // SAFETY: valid creation info; the export structure only with the
    // external semaphore extension enabled (checked by the callers).
    Ok(unsafe { device.device().create_semaphore(&info, None) }?)
}

/// Makes `semaphore` (binary, unsignalled, not waited on) wait for the
/// sync file `fd` (a temporary import: after the wait it is unsignalled
/// again).
pub(crate) fn import_sync_file(
    device: &VideoDevice,
    semaphore: vk::Semaphore,
    fd: OwnedFd,
) -> Result<(), Error> {
    let fns = device
        .external_semaphore_fd()
        .ok_or_else(|| Error::Unsupported("sync-file import on the video device".into()))?;
    let info = vk::ImportSemaphoreFdInfoKHR::default()
        .semaphore(semaphore)
        .flags(vk::SemaphoreImportFlags::TEMPORARY)
        .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD)
        .fd(fd.as_raw_fd());
    // SAFETY: `semaphore` belongs to the device and has no pending
    // operation; on success the driver owns the fd.
    unsafe { fns.import_semaphore_fd(&info) }?;
    let _ = fd.into_raw_fd();
    Ok(())
}

/// The sync file of `semaphore`'s pending signal (submitted just before);
/// `None` when the driver reports it signalled already (fd −1).
pub(crate) fn export_sync_file(
    device: &VideoDevice,
    semaphore: vk::Semaphore,
) -> Result<Option<OwnedFd>, Error> {
    let fns = device
        .external_semaphore_fd()
        .ok_or_else(|| Error::Unsupported("sync-file export on the video device".into()))?;
    let info = vk::SemaphoreGetFdInfoKHR::default()
        .semaphore(semaphore)
        .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
    // SAFETY: the semaphore was created exportable and a signal operation
    // on it was submitted.
    let fd = unsafe { fns.get_semaphore_fd(&info) }?;
    if fd < 0 {
        return Ok(None);
    }
    // SAFETY: the driver returned a new fd that we own.
    Ok(Some(unsafe { OwnedFd::from_raw_fd(fd) }))
}

/// A buffer of the video device with its own memory.
pub(crate) struct GpuBuffer {
    pub buffer: vk::Buffer,
    pub memory: vk::DeviceMemory,
    pub size: u64,
    /// The mapping of host-visible buffers.
    mapped: Option<*mut u8>,
}

impl GpuBuffer {
    /// A buffer of `size` bytes; host-visible and mapped (coherent) when
    /// `host_visible`, else device-local.
    pub fn new(
        device: &VideoDevice,
        size: u64,
        usage: vk::BufferUsageFlags,
        host_visible: bool,
    ) -> Result<GpuBuffer, Error> {
        let dev = device.device();
        let info = vk::BufferCreateInfo::default()
            .size(size.max(16))
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        // SAFETY: valid creation info.
        let buffer = unsafe { dev.create_buffer(&info, None) }?;
        // SAFETY: `buffer` is a live buffer of this device.
        let requirements = unsafe { dev.get_buffer_memory_requirements(buffer) };
        let wanted = if host_visible {
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT
        } else {
            vk::MemoryPropertyFlags::DEVICE_LOCAL
        };
        let index = device
            .memory_type_index(requirements.memory_type_bits, wanted)
            .or_else(|| {
                // Device-local is a preference only.
                (!host_visible).then(|| {
                    device.memory_type_index(
                        requirements.memory_type_bits,
                        vk::MemoryPropertyFlags::empty(),
                    )
                })?
            });
        let Some(index) = index else {
            // SAFETY: the buffer is unused.
            unsafe { dev.destroy_buffer(buffer, None) };
            return Err(Error::Unsupported(
                "a memory type for the player's buffers".into(),
            ));
        };
        let alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(index);
        // SAFETY: valid allocation info.
        let memory = match unsafe { dev.allocate_memory(&alloc, None) } {
            Ok(memory) => memory,
            Err(e) => {
                // SAFETY: the buffer is unused.
                unsafe { dev.destroy_buffer(buffer, None) };
                return Err(e.into());
            }
        };
        let cleanup = |e: vk::Result| {
            // SAFETY: nothing uses the buffer or the memory yet.
            unsafe {
                dev.destroy_buffer(buffer, None);
                dev.free_memory(memory, None);
            }
            Error::from(e)
        };
        // SAFETY: the memory satisfies the buffer's requirements.
        unsafe { dev.bind_buffer_memory(buffer, memory, 0) }.map_err(cleanup)?;
        let mapped = if host_visible {
            // SAFETY: host-visible memory, mapped once for its lifetime.
            let ptr =
                unsafe { dev.map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty()) }
                    .map_err(cleanup)?;
            Some(ptr.cast::<u8>())
        } else {
            None
        };
        Ok(GpuBuffer {
            buffer,
            memory,
            size: size.max(16),
            mapped,
        })
    }

    /// Copies `out.len()` bytes from `offset` of a host-visible buffer (the
    /// GPU must be done writing them).
    pub fn read(&self, offset: u64, out: &mut [u8]) {
        let Some(ptr) = self.mapped else { return };
        let len = (out.len() as u64).min(self.size.saturating_sub(offset)) as usize;
        // SAFETY: the mapping covers `size` bytes; the range is inside it.
        unsafe { std::ptr::copy_nonoverlapping(ptr.add(offset as usize), out.as_mut_ptr(), len) };
    }

    /// Copies `data` to `offset` of a host-visible buffer (the GPU must not
    /// use it).
    pub fn write(&self, offset: u64, data: &[u8]) {
        let Some(ptr) = self.mapped else { return };
        let len = (data.len() as u64).min(self.size.saturating_sub(offset)) as usize;
        // SAFETY: the mapping covers `size` bytes; the range is inside it.
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.add(offset as usize), len) };
    }

    /// Destroys the buffer (the GPU must be done with it).
    pub fn destroy(self, device: &VideoDevice) {
        let dev = device.device();
        // SAFETY: the caller guarantees the GPU no longer uses the buffer;
        // unmapping happens implicitly with the free.
        unsafe {
            dev.destroy_buffer(self.buffer, None);
            dev.free_memory(self.memory, None);
        }
    }
}

/// An image of the video device that a conversion writes: imported from a
/// dmabuf of the main context, or created for a readback.
pub(crate) struct TargetImage {
    pub image: vk::Image,
    pub view: vk::ImageView,
    pub format: vk::Format,
    pub extent: vk::Extent2D,
    /// Whether it is a dmabuf shared with the main device (acquired from and
    /// released to the foreign queue family around each conversion).
    pub foreign: bool,
    memories: Vec<vk::DeviceMemory>,
}

impl TargetImage {
    /// Imports `dmabuf` (single plane, the main context's export of a
    /// colour image of `format`) as a colour attachment.
    pub fn import(
        device: &VideoDevice,
        dmabuf: &Dmabuf,
        format: vk::Format,
    ) -> Result<TargetImage, Error> {
        let features = device.features();
        let memory_fd = device
            .external_memory_fd()
            .ok_or_else(|| Error::Unsupported("dmabuf import on the video device".into()))?;
        if dmabuf.planes.is_empty() || dmabuf.planes.len() > 4 {
            return Err(Error::Unsupported(format!(
                "a dmabuf with {} planes",
                dmabuf.planes.len()
            )));
        }
        let modifier_tiling = features.drm_format_modifier;
        if !modifier_tiling
            && (dmabuf.modifier != DRM_FORMAT_MOD_LINEAR || dmabuf.planes.len() != 1)
        {
            return Err(Error::Unsupported(
                "non-linear dmabufs without VK_EXT_image_drm_format_modifier".into(),
            ));
        }
        let dev = device.device();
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
        let extent = vk::Extent2D {
            width: dmabuf.width,
            height: dmabuf.height,
        };
        let mut info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D {
                width: extent.width,
                height: extent.height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .push_next(&mut external);
        if modifier_tiling {
            info = info
                .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
                .push_next(&mut explicit);
        } else {
            info = info.tiling(vk::ImageTiling::LINEAR);
        }
        // SAFETY: valid creation info; the chained structures belong to
        // enabled extensions.
        let image = unsafe { dev.create_image(&info, None) }?;
        let fail = |memory: Option<vk::DeviceMemory>, e: Error| {
            // SAFETY: nothing uses the image or the memory yet.
            unsafe {
                dev.destroy_image(image, None);
                if let Some(memory) = memory {
                    dev.free_memory(memory, None);
                }
            }
            e
        };
        let fd = match dmabuf.planes[0].fd.try_clone() {
            Ok(fd) => fd,
            Err(e) => return Err(fail(None, e.into())),
        };
        let mut fd_props = vk::MemoryFdPropertiesKHR::default();
        // SAFETY: `fd` is a dmabuf that stays open during the call.
        if let Err(e) = unsafe {
            memory_fd.get_memory_fd_properties(
                vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
                fd.as_raw_fd(),
                &mut fd_props,
            )
        } {
            return Err(fail(None, e.into()));
        }
        // SAFETY: `image` is a live image of this device.
        let requirements = unsafe { dev.get_image_memory_requirements(image) };
        let Some(type_index) = device.memory_type_index(
            requirements.memory_type_bits & fd_props.memory_type_bits,
            vk::MemoryPropertyFlags::empty(),
        ) else {
            return Err(fail(
                None,
                Error::Unsupported("a memory type that imports the dmabuf".into()),
            ));
        };
        let mut import = vk::ImportMemoryFdInfoKHR::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
            .fd(fd.as_raw_fd());
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
        let alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(type_index)
            .push_next(&mut import)
            .push_next(&mut dedicated);
        // SAFETY: a valid import; on success the driver owns the fd.
        let memory = match unsafe { dev.allocate_memory(&alloc, None) } {
            Ok(memory) => {
                let _ = fd.into_raw_fd();
                memory
            }
            Err(e) => return Err(fail(None, e.into())),
        };
        // SAFETY: the memory was imported for `image`.
        if let Err(e) = unsafe { dev.bind_image_memory(image, memory, 0) } {
            return Err(fail(Some(memory), e.into()));
        }
        let view = match create_view(device, image, format) {
            Ok(view) => view,
            Err(e) => return Err(fail(Some(memory), e)),
        };
        Ok(TargetImage {
            image,
            view,
            format,
            extent,
            foreign: true,
            memories: vec![memory],
        })
    }

    /// A device-local `width × height` image of `format` to render into
    /// and copy from.
    pub fn new_local(
        device: &VideoDevice,
        width: u32,
        height: u32,
        format: vk::Format,
    ) -> Result<TargetImage, Error> {
        let dev = device.device();
        let extent = vk::Extent2D { width, height };
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        // SAFETY: valid creation info.
        let image = unsafe { dev.create_image(&info, None) }?;
        // SAFETY: `image` is a live image of this device.
        let requirements = unsafe { dev.get_image_memory_requirements(image) };
        let index = device
            .memory_type_index(
                requirements.memory_type_bits,
                vk::MemoryPropertyFlags::DEVICE_LOCAL,
            )
            .or_else(|| {
                device.memory_type_index(
                    requirements.memory_type_bits,
                    vk::MemoryPropertyFlags::empty(),
                )
            });
        let Some(index) = index else {
            // SAFETY: the image is unused.
            unsafe { dev.destroy_image(image, None) };
            return Err(Error::Unsupported(
                "a memory type for conversion targets".into(),
            ));
        };
        let alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(index);
        // SAFETY: valid allocation info.
        let memory = match unsafe { dev.allocate_memory(&alloc, None) } {
            Ok(memory) => memory,
            Err(e) => {
                // SAFETY: the image is unused.
                unsafe { dev.destroy_image(image, None) };
                return Err(e.into());
            }
        };
        let fail = |e: Error| {
            // SAFETY: nothing uses the image or the memory yet.
            unsafe {
                dev.destroy_image(image, None);
                dev.free_memory(memory, None);
            }
            e
        };
        // SAFETY: the memory satisfies the image's requirements.
        if let Err(e) = unsafe { dev.bind_image_memory(image, memory, 0) } {
            return Err(fail(e.into()));
        }
        let view = create_view(device, image, format).map_err(fail)?;
        Ok(TargetImage {
            image,
            view,
            format,
            extent,
            foreign: false,
            memories: vec![memory],
        })
    }

    /// Destroys the image (the GPU must be done with it).
    pub fn destroy(self, device: &VideoDevice) {
        let dev = device.device();
        // SAFETY: the caller guarantees the GPU no longer uses the image.
        unsafe {
            dev.destroy_image_view(self.view, None);
            dev.destroy_image(self.image, None);
            for memory in self.memories {
                dev.free_memory(memory, None);
            }
        }
    }
}

/// A 2D colour view of a single-plane image.
fn create_view(
    device: &VideoDevice,
    image: vk::Image,
    format: vk::Format,
) -> Result<vk::ImageView, Error> {
    let info = vk::ImageViewCreateInfo::default()
        .image(image)
        .view_type(vk::ImageViewType::TYPE_2D)
        .format(format)
        .subresource_range(color_range());
    // SAFETY: `image` is a live colour image of this device.
    Ok(unsafe { device.device().create_image_view(&info, None) }?)
}

/// The whole colour subresource of a single-level image.
pub(crate) fn color_range() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
    }
}
