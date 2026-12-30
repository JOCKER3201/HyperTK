//! HyperTK, no upstream counterpart: textures (uploaded and imported),
//! their deferred destruction, pending uploads, and the pool of offscreen
//! images for layers and blur passes.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use hypertk_core::geom::IRect;
use hyperwm_vulkan::memory::{Allocation, DedicatedTo, MemoryRequest, ResourceKind};
use hyperwm_vulkan::{Buffer, Context, Image, ImageDesc, vk};

use crate::Error;
use crate::external::ExternalState;
use crate::gpu::{Gpu, TextureSet};

/// Format of offscreen layers and blur levels.
pub(crate) const OFFSCREEN_FORMAT: vk::Format = vk::Format::R8G8B8A8_UNORM;

/// The image of a texture: an image of the Vulkan core (single level:
/// imported images and textures without mipmaps) or a mipmapped image the
/// renderer creates itself (the core's images have one level).
pub(crate) struct TextureImage {
    pub raw: vk::Image,
    /// A colour view of every level.
    pub view: vk::ImageView,
    pub extent: vk::Extent2D,
    pub format: vk::Format,
    pub mip_levels: u32,
    /// Keeps the image alive.
    _owner: ImageOwner,
}

/// What a [`TextureImage`] owns; only its `Drop` matters.
#[expect(dead_code, reason = "the images are held for their Drop")]
enum ImageOwner {
    Core(Image),
    Mipmapped(MipmappedImage),
}

impl TextureImage {
    /// Wraps an image of the Vulkan core (one level).
    pub fn from_image(image: Image) -> TextureImage {
        TextureImage {
            raw: image.raw,
            view: image.view,
            extent: image.extent,
            format: image.format,
            mip_levels: 1,
            _owner: ImageOwner::Core(image),
        }
    }

    /// An optimal-tiling texture image in device memory with `mip_levels`
    /// levels (`SAMPLED`, `TRANSFER_SRC` and `TRANSFER_DST` usage).
    pub fn new(
        ctx: &Context,
        width: u32,
        height: u32,
        format: vk::Format,
        mip_levels: u32,
    ) -> Result<TextureImage, Error> {
        let usage = vk::ImageUsageFlags::SAMPLED
            | vk::ImageUsageFlags::TRANSFER_DST
            | vk::ImageUsageFlags::TRANSFER_SRC;
        if mip_levels <= 1 {
            let image = Image::new(ctx, &ImageDesc::new(width, height, format, usage))?;
            return Ok(TextureImage::from_image(image));
        }
        let image = MipmappedImage::new(ctx, width, height, format, usage, mip_levels)?;
        Ok(TextureImage {
            raw: image.raw,
            view: image.view,
            extent: vk::Extent2D { width, height },
            format,
            mip_levels,
            _owner: ImageOwner::Mipmapped(image),
        })
    }
}

/// An image with several mip levels, its memory (from the context's
/// allocator) and a view of all levels.
struct MipmappedImage {
    ctx: Context,
    raw: vk::Image,
    view: vk::ImageView,
    allocation: Option<Allocation>,
}

impl MipmappedImage {
    fn new(
        ctx: &Context,
        width: u32,
        height: u32,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
        mip_levels: u32,
    ) -> Result<MipmappedImage, Error> {
        if width == 0 || height == 0 {
            return Err(Error::Unsupported(format!("image size {width}×{height}")));
        }
        let device = ctx.device();
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(mip_levels)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        // SAFETY: valid creation info without extension structures.
        let raw = unsafe { device.create_image(&info, None) }?;
        // From here on `Drop` destroys what exists.
        let mut image = MipmappedImage {
            ctx: ctx.clone(),
            raw,
            view: vk::ImageView::null(),
            allocation: None,
        };
        let mut dedicated = vk::MemoryDedicatedRequirements::default();
        let mut requirements2 = vk::MemoryRequirements2::default().push_next(&mut dedicated);
        let requirements_info = vk::ImageMemoryRequirementsInfo2::default().image(raw);
        // SAFETY: plain query on a live image (core in 1.1).
        unsafe { device.get_image_memory_requirements2(&requirements_info, &mut requirements2) };
        let requirements = requirements2.memory_requirements;
        let driver_wants_dedicated = dedicated.prefers_dedicated_allocation != vk::FALSE
            || dedicated.requires_dedicated_allocation != vk::FALSE;
        let allocation = ctx.allocate(&MemoryRequest {
            requirements,
            required: vk::MemoryPropertyFlags::empty(),
            preferred: vk::MemoryPropertyFlags::DEVICE_LOCAL,
            kind: ResourceKind::Optimal,
            mapped: false,
            dedicated: driver_wants_dedicated,
            dedicated_to: DedicatedTo::Image(raw),
        })?;
        let (memory, offset) = (allocation.memory, allocation.offset);
        image.allocation = Some(allocation);
        // SAFETY: the memory satisfies the image's requirements.
        unsafe { device.bind_image_memory(raw, memory, offset) }?;
        let view_info = vk::ImageViewCreateInfo::default()
            .image(raw)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(format)
            .subresource_range(vk::ImageSubresourceRange {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                base_mip_level: 0,
                level_count: mip_levels,
                base_array_layer: 0,
                layer_count: 1,
            });
        // SAFETY: the image has memory bound and SAMPLED usage.
        image.view = unsafe { device.create_image_view(&view_info, None) }?;
        Ok(image)
    }
}

impl Drop for MipmappedImage {
    fn drop(&mut self) {
        let device = self.ctx.device();
        // SAFETY: the owner drops the image once the GPU no longer uses it
        // (retired textures wait for their last frame); view and image were
        // created on this device.
        unsafe {
            if self.view != vk::ImageView::null() {
                device.destroy_image_view(self.view, None);
            }
            device.destroy_image(self.raw, None);
        }
        if let Some(allocation) = self.allocation.take() {
            self.ctx.free(allocation);
        }
    }
}

pub(crate) struct TextureEntry {
    pub image: TextureImage,
    pub set: TextureSet,
    /// Sampled as coverage in the red channel (`R8` formats).
    pub coverage: bool,
    pub mip_levels: u32,
    /// The layout the renderer last left it in (owned textures); imported
    /// textures are always assumed to be in `SHADER_READ_ONLY_OPTIMAL`.
    pub layout: vk::ImageLayout,
    pub imported: bool,
    /// The frame serial that last used it.
    pub last_used: u64,
}

/// A copy from the frame's staging data into a texture.
#[derive(Clone, Copy)]
pub(crate) struct PendingUpload {
    pub texture: u64,
    pub area: IRect,
    /// Offset in [`Registry::staging`].
    pub offset: usize,
    /// Regenerate the mip chain afterwards.
    pub mipmaps: bool,
}

pub(crate) struct Registry {
    pub entries: HashMap<u64, TextureEntry>,
    next_id: u64,
    /// Ids of dropped [`crate::Texture`]s, filled by their `Drop`.
    pub dropped: Rc<RefCell<Vec<u64>>>,
    /// Entries waiting for the GPU: destroyed once the timeline reaches
    /// the serial.
    retired: Vec<(u64, TextureEntry)>,
    pub uploads: Vec<PendingUpload>,
    pub staging: Vec<u8>,
    /// The external textures' state (`external.rs`), by texture id.
    pub external: HashMap<u64, ExternalState>,
    /// States of retired external textures, destroyed with their entries.
    retired_external: Vec<(u64, ExternalState)>,
}

impl Registry {
    pub fn new() -> Registry {
        Registry {
            entries: HashMap::new(),
            next_id: 1,
            dropped: Rc::new(RefCell::new(Vec::new())),
            retired: Vec::new(),
            uploads: Vec::new(),
            staging: Vec::new(),
            external: HashMap::new(),
            retired_external: Vec::new(),
        }
    }

    /// Creates a texture image with its descriptor set; its content comes
    /// from a later [`Registry::queue_upload`].
    pub fn create(
        &mut self,
        gpu: &mut Gpu,
        width: u32,
        height: u32,
        format: vk::Format,
        mip_levels: u32,
    ) -> Result<u64, Error> {
        let image = TextureImage::new(&gpu.ctx, width, height, format, mip_levels)?;
        let set = gpu.texture_set(image.view, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)?;
        Ok(self.insert(TextureEntry {
            image,
            set,
            coverage: format == vk::Format::R8_UNORM,
            mip_levels,
            layout: vk::ImageLayout::UNDEFINED,
            imported: false,
            last_used: 0,
        }))
    }

    pub fn insert(&mut self, entry: TextureEntry) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.entries.insert(id, entry);
        id
    }

    /// Queues `pixels` (tightly packed rows of `area`) for upload.
    pub fn queue_upload(&mut self, texture: u64, area: IRect, pixels: &[u8], mipmaps: bool) {
        // Copy offsets must be multiples of the texel size; 4 covers every
        // format used here.
        while !self.staging.len().is_multiple_of(4) {
            self.staging.push(0);
        }
        let offset = self.staging.len();
        self.staging.extend_from_slice(pixels);
        self.uploads.push(PendingUpload {
            texture,
            area,
            offset,
            mipmaps,
        });
    }

    /// The layouts of the textures with pending uploads, which a frame's
    /// recording changes: a frame that fails before its submission restores
    /// them ([`Registry::restore_layouts`]) and leaves the uploads queued.
    pub fn snapshot(&self) -> UploadSnapshot {
        UploadSnapshot {
            layouts: self
                .uploads
                .iter()
                .filter_map(|u| self.entries.get(&u.texture).map(|e| (u.texture, e.layout)))
                .collect(),
        }
    }

    /// Undoes the layout changes of a frame that was never submitted.
    pub fn restore_layouts(&mut self, snapshot: UploadSnapshot) {
        for (id, layout) in snapshot.layouts {
            if let Some(entry) = self.entries.get_mut(&id) {
                entry.layout = layout;
            }
        }
    }

    /// The pending uploads were submitted.
    pub fn uploads_submitted(&mut self) {
        self.uploads.clear();
        self.staging.clear();
    }

    /// Moves dropped textures to the retired list (they wait for the
    /// frames that used them).
    pub fn collect_dropped(&mut self) {
        let dropped: Vec<u64> = self.dropped.borrow_mut().drain(..).collect();
        for id in dropped {
            self.retire(id);
        }
    }

    pub fn retire(&mut self, id: u64) {
        if let Some(entry) = self.entries.remove(&id) {
            self.uploads.retain(|u| u.texture != id);
            if let Some(state) = self.external.remove(&id) {
                self.retired_external.push((entry.last_used, state));
            }
            self.retired.push((entry.last_used, entry));
        }
    }

    /// Destroys retired textures whose last frame completed.
    pub fn destroy_completed(&mut self, gpu: &Gpu, completed: u64) {
        // The swizzled views go before their images.
        let mut i = 0;
        while i < self.retired_external.len() {
            if self.retired_external[i].0 <= completed {
                let (_, mut state) = self.retired_external.swap_remove(i);
                state.destroy(gpu);
            } else {
                i += 1;
            }
        }
        let mut i = 0;
        while i < self.retired.len() {
            if self.retired[i].0 <= completed {
                let (_, entry) = self.retired.swap_remove(i);
                gpu.free_texture_set(entry.set);
                drop(entry.image);
            } else {
                i += 1;
            }
        }
    }

    /// The external textures the frame `serial` samples, with the queue
    /// family each rests in between frames.
    pub fn sampled_external(&self, serial: u64) -> Vec<(u64, vk::Image, u32)> {
        self.external
            .iter()
            .filter_map(|(id, state)| {
                let entry = self.entries.get(id)?;
                (entry.last_used == serial).then_some((*id, entry.image.raw, state.family))
            })
            .collect()
    }

    /// Destroys everything (the device is idle).
    pub fn clear(&mut self, gpu: &Gpu) {
        self.collect_dropped();
        // The swizzled views go before their images.
        for (_, mut state) in self.external.drain() {
            state.destroy(gpu);
        }
        for (_, entry) in self.entries.drain() {
            gpu.free_texture_set(entry.set);
        }
        self.destroy_completed(gpu, u64::MAX);
    }
}

/// Texture layouts as they were before a frame was recorded
/// ([`Registry::snapshot`]).
pub(crate) struct UploadSnapshot {
    layouts: Vec<(u64, vk::ImageLayout)>,
}

/// An offscreen image of the pool. Its extent may exceed the size a frame
/// asks for (sizes are rounded up to buckets and larger free images are
/// reused): a pass renders into the top-left `width × height` texels, and
/// whatever samples it maps its coordinates onto that sub-rectangle and
/// clamps them to its edge texels (`image.frag`, `blur_*.frag`).
pub(crate) struct Offscreen {
    pub image: Image,
    pub set: TextureSet,
    pub layout: vk::ImageLayout,
    /// The frame serial that last used it (an image is used once per
    /// frame).
    pub used_in: u64,
    /// When a frame last acquired it.
    pub used_at: Instant,
}

impl Offscreen {
    /// Texel bytes (`OFFSCREEN_FORMAT` has four bytes per texel).
    pub fn bytes(&self) -> u64 {
        self.image.extent.width as u64 * self.image.extent.height as u64 * 4
    }
}

/// When pooled offscreen images are freed ([`OffscreenPool::trim`]).
pub(crate) struct TrimPolicy {
    /// The last frame serial the GPU completed: younger images are in use.
    pub completed: u64,
    /// The serial of the last submitted frame.
    pub serial: u64,
    pub now: Instant,
    /// Images unused for this many frames are freed...
    pub keep_frames: u64,
    /// ... and so are images unused for this long (frames stop when the
    /// windows are idle, so the serial alone would keep them forever).
    pub keep_time: Duration,
    /// Above this many bytes, the least recently used images are freed
    /// too, except those of the last `recent_frames` frames.
    pub budget: u64,
    pub recent_frames: u64,
}

/// The pool of offscreen images of layer passes and blur levels.
pub(crate) struct OffscreenPool {
    pub images: Vec<Offscreen>,
    /// The device's largest image side.
    max_dimension: u32,
}

/// A free image at most this many times the bucketed area asked for is
/// reused; larger ones are left to be trimmed.
const REUSE_AREA_FACTOR: u64 = 2;

/// The side of the images allocated for `n` texels: `n` rounded up to a
/// multiple of an eighth of the largest power of two not above it (the
/// step clamped to 16..=256), at most `max` (and never below `n`). Sizes
/// an animation passes through then share images, less than 12.5 % (or
/// 16 texels) larger.
pub(crate) fn bucket(n: u32, max: u32) -> u32 {
    let floor_pow2 = 1u32 << (31 - n.max(1).leading_zeros());
    let step = (floor_pow2 / 8).clamp(16, 256);
    n.div_ceil(step).saturating_mul(step).min(max).max(n)
}

impl OffscreenPool {
    pub fn new(max_dimension: u32) -> OffscreenPool {
        OffscreenPool {
            images: Vec::new(),
            max_dimension,
        }
    }

    /// An image of at least `width × height` not yet used in frame
    /// `serial`: the smallest such free image unless it is much larger
    /// than needed, else a new one of the bucketed size.
    pub fn acquire(
        &mut self,
        gpu: &mut Gpu,
        width: u32,
        height: u32,
        serial: u64,
        now: Instant,
    ) -> Result<usize, Error> {
        let bucket_w = bucket(width, self.max_dimension);
        let bucket_h = bucket(height, self.max_dimension);
        let limit = REUSE_AREA_FACTOR * bucket_w as u64 * bucket_h as u64;
        let best = self
            .images
            .iter()
            .enumerate()
            .filter(|(_, o)| {
                let e = o.image.extent;
                o.used_in != serial
                    && e.width >= width
                    && e.height >= height
                    && e.width as u64 * e.height as u64 <= limit
            })
            .min_by_key(|(_, o)| o.image.extent.width as u64 * o.image.extent.height as u64)
            .map(|(i, _)| i);
        if let Some(i) = best {
            self.images[i].used_in = serial;
            self.images[i].used_at = now;
            return Ok(i);
        }
        let image = Image::new(
            &gpu.ctx,
            &ImageDesc::new(
                bucket_w,
                bucket_h,
                OFFSCREEN_FORMAT,
                vk::ImageUsageFlags::COLOR_ATTACHMENT
                    | vk::ImageUsageFlags::SAMPLED
                    | vk::ImageUsageFlags::TRANSFER_SRC,
            ),
        )?;
        let set = gpu.texture_set(image.view, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)?;
        self.images.push(Offscreen {
            image,
            set,
            layout: vk::ImageLayout::UNDEFINED,
            used_in: serial,
            used_at: now,
        });
        Ok(self.images.len() - 1)
    }

    /// Frees the images `policy` selects among those whose frames
    /// completed. Indices returned by [`OffscreenPool::acquire`] change, so
    /// this runs between frames.
    pub fn trim(&mut self, gpu: &Gpu, policy: &TrimPolicy) {
        let idle = |o: &Offscreen| o.used_in <= policy.completed;
        let stale = |o: &Offscreen| {
            policy.serial.saturating_sub(o.used_in) >= policy.keep_frames
                || policy.now.saturating_duration_since(o.used_at) >= policy.keep_time
        };
        self.remove(gpu, |_, o| idle(o) && stale(o));
        let mut bytes: u64 = self.images.iter().map(Offscreen::bytes).sum();
        if bytes <= policy.budget {
            return;
        }
        let recent = policy.serial.saturating_sub(policy.recent_frames);
        let mut candidates: Vec<usize> = (0..self.images.len())
            .filter(|&i| idle(&self.images[i]) && self.images[i].used_in < recent)
            .collect();
        candidates.sort_by_key(|&i| self.images[i].used_in);
        let mut evict = vec![false; self.images.len()];
        for i in candidates {
            if bytes <= policy.budget {
                break;
            }
            evict[i] = true;
            bytes -= self.images[i].bytes();
        }
        self.remove(gpu, |i, _| evict[i]);
    }

    /// Frees every image whose frames completed, however recently used.
    pub fn release_idle(&mut self, gpu: &Gpu, completed: u64) {
        self.remove(gpu, |_, o| o.used_in <= completed);
    }

    /// Frees the images `select` picks (by index and image); the GPU must
    /// be done with them.
    fn remove(&mut self, gpu: &Gpu, mut select: impl FnMut(usize, &Offscreen) -> bool) {
        let mut index = 0;
        self.images.retain(|o| {
            let remove = select(index, o);
            index += 1;
            if remove {
                gpu.free_texture_set(o.set);
            }
            !remove
        });
    }

    /// Forgets the tracked layouts (a recorded frame was never submitted):
    /// `UNDEFINED` is a valid old layout whatever the image is in, and
    /// offscreen content does not outlive a frame.
    pub fn forget_layouts(&mut self) {
        for o in &mut self.images {
            o.layout = vk::ImageLayout::UNDEFINED;
        }
    }

    pub fn clear(&mut self, gpu: &Gpu) {
        for o in self.images.drain(..) {
            gpu.free_texture_set(o.set);
        }
    }
}

/// A host-visible buffer of at least `size` bytes, reallocated (to the next
/// power of two) when too small.
pub(crate) fn ensure_buffer(
    gpu: &Gpu,
    buffer: &mut Option<Buffer>,
    size: usize,
    usage: vk::BufferUsageFlags,
) -> Result<(), Error> {
    let size = size.max(256) as u64;
    if buffer.as_ref().is_some_and(|b| b.size >= size) {
        return Ok(());
    }
    *buffer = Some(Buffer::new(
        &gpu.ctx,
        size.next_power_of_two(),
        usage,
        true,
    )?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::bucket;

    #[test]
    fn buckets_round_up_by_an_eighth() {
        assert_eq!(bucket(1, 16384), 16);
        assert_eq!(bucket(16, 16384), 16);
        assert_eq!(bucket(17, 16384), 32);
        assert_eq!(bucket(100, 16384), 112);
        assert_eq!(bucket(800, 16384), 832);
        assert_eq!(bucket(513, 16384), 576);
        assert_eq!(bucket(2000, 16384), 2048);
        assert_eq!(bucket(3840, 16384), 3840);
        assert_eq!(bucket(3841, 16384), 4096);
        // Never above the device limit, never below the request.
        assert_eq!(bucket(8190, 8192), 8192);
        assert_eq!(bucket(8190, 8000), 8190);
        for n in 1..5000 {
            let b = bucket(n, 16384);
            assert!(b >= n && b - n < (n / 8).max(16), "{n} -> {b}");
        }
    }
}
