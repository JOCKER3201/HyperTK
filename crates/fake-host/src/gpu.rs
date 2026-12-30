//! HyperTK, no upstream counterpart: the fake host's Vulkan device, the
//! read-back of the shell's images and test images (docs/EMBEDDED.md,
//! section 4.2).
//!
//! The fake host never samples an image with a shader: it copies each image
//! an element shows to a host-visible buffer (`vkCmdCopyImageToBuffer`) after
//! the image's [`ImageSync`], and composes on the CPU ([`crate::blend`]).
//! The copy needs `TRANSFER_SRC` usage on the image; it moves the image from
//! [`ShellImage::layout`] to `TRANSFER_SRC_OPTIMAL` and back in the same
//! submission (unless the layout is `GENERAL` or `TRANSFER_SRC_OPTIMAL`
//! already), which leaves it as the shell handed it over.

use std::ptr::NonNull;

use ash::vk;
use hyperwm_embed::render::{ImageSync, ShellImage, VulkanDevice};
use hyperwm_vulkan::{Context, ContextOptions};

use crate::blend::{self, Picture};
use crate::testing;

/// The device of a fake host that is not degraded.
pub(crate) struct Gpu {
    pub(crate) context: Context,
    pool: vk::CommandPool,
    fence: vk::Fence,
}

const COLOR_RANGE: vk::ImageSubresourceRange = vk::ImageSubresourceRange {
    aspect_mask: vk::ImageAspectFlags::COLOR,
    base_mip_level: 0,
    level_count: 1,
    base_array_layer: 0,
    layer_count: 1,
};

const COLOR_LAYERS: vk::ImageSubresourceLayers = vk::ImageSubresourceLayers {
    aspect_mask: vk::ImageAspectFlags::COLOR,
    mip_level: 0,
    base_array_layer: 0,
    layer_count: 1,
};

/// A host-visible, host-coherent buffer, mapped.
struct HostBuffer {
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    size: u64,
    ptr: NonNull<u8>,
}

impl Gpu {
    /// Creates the device on the selected test driver.
    pub(crate) fn new() -> Result<Gpu, String> {
        testing::ensure_driver()?;
        let context = Context::new(&ContextOptions {
            application_name: "hypertk-fake-host".into(),
            allow_software: true,
            ..ContextOptions::default()
        })
        .map_err(|e| format!("cannot create the Vulkan device: {e}"))?;
        let device = context.device();
        let pool_info = vk::CommandPoolCreateInfo::default()
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER)
            .queue_family_index(context.graphics_queue().family());
        // SAFETY: valid device and create info.
        let pool = unsafe { device.create_command_pool(&pool_info, None) }
            .map_err(|e| format!("vkCreateCommandPool: {e:?}"))?;
        // SAFETY: valid device and create info.
        let fence = match unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) } {
            Ok(fence) => fence,
            Err(e) => {
                // SAFETY: the pool was created above and is unused.
                unsafe { device.destroy_command_pool(pool, None) };
                return Err(format!("vkCreateFence: {e:?}"));
            }
        };
        Ok(Gpu {
            context,
            pool,
            fence,
        })
    }

    /// The handles the shell gets from `Host::vulkan_device`.
    pub(crate) fn vulkan_device(&self) -> VulkanDevice {
        let ext = self.context.external_device();
        let mut device = VulkanDevice::new(
            ext.get_instance_proc_addr,
            ext.instance,
            ext.physical_device,
            ext.device,
            ext.queue_family_index,
            ext.queue_index,
            ext.queue,
        );
        device.api_version = ext.api_version;
        device.instance_extensions = ext.instance_extensions;
        device.device_extensions = ext.device_extensions;
        // hyperwm-vulkan enables timeline semaphores on every device it creates.
        device.timeline_semaphores = true;
        device
    }

    /// Waits until the queue has finished every submission.
    pub(crate) fn wait_idle(&self) {
        if let Err(e) = self.context.wait_idle() {
            log::error!("fake host: waiting for the device failed: {e}");
        }
    }

    /// Records commands with `record`, submits them (waiting for `waits`
    /// first) and waits for them on the CPU.
    fn submit_and_wait(
        &self,
        waits: &[vk::SemaphoreSubmitInfo<'_>],
        record: impl FnOnce(&ash::Device, vk::CommandBuffer),
    ) -> Result<(), String> {
        let device = self.context.device();
        let alloc = vk::CommandBufferAllocateInfo::default()
            .command_pool(self.pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        // SAFETY: valid pool of this device.
        let cmd = unsafe { device.allocate_command_buffers(&alloc) }
            .map_err(|e| format!("vkAllocateCommandBuffers: {e:?}"))?[0];
        let result = (|| {
            let begin = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            // SAFETY: a fresh command buffer of this device.
            unsafe { device.begin_command_buffer(cmd, &begin) }
                .map_err(|e| format!("vkBeginCommandBuffer: {e:?}"))?;
            record(device, cmd);
            // SAFETY: recording was begun above.
            unsafe { device.end_command_buffer(cmd) }
                .map_err(|e| format!("vkEndCommandBuffer: {e:?}"))?;
            let cmd_infos = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
            let submit = vk::SubmitInfo2::default()
                .wait_semaphore_infos(waits)
                .command_buffer_infos(&cmd_infos);
            self.context
                .graphics_queue()
                .submit(&[submit], self.fence)
                .map_err(|e| format!("vkQueueSubmit2: {e}"))?;
            // SAFETY: the fence belongs to this device and was just submitted.
            unsafe { device.wait_for_fences(&[self.fence], true, u64::MAX) }
                .map_err(|e| format!("vkWaitForFences: {e:?}"))?;
            // SAFETY: the fence is signalled and no longer in use.
            unsafe { device.reset_fences(&[self.fence]) }
                .map_err(|e| format!("vkResetFences: {e:?}"))?;
            Ok(())
        })();
        if result.is_err() {
            // The submission may still run: make sure it has ended.
            self.wait_idle();
        }
        // SAFETY: the command buffer has completed (fence or idle wait).
        unsafe { device.free_command_buffers(self.pool, &[cmd]) };
        result
    }

    fn create_host_buffer(
        &self,
        size: u64,
        usage: vk::BufferUsageFlags,
    ) -> Result<HostBuffer, String> {
        let device = self.context.device();
        let info = vk::BufferCreateInfo::default()
            .size(size.max(4))
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        // SAFETY: valid device and create info.
        let buffer = unsafe { device.create_buffer(&info, None) }
            .map_err(|e| format!("vkCreateBuffer: {e:?}"))?;
        // SAFETY: the buffer was just created.
        let req = unsafe { device.get_buffer_memory_requirements(buffer) };
        let Some(type_index) = self.context.memory_type_index(
            req.memory_type_bits,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        ) else {
            // SAFETY: unused buffer.
            unsafe { device.destroy_buffer(buffer, None) };
            return Err("no host-visible coherent memory".into());
        };
        let alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(req.size)
            .memory_type_index(type_index);
        // SAFETY: valid allocation info.
        let memory = match unsafe { device.allocate_memory(&alloc, None) } {
            Ok(memory) => memory,
            Err(e) => {
                // SAFETY: unused buffer.
                unsafe { device.destroy_buffer(buffer, None) };
                return Err(format!("vkAllocateMemory: {e:?}"));
            }
        };
        // SAFETY: memory of a compatible type, offset 0, then mapped whole.
        let mapped = unsafe {
            device.bind_buffer_memory(buffer, memory, 0).and_then(|()| {
                device.map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())
            })
        };
        match mapped.ok().and_then(|p| NonNull::new(p.cast::<u8>())) {
            Some(ptr) => Ok(HostBuffer {
                buffer,
                memory,
                size,
                ptr,
            }),
            None => {
                // SAFETY: unused buffer and memory.
                unsafe {
                    device.destroy_buffer(buffer, None);
                    device.free_memory(memory, None);
                }
                Err("cannot map host-visible memory".into())
            }
        }
    }

    fn destroy_host_buffer(&self, buffer: HostBuffer) {
        let device = self.context.device();
        // SAFETY: no submission uses the buffer any more (callers wait).
        unsafe {
            device.unmap_memory(buffer.memory);
            device.destroy_buffer(buffer.buffer, None);
            device.free_memory(buffer.memory, None);
        }
    }

    /// Reads the images back as premultiplied RGBA8 pictures, after their
    /// [`ImageSync`]; `None` for an image the fake host cannot read (its
    /// format, or an empty size), with the reason logged.
    pub(crate) fn read_images(
        &self,
        images: &[&ShellImage],
    ) -> Result<Vec<Option<Picture>>, String> {
        let mut buffers: Vec<Option<HostBuffer>> = Vec::new();
        for image in images {
            let readable = blend::bytes_per_pixel(image.format)
                .filter(|_| image.width > 0 && image.height > 0)
                .filter(|_| {
                    image.layout != vk::ImageLayout::UNDEFINED
                        && image.layout != vk::ImageLayout::PREINITIALIZED
                });
            let buffer = match readable {
                Some(bpp) => {
                    let size = u64::from(image.width) * u64::from(image.height) * u64::from(bpp);
                    match self.create_host_buffer(size, vk::BufferUsageFlags::TRANSFER_DST) {
                        Ok(buffer) => Some(buffer),
                        Err(e) => {
                            // Nothing was submitted: the buffers made so far
                            // can go at once.
                            for buffer in buffers.into_iter().flatten() {
                                self.destroy_host_buffer(buffer);
                            }
                            return Err(e);
                        }
                    }
                }
                None => {
                    log::warn!(
                        "fake host: image {} ({:?}, {}x{}, {:?}) cannot be read; it is not drawn",
                        image.id.0,
                        image.format,
                        image.width,
                        image.height,
                        image.layout
                    );
                    None
                }
            };
            buffers.push(buffer);
        }

        let waits: Vec<vk::SemaphoreSubmitInfo<'_>> = images
            .iter()
            .zip(&buffers)
            .filter(|(_, b)| b.is_some())
            .filter_map(|(image, _)| match image.sync {
                ImageSync::Timeline { semaphore, value } => Some(
                    vk::SemaphoreSubmitInfo::default()
                        .semaphore(semaphore)
                        .value(value)
                        .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
                ),
                _ => None,
            })
            .collect();

        let result = self.submit_and_wait(&waits, |device, cmd| {
            for (image, buffer) in images.iter().zip(&buffers) {
                let Some(buffer) = buffer else {
                    continue;
                };
                let copy_layout = match image.layout {
                    vk::ImageLayout::GENERAL | vk::ImageLayout::TRANSFER_SRC_OPTIMAL => {
                        image.layout
                    }
                    _ => vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                };
                let before = [vk::ImageMemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                    .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
                    .dst_stage_mask(vk::PipelineStageFlags2::COPY)
                    .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)
                    .old_layout(image.layout)
                    .new_layout(copy_layout)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .image(image.image)
                    .subresource_range(COLOR_RANGE)];
                // SAFETY: recording command buffer; the shell's image is a
                // valid 2D colour image of this device.
                unsafe {
                    device.cmd_pipeline_barrier2(
                        cmd,
                        &vk::DependencyInfo::default().image_memory_barriers(&before),
                    );
                }
                let region = [vk::BufferImageCopy::default()
                    .image_subresource(COLOR_LAYERS)
                    .image_extent(vk::Extent3D {
                        width: image.width,
                        height: image.height,
                        depth: 1,
                    })];
                // SAFETY: the buffer holds the whole image.
                unsafe {
                    device.cmd_copy_image_to_buffer(
                        cmd,
                        image.image,
                        copy_layout,
                        buffer.buffer,
                        &region,
                    );
                }
                let after = [vk::ImageMemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::COPY)
                    .src_access_mask(vk::AccessFlags2::NONE)
                    .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                    .dst_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)
                    .old_layout(copy_layout)
                    .new_layout(image.layout)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .image(image.image)
                    .subresource_range(COLOR_RANGE)];
                let host = [vk::MemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::COPY)
                    .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                    .dst_stage_mask(vk::PipelineStageFlags2::HOST)
                    .dst_access_mask(vk::AccessFlags2::HOST_READ)];
                // SAFETY: recording command buffer.
                unsafe {
                    device.cmd_pipeline_barrier2(
                        cmd,
                        &vk::DependencyInfo::default()
                            .image_memory_barriers(&after)
                            .memory_barriers(&host),
                    );
                }
            }
        });

        let mut pictures = Vec::with_capacity(images.len());
        for (image, buffer) in images.iter().zip(buffers) {
            let Some(buffer) = buffer else {
                pictures.push(None);
                continue;
            };
            let picture = if result.is_ok() {
                // SAFETY: the mapping covers `size` bytes, and the copy into
                // it has completed (fence) and is visible (coherent memory).
                let bytes = unsafe {
                    std::slice::from_raw_parts(buffer.ptr.as_ptr(), buffer.size as usize)
                };
                blend::convert(
                    image.format,
                    image.width,
                    image.height,
                    bytes,
                    image.premultiplied,
                )
            } else {
                None
            };
            self.destroy_host_buffer(buffer);
            pictures.push(picture);
        }
        result.map(|()| pictures).map_err(|e| {
            let ids: Vec<String> = images.iter().map(|i| i.id.0.to_string()).collect();
            format!(
                "reading back shell images {} failed: {e} (every composited image needs \
                 TRANSFER_SRC usage and a valid layout)",
                ids.join(", ")
            )
        })
    }

    /// Creates a sampled image (with transfer usage) filled with `bytes`
    /// (tightly packed pixels of `format`), in `SHADER_READ_ONLY_OPTIMAL`.
    pub(crate) fn create_image(
        &self,
        format: vk::Format,
        width: u32,
        height: u32,
        bytes: &[u8],
    ) -> Result<(vk::Image, vk::DeviceMemory), String> {
        let device = self.context.device();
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
            .usage(
                vk::ImageUsageFlags::SAMPLED
                    | vk::ImageUsageFlags::TRANSFER_SRC
                    | vk::ImageUsageFlags::TRANSFER_DST,
            )
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        // SAFETY: valid device and create info.
        let image = unsafe { device.create_image(&info, None) }
            .map_err(|e| format!("vkCreateImage: {e:?}"))?;
        // SAFETY: the image was just created.
        let req = unsafe { device.get_image_memory_requirements(image) };
        let type_index = self
            .context
            .memory_type_index(req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)
            .or_else(|| {
                self.context
                    .memory_type_index(req.memory_type_bits, vk::MemoryPropertyFlags::empty())
            });
        let Some(type_index) = type_index else {
            // SAFETY: unused image.
            unsafe { device.destroy_image(image, None) };
            return Err("no memory type for the image".into());
        };
        let alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(req.size)
            .memory_type_index(type_index);
        // SAFETY: valid allocation info.
        let memory = match unsafe { device.allocate_memory(&alloc, None) } {
            Ok(memory) => memory,
            Err(e) => {
                // SAFETY: unused image.
                unsafe { device.destroy_image(image, None) };
                return Err(format!("image memory: {e:?}"));
            }
        };
        // SAFETY: memory of a type the image allows, bound at offset 0.
        if let Err(e) = unsafe { device.bind_image_memory(image, memory, 0) } {
            // SAFETY: unused image and memory.
            unsafe {
                device.destroy_image(image, None);
                device.free_memory(memory, None);
            }
            return Err(format!("image memory: {e:?}"));
        }
        let staging =
            match self.create_host_buffer(bytes.len() as u64, vk::BufferUsageFlags::TRANSFER_SRC) {
                Ok(staging) => staging,
                Err(e) => {
                    // SAFETY: unused image and memory (nothing was submitted).
                    unsafe {
                        device.destroy_image(image, None);
                        device.free_memory(memory, None);
                    }
                    return Err(e);
                }
            };
        // SAFETY: the mapping covers at least `bytes.len()` bytes.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), staging.ptr.as_ptr(), bytes.len()) };
        let result = self.submit_and_wait(&[], |device, cmd| {
            let to_dst = [vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::NONE)
                .dst_stage_mask(vk::PipelineStageFlags2::COPY)
                .dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                .old_layout(vk::ImageLayout::UNDEFINED)
                .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(image)
                .subresource_range(COLOR_RANGE)];
            let region = [vk::BufferImageCopy::default()
                .image_subresource(COLOR_LAYERS)
                .image_extent(vk::Extent3D {
                    width,
                    height,
                    depth: 1,
                })];
            let to_read = [vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::COPY)
                .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                .dst_access_mask(vk::AccessFlags2::MEMORY_READ)
                .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(image)
                .subresource_range(COLOR_RANGE)];
            // SAFETY: recording command buffer; image and buffer of this device.
            unsafe {
                device.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().image_memory_barriers(&to_dst),
                );
                device.cmd_copy_buffer_to_image(
                    cmd,
                    staging.buffer,
                    image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &region,
                );
                device.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().image_memory_barriers(&to_read),
                );
            }
        });
        self.destroy_host_buffer(staging);
        match result {
            Ok(()) => Ok((image, memory)),
            Err(e) => {
                // SAFETY: the submission has ended (submit_and_wait waits).
                unsafe {
                    device.destroy_image(image, None);
                    device.free_memory(memory, None);
                }
                Err(e)
            }
        }
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        self.wait_idle();
        let device = self.context.device();
        // SAFETY: the queue is idle; pool and fence belong to this device.
        unsafe {
            device.destroy_fence(self.fence, None);
            device.destroy_command_pool(self.pool, None);
        }
    }
}

/// An image on the fake host's device that a test fills and hands to the
/// host as a [`ShellImage`] (as a shell would); destroyed when dropped,
/// after the queue is idle.
pub struct TestImage {
    context: Context,
    image: vk::Image,
    memory: vk::DeviceMemory,
    format: vk::Format,
    width: u32,
    height: u32,
}

impl TestImage {
    pub(crate) fn new(
        gpu: &Gpu,
        format: vk::Format,
        width: u32,
        height: u32,
        bytes: &[u8],
    ) -> Result<TestImage, String> {
        let bpp = blend::bytes_per_pixel(format).unwrap_or(4) as usize;
        if bytes.len() != (width as usize) * (height as usize) * bpp || width == 0 || height == 0 {
            return Err(format!(
                "{} bytes do not hold {width}x{height} pixels of {format:?}",
                bytes.len()
            ));
        }
        let (image, memory) = gpu.create_image(format, width, height, bytes)?;
        Ok(TestImage {
            context: gpu.context.clone(),
            image,
            memory,
            format,
            width,
            height,
        })
    }

    /// The Vulkan image.
    pub fn image(&self) -> vk::Image {
        self.image
    }

    /// The image as a [`ShellImage`] with `id` (premultiplied,
    /// `SHADER_READ_ONLY_OPTIMAL`, ordered by the queue).
    pub fn shell_image(&self, id: hyperwm_embed::ImageId) -> ShellImage {
        ShellImage::new(id, self.image, self.format, self.width, self.height)
    }
}

impl Drop for TestImage {
    fn drop(&mut self) {
        if let Err(e) = self.context.wait_idle() {
            log::error!("fake host: waiting for the device failed: {e}");
        }
        let device = self.context.device();
        // SAFETY: the queue is idle; the image and its memory are ours.
        unsafe {
            device.destroy_image(self.image, None);
            device.free_memory(self.memory, None);
        }
    }
}
