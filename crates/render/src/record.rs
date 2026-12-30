//! HyperTK, no upstream counterpart: recording and submitting one frame:
//! per-frame resources, texture uploads, the offscreen passes of layers
//! (children before parents), dual Kawase blur chains, the target pass
//! restricted to the damage, and the submission with the frame timeline.

use hypertk_core::geom::IRect;
use hypertk_scene::Scene;
use hypertk_text::FontDb;
use std::rc::Rc;
use std::time::Instant;

use hyperwm_vulkan::{BinarySemaphore, Buffer, CommandPool, ash, vk};

use crate::collect::{BlurChain, Cmd, Collector, Frame, PassEffect, TexRef, level_sizes};
use crate::gpu::{Gpu, PipelineKind, SamplerKey};
use crate::prim::{GpuStop, Prim, intersect, is_empty, union};
use crate::textures::{OFFSCREEN_FORMAT, OffscreenPool, Registry, ensure_buffer};
use crate::{Error, RenderTarget, Renderer};

/// Descriptor capacity of one per-frame pool of shader-node sets.
const NODE_POOL_SETS: u32 = 128;

/// The most damage rectangles drawn in passes of their own; more go under
/// their bounding box.
const MAX_DAMAGE_PASSES: usize = 32;

/// The resources of one frame in flight.
pub(crate) struct FrameSlot {
    /// The timeline value its last submission signals.
    pub serial: u64,
    cmd: vk::CommandBuffer,
    set0: vk::DescriptorSet,
    prims: Option<Buffer>,
    stops: Option<Buffer>,
    uniforms: Option<Buffer>,
    staging: Vec<Buffer>,
    node_pools: Vec<vk::DescriptorPool>,
    node_pool: usize,
    /// Semaphores holding the acquire fences of external textures the
    /// slot's last submission waited for.
    external_waits: Vec<BinarySemaphore>,
    /// The exportable semaphore the slot's submissions signal when they
    /// sample external textures (created on first use).
    external_release: Option<BinarySemaphore>,
}

impl FrameSlot {
    pub fn new(gpu: &Gpu, pool: &CommandPool, set0: vk::DescriptorSet) -> Result<FrameSlot, Error> {
        let cmd = pool.allocate()?;
        let mut slot = FrameSlot {
            serial: 0,
            cmd,
            set0,
            prims: None,
            stops: None,
            uniforms: None,
            staging: Vec::new(),
            node_pools: Vec::new(),
            node_pool: 0,
            external_waits: Vec::new(),
            external_release: None,
        };
        slot.add_node_pool(gpu)?;
        Ok(slot)
    }

    fn add_node_pool(&mut self, gpu: &Gpu) -> Result<(), Error> {
        let n = NODE_POOL_SETS;
        let sizes = [
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::UNIFORM_BUFFER,
                descriptor_count: n,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
                descriptor_count: n * 4,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::SAMPLED_IMAGE,
                descriptor_count: n * 4,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::SAMPLER,
                descriptor_count: n * 4,
            },
        ];
        let info = vk::DescriptorPoolCreateInfo::default()
            .max_sets(n)
            .pool_sizes(&sizes);
        // SAFETY: valid create info on a live device.
        let pool = unsafe { gpu.device.create_descriptor_pool(&info, None) }?;
        self.node_pools.push(pool);
        Ok(())
    }

    /// Starts reusing the slot (its previous submission completed).
    fn reset(&mut self, gpu: &Gpu) -> Result<(), Error> {
        self.staging.clear();
        self.external_waits.clear();
        for pool in &self.node_pools {
            // SAFETY: the slot's last submission completed, so none of the
            // pool's sets is in use.
            unsafe {
                gpu.device
                    .reset_descriptor_pool(*pool, vk::DescriptorPoolResetFlags::empty())
            }?;
        }
        self.node_pool = 0;
        Ok(())
    }

    fn allocate_node_set(
        &mut self,
        gpu: &Gpu,
        layout: vk::DescriptorSetLayout,
    ) -> Result<vk::DescriptorSet, Error> {
        loop {
            let layouts = [layout];
            let alloc = vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(self.node_pools[self.node_pool])
                .set_layouts(&layouts);
            // SAFETY: the pool and layout are alive; failure is handled.
            match unsafe { gpu.device.allocate_descriptor_sets(&alloc) } {
                Ok(sets) => return Ok(sets[0]),
                Err(vk::Result::ERROR_OUT_OF_POOL_MEMORY | vk::Result::ERROR_FRAGMENTED_POOL)
                    if self.node_pool + 1 < self.node_pools.len() || self.node_pools.len() < 64 =>
                {
                    self.node_pool += 1;
                    if self.node_pool == self.node_pools.len() {
                        self.add_node_pool(gpu)?;
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Destroys the slot's Vulkan objects (the device is idle).
    pub fn destroy(&mut self, gpu: &Gpu, pool: &CommandPool) {
        pool.free(&[self.cmd]);
        for p in self.node_pools.drain(..) {
            // SAFETY: the device is idle and the pool is destroyed once.
            unsafe { gpu.device.destroy_descriptor_pool(p, None) };
        }
        self.prims = None;
        self.stops = None;
        self.uniforms = None;
        self.staging.clear();
        self.external_waits.clear();
        self.external_release = None;
    }
}

/// A full pipeline barrier with a layout transition (and queue family
/// transfer) on mip levels `base..base + count`.
#[allow(clippy::too_many_arguments)]
fn barrier(
    device: &ash::Device,
    cb: vk::CommandBuffer,
    image: vk::Image,
    old: vk::ImageLayout,
    new: vk::ImageLayout,
    base: u32,
    count: u32,
    families: (u32, u32),
) {
    let barriers = [vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .dst_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)
        .old_layout(old)
        .new_layout(new)
        .src_queue_family_index(families.0)
        .dst_queue_family_index(families.1)
        .image(image)
        .subresource_range(vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            base_mip_level: base,
            level_count: count,
            base_array_layer: 0,
            layer_count: 1,
        })];
    let info = vk::DependencyInfo::default().image_memory_barriers(&barriers);
    // SAFETY: `cb` is recording and the image is alive.
    unsafe { device.cmd_pipeline_barrier2(cb, &info) };
}

const NO_TRANSFER: (u32, u32) = (vk::QUEUE_FAMILY_IGNORED, vk::QUEUE_FAMILY_IGNORED);

fn to_rect2d(r: IRect) -> vk::Rect2D {
    vk::Rect2D {
        offset: vk::Offset2D { x: r.x, y: r.y },
        extent: vk::Extent2D {
            width: r.width.max(0) as u32,
            height: r.height.max(0) as u32,
        },
    }
}

impl Renderer {
    /// Collects, records and submits one frame; returns its serial.
    pub(crate) fn render_frame(
        &mut self,
        scene: &Scene,
        target: &RenderTarget<'_>,
        damage: &[IRect],
        fonts: &FontDb,
        readback: Option<&Buffer>,
    ) -> Result<u64, Error> {
        let serial = self.serial + 1;
        let slot_index = (serial % self.options.frames_in_flight as u64) as usize;
        let previous = self.frames[slot_index].serial;
        if previous > 0 {
            self.timeline.wait(previous, None)?;
        }
        let completed = self.timeline.value()?;
        let now = Instant::now();
        self.registry.collect_dropped();
        // Offscreen images and atlas pages nobody used for a while go
        // before this frame acquires its own (pool indices change).
        self.trim_pools(completed, now);
        self.registry.destroy_completed(&self.gpu, completed);
        self.frames[slot_index].reset(&self.gpu)?;

        let extent = target.image.extent;
        let bbox = damage
            .iter()
            .fold(IRect::new(0, 0, 0, 0), |a, r| union(a, *r));

        // Walk the scene.
        let mut collector = Collector::new(
            &mut self.gpu,
            &mut self.registry,
            &mut self.atlas,
            &mut self.rasterizer,
            fonts,
            serial,
            target.scale,
            (extent.width, extent.height),
            bbox,
        );
        if !is_empty(bbox) {
            scene.walk(None, &mut collector);
        }
        let frame = collector.frame;

        // Per-frame data.
        let align = self.gpu.min_uniform_alignment as usize;
        let mut uniform_bytes = Vec::new();
        let mut node_offsets = Vec::with_capacity(frame.nodes.len());
        for node in &frame.nodes {
            while uniform_bytes.len() % align != 0 {
                uniform_bytes.push(0);
            }
            node_offsets.push(uniform_bytes.len() as u64);
            uniform_bytes.extend_from_slice(&node.uniforms);
        }
        {
            let slot = &mut self.frames[slot_index];
            let prim_bytes = Prim::bytes(&frame.prims);
            let stop_bytes = GpuStop::bytes(&frame.stops);
            ensure_buffer(
                &self.gpu,
                &mut slot.prims,
                prim_bytes.len(),
                vk::BufferUsageFlags::STORAGE_BUFFER,
            )?;
            ensure_buffer(
                &self.gpu,
                &mut slot.stops,
                stop_bytes.len(),
                vk::BufferUsageFlags::STORAGE_BUFFER,
            )?;
            ensure_buffer(
                &self.gpu,
                &mut slot.uniforms,
                uniform_bytes.len(),
                vk::BufferUsageFlags::UNIFORM_BUFFER,
            )?;
            let prims = slot.prims.as_ref().expect("prim buffer");
            let stops = slot.stops.as_ref().expect("stop buffer");
            if !prim_bytes.is_empty() {
                prims.write(0, &prim_bytes);
            }
            if !stop_bytes.is_empty() {
                stops.write(0, &stop_bytes);
            }
            if !uniform_bytes.is_empty() {
                slot.uniforms
                    .as_ref()
                    .expect("uniform buffer")
                    .write(0, &uniform_bytes);
            }
            let prim_info = [vk::DescriptorBufferInfo {
                buffer: prims.raw,
                offset: 0,
                range: vk::WHOLE_SIZE,
            }];
            let stop_info = [vk::DescriptorBufferInfo {
                buffer: stops.raw,
                offset: 0,
                range: vk::WHOLE_SIZE,
            }];
            let writes = [
                vk::WriteDescriptorSet::default()
                    .dst_set(slot.set0)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(&prim_info),
                vk::WriteDescriptorSet::default()
                    .dst_set(slot.set0)
                    .dst_binding(1)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(&stop_info),
            ];
            // SAFETY: the slot's previous submission completed, so the set
            // is not in use; the buffers are alive.
            unsafe { self.gpu.device.update_descriptor_sets(&writes, &[]) };
        }

        // Given back when the frame fails before its submission.
        let snapshot = self.registry.snapshot();
        let cb = self.frames[slot_index].cmd;
        let begin = vk::CommandBufferBeginInfo::default()
            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        // SAFETY: the command buffer's previous submission completed; its
        // pool allows resetting buffers individually (begin resets).
        unsafe { self.gpu.device.begin_command_buffer(cb, &begin) }?;

        // External textures this frame samples (`external.rs`).
        let externals = self.registry.sampled_external(serial);
        let white_set = self.registry.entries[&self.white].set.set;
        let mut recorder = Recorder {
            gpu: &mut self.gpu,
            registry: &mut self.registry,
            offscreen: &mut self.offscreen,
            slot: &mut self.frames[slot_index],
            white: self.white,
            white_set,
            serial,
            now,
            cb,
            frame: &frame,
            images: vec![Vec::new(); frame.passes.len()],
            node_offsets,
            externals: &externals,
        };
        let result = recorder.record(target, damage, bbox, readback);
        // SAFETY: recording started above; ending is required even after
        // an error so that the buffer can be reused.
        let end = unsafe { self.gpu.device.end_command_buffer(cb) };
        let recorded = result.and_then(|()| end.map_err(Error::from));
        if let Err(e) = recorded {
            self.registry.restore_layouts(snapshot);
            self.offscreen.forget_layouts();
            return Err(e);
        }

        // Submit.
        let external_waits = self.external_acquire_waits(slot_index, &externals);
        let external_release = self.external_release_semaphore(slot_index, &externals);
        let waits: Vec<vk::SemaphoreSubmitInfo<'_>> = target
            .wait
            .iter()
            .map(|w| {
                vk::SemaphoreSubmitInfo::default()
                    .semaphore(w.semaphore)
                    .value(w.value)
                    .stage_mask(w.stages)
            })
            .chain(external_waits.iter().map(|semaphore| {
                vk::SemaphoreSubmitInfo::default()
                    .semaphore(*semaphore)
                    .stage_mask(vk::PipelineStageFlags2::FRAGMENT_SHADER)
            }))
            .collect();
        let mut signals: Vec<vk::SemaphoreSubmitInfo<'_>> = target
            .signal
            .iter()
            .map(|s| {
                vk::SemaphoreSubmitInfo::default()
                    .semaphore(s.semaphore)
                    .value(s.value)
                    .stage_mask(s.stages)
            })
            .collect();
        if let Some(semaphore) = external_release {
            signals.push(
                vk::SemaphoreSubmitInfo::default()
                    .semaphore(semaphore)
                    .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
            );
        }
        signals.push(
            vk::SemaphoreSubmitInfo::default()
                .semaphore(self.timeline.raw)
                .value(serial)
                .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
        );
        let buffers = [vk::CommandBufferSubmitInfo::default().command_buffer(cb)];
        let submit = vk::SubmitInfo2::default()
            .wait_semaphore_infos(&waits)
            .command_buffer_infos(&buffers)
            .signal_semaphore_infos(&signals);
        if let Err(e) = self
            .gpu
            .ctx
            .graphics_queue()
            .submit(&[submit], vk::Fence::null())
        {
            self.registry.restore_layouts(snapshot);
            self.offscreen.forget_layouts();
            return Err(e.into());
        }
        self.registry.uploads_submitted();
        self.external_submitted(slot_index, &externals, external_release.is_some());
        self.serial = serial;
        self.frames[slot_index].serial = serial;
        Ok(serial)
    }
}

impl Renderer {
    /// Imports the pending acquire fences of the sampled external textures
    /// into semaphores kept by the frame slot; returns them for the
    /// submission's waits. Without sync-file import the fence is waited for
    /// on the CPU.
    fn external_acquire_waits(
        &mut self,
        slot_index: usize,
        externals: &[(u64, vk::Image, u32)],
    ) -> Vec<vk::Semaphore> {
        let mut waits = Vec::new();
        for (id, _, _) in externals {
            let Some(fence) = self
                .registry
                .external
                .get_mut(id)
                .and_then(|state| state.pending_acquire.take())
            else {
                continue;
            };
            let imported = BinarySemaphore::new(&self.gpu.ctx, false).and_then(|semaphore| {
                let dup = fence.try_clone().map_err(hyperwm_vulkan::Error::Io)?;
                semaphore.import_sync_file(dup).map(|()| semaphore)
            });
            match imported {
                Ok(semaphore) => {
                    waits.push(semaphore.raw);
                    self.frames[slot_index].external_waits.push(semaphore);
                }
                Err(e) => {
                    log::debug!("importing an acquire fence failed ({e}); waiting on the CPU");
                    let _ = hyperwm_vulkan::sync::wait_sync_file(
                        std::os::fd::AsFd::as_fd(&fence),
                        Some(std::time::Duration::from_secs(5)),
                    );
                }
            }
        }
        waits
    }

    /// The exportable semaphore the submission signals when it samples
    /// external textures (`None` without any, or without sync-file export).
    fn external_release_semaphore(
        &mut self,
        slot_index: usize,
        externals: &[(u64, vk::Image, u32)],
    ) -> Option<vk::Semaphore> {
        if externals.is_empty() || !self.gpu.ctx.extensions().semaphore_sync_fd {
            return None;
        }
        let slot = &mut self.frames[slot_index];
        if slot.external_release.is_none() {
            match BinarySemaphore::new(&self.gpu.ctx, true) {
                Ok(semaphore) => slot.external_release = Some(semaphore),
                Err(e) => {
                    log::warn!("creating a release semaphore failed: {e}");
                    return None;
                }
            }
        }
        slot.external_release.as_ref().map(|s| s.raw)
    }

    /// Records the release fence of a submitted frame on the external
    /// textures it sampled.
    fn external_submitted(
        &mut self,
        slot_index: usize,
        externals: &[(u64, vk::Image, u32)],
        signalled: bool,
    ) {
        if externals.is_empty() {
            return;
        }
        let fence = if signalled {
            match self.frames[slot_index]
                .external_release
                .as_ref()
                .map(BinarySemaphore::try_export_sync_file)
            {
                Some(Ok(fence)) => fence.map(Rc::new),
                Some(Err(e)) => {
                    log::warn!("exporting a release fence failed: {e}");
                    None
                }
                None => None,
            }
        } else {
            None
        };
        for (id, _, _) in externals {
            if let Some(state) = self.registry.external.get_mut(id) {
                state.frame_submitted(fence.as_ref());
            }
        }
    }
}

/// Records one frame's commands.
struct Recorder<'a> {
    gpu: &'a mut Gpu,
    registry: &'a mut Registry,
    offscreen: &'a mut OffscreenPool,
    slot: &'a mut FrameSlot,
    white: u64,
    white_set: vk::DescriptorSet,
    serial: u64,
    /// When the frame started (pool images remember their last use).
    now: Instant,
    cb: vk::CommandBuffer,
    frame: &'a Frame,
    /// Offscreen pool indices of every layer pass's images.
    images: Vec<Vec<usize>>,
    node_offsets: Vec<u64>,
    /// The external textures the frame samples: id, image, resting family.
    externals: &'a [(u64, vk::Image, u32)],
}

/// What is bound, so that consecutive draws skip redundant binds.
#[derive(Clone, Copy, PartialEq)]
struct Bound {
    pipeline: vk::Pipeline,
    texture: vk::DescriptorSet,
    sampler: vk::DescriptorSet,
    mask: vk::DescriptorSet,
}

impl Recorder<'_> {
    fn device(&self) -> &ash::Device {
        &self.gpu.device
    }

    fn record(
        &mut self,
        target: &RenderTarget<'_>,
        damage: &[IRect],
        bbox: IRect,
        readback: Option<&Buffer>,
    ) -> Result<(), Error> {
        self.uploads()?;
        self.external_barriers(true);
        let children = self.frame.passes[0].children.clone();
        for child in children {
            self.layer(child)?;
        }

        let family = self.gpu.ctx.graphics_queue().family();
        let acquire = if target.foreign {
            (vk::QUEUE_FAMILY_FOREIGN_EXT, family)
        } else {
            NO_TRANSFER
        };
        let image = target.image;
        barrier(
            self.device(),
            self.cb,
            image.raw,
            target.old_layout,
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            0,
            1,
            acquire,
        );
        if !is_empty(bbox) {
            let attachments = [vk::RenderingAttachmentInfo::default()
                .image_view(image.view)
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::LOAD)
                .store_op(vk::AttachmentStoreOp::STORE)];
            let info = vk::RenderingInfo::default()
                .render_area(to_rect2d(bbox))
                .layer_count(1)
                .color_attachments(&attachments);
            // SAFETY: recording; the view is a colour attachment in the
            // layout named above.
            unsafe { self.device().cmd_begin_rendering(self.cb, &info) };
            if let Some(clear) = target.clear {
                let rects: Vec<vk::ClearRect> = damage
                    .iter()
                    .map(|r| vk::ClearRect {
                        rect: to_rect2d(*r),
                        base_array_layer: 0,
                        layer_count: 1,
                    })
                    .collect();
                let clear_attachment = [vk::ClearAttachment {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    color_attachment: 0,
                    clear_value: vk::ClearValue {
                        color: vk::ClearColorValue {
                            float32: clear.premultiplied(),
                        },
                    },
                }];
                // SAFETY: inside the rendering scope; the rects are within
                // the render area.
                unsafe {
                    self.device()
                        .cmd_clear_attachments(self.cb, &clear_attachment, &rects)
                };
            }
            // Several distant damage rectangles (disjoint: `render` splits
            // them) are drawn one by one; a compact damage, or one split into
            // many pieces, under one scissor.
            let area: i64 = damage
                .iter()
                .map(|r| r.width as i64 * r.height as i64)
                .sum();
            let bbox_area = bbox.width as i64 * bbox.height as i64;
            let scissors: Vec<IRect> =
                if damage.len() > 1 && damage.len() <= MAX_DAMAGE_PASSES && area * 2 < bbox_area {
                    damage.to_vec()
                } else {
                    vec![bbox]
                };
            for scissor in scissors {
                self.draw_pass(0, image.format, Some(scissor))?;
            }
            // SAFETY: matches the begin above.
            unsafe { self.device().cmd_end_rendering(self.cb) };
        }
        let release = if target.foreign {
            (family, vk::QUEUE_FAMILY_FOREIGN_EXT)
        } else {
            NO_TRANSFER
        };
        if target.final_layout != vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL || target.foreign {
            barrier(
                self.device(),
                self.cb,
                image.raw,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                target.final_layout,
                0,
                1,
                release,
            );
        }
        self.external_barriers(false);
        if let Some(buffer) = readback {
            let region = [vk::BufferImageCopy {
                buffer_offset: 0,
                buffer_row_length: 0,
                buffer_image_height: 0,
                image_subresource: vk::ImageSubresourceLayers {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    mip_level: 0,
                    base_array_layer: 0,
                    layer_count: 1,
                },
                image_offset: vk::Offset3D::default(),
                image_extent: vk::Extent3D {
                    width: image.extent.width,
                    height: image.extent.height,
                    depth: 1,
                },
            }];
            let host = [vk::MemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::ALL_TRANSFER)
                .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::HOST)
                .dst_access_mask(vk::AccessFlags2::HOST_READ)];
            let dependency = vk::DependencyInfo::default().memory_barriers(&host);
            // SAFETY: recording; the image is in `final_layout`, which the
            // caller sets to TRANSFER_SRC_OPTIMAL for readbacks; the buffer
            // holds the whole image.
            unsafe {
                self.device().cmd_copy_image_to_buffer(
                    self.cb,
                    image.raw,
                    target.final_layout,
                    buffer.raw,
                    &region,
                );
                self.device().cmd_pipeline_barrier2(self.cb, &dependency);
            }
        }
        Ok(())
    }

    /// Acquires (`true`) or releases the external textures the frame
    /// samples: `GENERAL` to `SHADER_READ_ONLY_OPTIMAL` from their resting
    /// queue family, or back (`external.rs`).
    fn external_barriers(&mut self, acquire: bool) {
        let family = self.gpu.ctx.graphics_queue().family();
        for &(_, image, resting) in self.externals {
            let families = if resting == vk::QUEUE_FAMILY_IGNORED {
                NO_TRANSFER
            } else if acquire {
                (resting, family)
            } else {
                (family, resting)
            };
            let (old, new) = if acquire {
                (
                    vk::ImageLayout::GENERAL,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                )
            } else {
                (
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    vk::ImageLayout::GENERAL,
                )
            };
            barrier(self.device(), self.cb, image, old, new, 0, 1, families);
        }
    }

    /// Records the queued texture uploads (and mip chains).
    fn uploads(&mut self) -> Result<(), Error> {
        if self.registry.uploads.is_empty() {
            return Ok(());
        }
        // The queue is cleared only once the frame is submitted (a frame
        // that fails earlier leaves it for the next one).
        let uploads = self.registry.uploads.clone();
        let staging = Buffer::new(
            &self.gpu.ctx,
            self.registry.staging.len().max(4) as u64,
            vk::BufferUsageFlags::TRANSFER_SRC,
            true,
        )?;
        staging.write(0, &self.registry.staging);
        let mut order: Vec<u64> = Vec::new();
        for u in &uploads {
            if !order.contains(&u.texture) {
                order.push(u.texture);
            }
        }
        let device = self.gpu.device.clone();
        for id in order {
            let Some(entry) = self.registry.entries.get_mut(&id) else {
                continue;
            };
            // The copy below uses the image: keep it alive until this frame
            // completes even if the texture is dropped before being drawn.
            entry.last_used = self.serial;
            let mips = entry.mip_levels;
            barrier(
                &device,
                self.cb,
                entry.image.raw,
                entry.layout,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                0,
                mips,
                NO_TRANSFER,
            );
            let regions: Vec<vk::BufferImageCopy> = uploads
                .iter()
                .filter(|u| u.texture == id)
                .map(|u| vk::BufferImageCopy {
                    buffer_offset: u.offset as u64,
                    buffer_row_length: 0,
                    buffer_image_height: 0,
                    image_subresource: vk::ImageSubresourceLayers {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        mip_level: 0,
                        base_array_layer: 0,
                        layer_count: 1,
                    },
                    image_offset: vk::Offset3D {
                        x: u.area.x,
                        y: u.area.y,
                        z: 0,
                    },
                    image_extent: vk::Extent3D {
                        width: u.area.width as u32,
                        height: u.area.height as u32,
                        depth: 1,
                    },
                })
                .collect();
            // SAFETY: recording; the image is in TRANSFER_DST_OPTIMAL and
            // every region lies inside it and inside the staging buffer.
            unsafe {
                device.cmd_copy_buffer_to_image(
                    self.cb,
                    staging.raw,
                    entry.image.raw,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &regions,
                )
            };
            let mipmaps = uploads.iter().any(|u| u.texture == id && u.mipmaps) && mips > 1;
            if mipmaps {
                let (mut w, mut h) = (
                    entry.image.extent.width as i32,
                    entry.image.extent.height as i32,
                );
                for level in 1..mips {
                    barrier(
                        &device,
                        self.cb,
                        entry.image.raw,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                        level - 1,
                        1,
                        NO_TRANSFER,
                    );
                    let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
                    let blit = [vk::ImageBlit {
                        src_subresource: vk::ImageSubresourceLayers {
                            aspect_mask: vk::ImageAspectFlags::COLOR,
                            mip_level: level - 1,
                            base_array_layer: 0,
                            layer_count: 1,
                        },
                        src_offsets: [vk::Offset3D::default(), vk::Offset3D { x: w, y: h, z: 1 }],
                        dst_subresource: vk::ImageSubresourceLayers {
                            aspect_mask: vk::ImageAspectFlags::COLOR,
                            mip_level: level,
                            base_array_layer: 0,
                            layer_count: 1,
                        },
                        dst_offsets: [vk::Offset3D::default(), vk::Offset3D { x: nw, y: nh, z: 1 }],
                    }];
                    // SAFETY: recording; source level in TRANSFER_SRC,
                    // destination level in TRANSFER_DST, both in bounds.
                    unsafe {
                        device.cmd_blit_image(
                            self.cb,
                            entry.image.raw,
                            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                            entry.image.raw,
                            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                            &blit,
                            vk::Filter::LINEAR,
                        )
                    };
                    (w, h) = (nw, nh);
                }
                barrier(
                    &device,
                    self.cb,
                    entry.image.raw,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    0,
                    mips - 1,
                    NO_TRANSFER,
                );
                barrier(
                    &device,
                    self.cb,
                    entry.image.raw,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    mips - 1,
                    1,
                    NO_TRANSFER,
                );
            } else {
                barrier(
                    &device,
                    self.cb,
                    entry.image.raw,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    0,
                    mips,
                    NO_TRANSFER,
                );
            }
            entry.layout = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
        }
        self.slot.staging.push(staging);
        Ok(())
    }

    /// Moves an offscreen image to `layout`.
    fn offscreen_layout(&mut self, index: usize, layout: vk::ImageLayout) {
        let o = &mut self.offscreen.images[index];
        if o.layout == layout {
            return;
        }
        barrier(
            &self.gpu.device,
            self.cb,
            o.image.raw,
            o.layout,
            layout,
            0,
            1,
            NO_TRANSFER,
        );
        o.layout = layout;
    }

    /// Records a layer pass (its own child layers first), then its effects.
    fn layer(&mut self, pass: usize) -> Result<(), Error> {
        let children = self.frame.passes[pass].children.clone();
        for child in children {
            self.layer(child)?;
        }
        let p = &self.frame.passes[pass];
        let (w, h) = (p.area.width as u32, p.area.height as u32);
        let mut images = Vec::with_capacity(p.image_count);
        for _ in 0..p.image_count {
            images.push(
                self.offscreen
                    .acquire(self.gpu, w, h, self.serial, self.now)?,
            );
        }
        self.images[pass] = images.clone();
        let content = images[0];
        self.offscreen_layout(content, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);
        self.begin_offscreen(content, true, (w, h));
        self.draw_pass(pass, OFFSCREEN_FORMAT, None)?;
        // SAFETY: matches begin_offscreen.
        unsafe { self.device().cmd_end_rendering(self.cb) };
        for effect in self.frame.passes[pass].effects.clone() {
            match effect {
                PassEffect::Blur { blur } => self.blur(content, content, blur, w, h)?,
                PassEffect::Shadow { blur, image } => {
                    self.blur(content, images[image], blur, w, h)?
                }
            }
        }
        for &i in &images {
            self.offscreen_layout(i, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
        }
        Ok(())
    }

    /// Starts rendering into the top-left `size` texels of a pool image
    /// (its extent may be larger; nothing samples outside that area).
    fn begin_offscreen(&mut self, index: usize, clear: bool, size: (u32, u32)) {
        let o = &self.offscreen.images[index];
        let attachments = [vk::RenderingAttachmentInfo::default()
            .image_view(o.image.view)
            .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .load_op(if clear {
                vk::AttachmentLoadOp::CLEAR
            } else {
                vk::AttachmentLoadOp::DONT_CARE
            })
            .store_op(vk::AttachmentStoreOp::STORE)
            .clear_value(vk::ClearValue {
                color: vk::ClearColorValue { float32: [0.0; 4] },
            })];
        let info = vk::RenderingInfo::default()
            .render_area(vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent: vk::Extent2D {
                    width: size.0,
                    height: size.1,
                },
            })
            .layer_count(1)
            .color_attachments(&attachments);
        // SAFETY: recording; the image was moved to the attachment layout.
        unsafe { self.gpu.device.cmd_begin_rendering(self.cb, &info) };
    }

    /// A dual Kawase blur from `src` into `dst` (they may be the same
    /// image), both holding `width × height` texels; level `i` uses
    /// `level_sizes(width, height)[i]` texels of its image.
    fn blur(
        &mut self,
        src: usize,
        dst: usize,
        chain: BlurChain,
        width: u32,
        height: u32,
    ) -> Result<(), Error> {
        let levels = chain.levels as usize;
        let sizes = level_sizes(width, height, chain.levels);
        let mut temps = vec![src];
        for &(w, h) in &sizes[1..] {
            temps.push(
                self.offscreen
                    .acquire(self.gpu, w, h, self.serial, self.now)?,
            );
        }
        let down = self
            .gpu
            .pipeline(PipelineKind::BlurDown, OFFSCREEN_FORMAT)?;
        let up = self.gpu.pipeline(PipelineKind::BlurUp, OFFSCREEN_FORMAT)?;
        for i in 1..=levels {
            self.blur_pass(
                down,
                temps[i - 1],
                temps[i],
                sizes[i],
                chain.first + (i - 1) as u32,
            );
        }
        for (k, i) in (1..=levels).rev().enumerate() {
            let out = if i == 1 { dst } else { temps[i - 1] };
            self.blur_pass(
                up,
                temps[i],
                out,
                sizes[i - 1],
                chain.first + (levels + k) as u32,
            );
        }
        Ok(())
    }

    /// One blur pass into the top-left `size` texels of `dst`; the
    /// primitive maps them onto the source level's texels.
    fn blur_pass(
        &mut self,
        pipeline: vk::Pipeline,
        src: usize,
        dst: usize,
        size: (u32, u32),
        prim: u32,
    ) {
        self.offscreen_layout(src, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
        self.offscreen_layout(dst, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);
        self.begin_offscreen(dst, false, size);
        let extent = vk::Extent2D {
            width: size.0,
            height: size.1,
        };
        let sets = [
            self.slot.set0,
            self.offscreen.images[src].set.set,
            self.gpu.sampler_set(SamplerKey::LINEAR_CLAMP),
            self.white_set,
        ];
        let device = &self.gpu.device;
        let viewport = [vk::Viewport {
            x: 0.0,
            y: 0.0,
            width: extent.width as f32,
            height: extent.height as f32,
            min_depth: 0.0,
            max_depth: 1.0,
        }];
        let scissor = [vk::Rect2D {
            offset: vk::Offset2D::default(),
            extent,
        }];
        // SAFETY: recording inside a rendering scope; every bound object
        // is alive for the frame and compatible with the shared layout.
        unsafe {
            device.cmd_bind_pipeline(self.cb, vk::PipelineBindPoint::GRAPHICS, pipeline);
            device.cmd_bind_descriptor_sets(
                self.cb,
                vk::PipelineBindPoint::GRAPHICS,
                self.gpu.prim_layout,
                0,
                &sets,
                &[],
            );
            device.cmd_set_viewport(self.cb, 0, &viewport);
            device.cmd_set_scissor(self.cb, 0, &scissor);
            device.cmd_draw(self.cb, 4, 1, 0, prim);
            device.cmd_end_rendering(self.cb);
        }
    }

    fn texture_set(&self, texture: TexRef) -> vk::DescriptorSet {
        match texture {
            TexRef::White => self.white_set,
            TexRef::Texture(id) => self
                .registry
                .entries
                .get(&id)
                .map_or(self.white_set, |e| e.set.set),
            TexRef::Layer { pass, image } => self
                .images
                .get(pass)
                .and_then(|images| images.get(image))
                .map_or(self.white_set, |&i| self.offscreen.images[i].set.set),
        }
    }

    /// Draws a pass's commands inside the current rendering scope;
    /// `limit` further restricts the scissors (damage rectangles).
    fn draw_pass(
        &mut self,
        pass: usize,
        format: vk::Format,
        limit: Option<IRect>,
    ) -> Result<(), Error> {
        let frame = self.frame;
        let p = &frame.passes[pass];
        let viewport = [vk::Viewport {
            x: 0.0,
            y: 0.0,
            width: p.area.width as f32,
            height: p.area.height as f32,
            min_depth: 0.0,
            max_depth: 1.0,
        }];
        // SAFETY: recording inside a rendering scope.
        unsafe { self.gpu.device.cmd_set_viewport(self.cb, 0, &viewport) };
        let mut bound: Option<Bound> = None;
        for cmd in &p.cmds {
            match cmd {
                Cmd::Prims {
                    kind,
                    texture,
                    mask,
                    sampler,
                    scissor,
                    first,
                    count,
                } => {
                    let scissor = limit.map_or(*scissor, |l| intersect(*scissor, l));
                    if is_empty(scissor) {
                        continue;
                    }
                    let want = Bound {
                        pipeline: self.gpu.pipeline(*kind, format)?,
                        texture: self.texture_set(*texture),
                        sampler: self.gpu.sampler_set(*sampler),
                        mask: self.texture_set(*mask),
                    };
                    let device = &self.gpu.device;
                    // SAFETY: recording inside a rendering scope; the
                    // pipeline matches the attachment format and every set
                    // is alive for the frame.
                    unsafe {
                        if bound.is_none_or(|b| b.pipeline != want.pipeline) {
                            device.cmd_bind_pipeline(
                                self.cb,
                                vk::PipelineBindPoint::GRAPHICS,
                                want.pipeline,
                            );
                        }
                        if bound != Some(want) {
                            let sets = [self.slot.set0, want.texture, want.sampler, want.mask];
                            device.cmd_bind_descriptor_sets(
                                self.cb,
                                vk::PipelineBindPoint::GRAPHICS,
                                self.gpu.prim_layout,
                                0,
                                &sets,
                                &[],
                            );
                        }
                        device.cmd_set_scissor(self.cb, 0, &[to_rect2d(scissor)]);
                        device.cmd_draw(self.cb, 4, *count, 0, *first);
                    }
                    bound = Some(want);
                }
                Cmd::Node { index, scissor } => {
                    let scissor = limit.map_or(*scissor, |l| intersect(*scissor, l));
                    if is_empty(scissor) {
                        continue;
                    }
                    self.draw_node(*index, format, scissor)?;
                    bound = None;
                }
            }
        }
        Ok(())
    }

    fn draw_node(&mut self, index: usize, format: vk::Format, scissor: IRect) -> Result<(), Error> {
        let node = &self.frame.nodes[index];
        let pipeline = self.gpu.node_pipeline(node.module, format, node.blending)?;
        let (set_layout, layout, uniform_size, bindings) = {
            let l = self.gpu.node_layout(node.module)?;
            (l.set_layout, l.layout, l.uniform_size, l.bindings.clone())
        };
        let set = self.slot.allocate_node_set(self.gpu, set_layout)?;
        let uniforms = self.slot.uniforms.as_ref().expect("uniform buffer");
        let buffer_info = [vk::DescriptorBufferInfo {
            buffer: uniforms.raw,
            offset: self.node_offsets[index],
            range: uniform_size as u64,
        }];
        let sampler = self.gpu.sampler(SamplerKey::LINEAR_CLAMP);
        let white_view = self.registry.entries[&self.white].image.view;
        let mut image_infos = Vec::with_capacity(bindings.len());
        for b in &bindings {
            let view = node
                .textures
                .iter()
                .find(|(binding, _)| *binding == b.texture_binding)
                .and_then(|(_, id)| self.registry.entries.get(id))
                .map_or(white_view, |e| e.image.view);
            image_infos.push((
                *b,
                [vk::DescriptorImageInfo {
                    sampler,
                    image_view: view,
                    image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                }],
                [vk::DescriptorImageInfo::default().sampler(sampler)],
            ));
        }
        let mut writes = vec![
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                .buffer_info(&buffer_info),
        ];
        for (b, image, sampler_only) in &image_infos {
            if b.texture_binding == b.sampler_binding {
                writes.push(
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(b.texture_binding)
                        .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                        .image_info(image),
                );
            } else {
                writes.push(
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(b.texture_binding)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(image),
                );
                writes.push(
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(b.sampler_binding)
                        .descriptor_type(vk::DescriptorType::SAMPLER)
                        .image_info(sampler_only),
                );
            }
        }
        let device = &self.gpu.device;
        // SAFETY: the set was just allocated from this frame's pool and is
        // not yet bound; then recording inside a rendering scope with a
        // pipeline of the node's layout.
        unsafe {
            device.update_descriptor_sets(&writes, &[]);
            device.cmd_bind_pipeline(self.cb, vk::PipelineBindPoint::GRAPHICS, pipeline);
            device.cmd_bind_descriptor_sets(
                self.cb,
                vk::PipelineBindPoint::GRAPHICS,
                layout,
                0,
                &[set],
                &[],
            );
            device.cmd_set_scissor(self.cb, 0, &[to_rect2d(scissor)]);
            device.cmd_draw(self.cb, 4, 1, 0, 0);
        }
        Ok(())
    }
}
