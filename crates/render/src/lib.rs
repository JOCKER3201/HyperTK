// HyperTK, no upstream counterpart.
//! Vulkan renderer of HyperTK's scene.
//!
//! HyperTK, no upstream counterpart. The public interface is fixed in
//! docs/API.md, section 7.
//!
//! [`Renderer::render`] draws a [`Scene`](hypertk_scene::Scene) into a
//! Vulkan image with dynamic rendering: the damaged area only (scissor),
//! batched by pipeline into instanced draws, rectangles and clips as signed
//! distance fields, glyphs from an R8 atlas (colour glyphs in an RGBA
//! atlas), offscreen layers from a pool, dual Kawase blur, analytic
//! shadows, and shader nodes with Qt's `ShaderEffect` contract.
//!
//! Primitives are instances read from a storage buffer (`shaders/common.glsl`
//! describes the layout); rectangles, images, glyphs and composites share
//! one pipeline layout. Textures are bound one descriptor set each (up to
//! `max_textures` per pool): naga's GLSL frontend has no arrays of
//! textures, so the bindless array of the design is not expressible in the
//! shaders, and draws are batched per texture instead.
//!
//! Rounded clips are evaluated per fragment for the innermost rounded (or
//! rotated) clip; outer clips act through their bounding box (scissor).
//! A shader node evaluates no clip itself: under a rounded or rotated clip
//! it is drawn into an offscreen pass composited with that clip (batch-4
//! integration; before, such nodes were clipped by scissor only).
//!
//! Colour (ARCHITECTURE.md section 6): targets are `UNORM`; colours are
//! sRGB-encoded and blended premultiplied (`ONE, ONE_MINUS_SRC_ALPHA`) in
//! encoded space, as Qt Quick and Android do. `!Send`.

#![deny(unsafe_op_in_unsafe_fn)]

mod atlas;
mod collect;
mod external;
mod gpu;
mod prim;
mod record;
pub mod testing;
mod textures;

/// The renderer's own shaders, compiled by `build.rs`.
mod shaders {
    include!(concat!(env!("OUT_DIR"), "/shaders.rs"));
}

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;
use std::time::{Duration, Instant};

use hypertk_core::geom::{Color, IRect, Region};
use hypertk_scene::{Scene, TextureId};
use hypertk_text::{FontDb, Rasterizer};
use hyperwm_vulkan::{Buffer, CommandPool, Context, Image, ImageDesc, TimelineSemaphore, vk};

use crate::atlas::Atlas;
use crate::gpu::Gpu;
use crate::record::FrameSlot;
use crate::textures::{OffscreenPool, Registry, TextureEntry, TextureImage, TrimPolicy};

pub use crate::external::ExternalTextureOptions;

/// An error of the renderer.
#[derive(Debug)]
pub enum Error {
    /// A Vulkan error.
    Vulkan(hyperwm_vulkan::Error),
    /// A texture or target format the renderer cannot use.
    Unsupported(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Vulkan(e) => write!(f, "{e}"),
            Error::Unsupported(m) => write!(f, "unsupported: {m}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<hyperwm_vulkan::Error> for Error {
    fn from(e: hyperwm_vulkan::Error) -> Error {
        Error::Vulkan(e)
    }
}

impl From<vk::Result> for Error {
    fn from(r: vk::Result) -> Error {
        Error::Vulkan(hyperwm_vulkan::Error::Vk(r))
    }
}

/// Pixel formats of uploaded textures.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TextureFormat {
    /// RGBA, 8 bits, premultiplied, sRGB-encoded (decoded images).
    Rgba8Premultiplied,
    /// BGRA, 8 bits, premultiplied (captures in that order).
    Bgra8Premultiplied,
    /// One coverage or alpha byte per pixel.
    Alpha8,
}

/// A texture the renderer owns. Dropping it frees the texture once the GPU
/// no longer uses it; nodes still naming its id draw nothing.
pub struct Texture {
    id: TextureId,
    width: u32,
    height: u32,
    dropped: Rc<RefCell<Vec<u64>>>,
}

impl Texture {
    /// The id scene nodes use.
    pub fn id(&self) -> TextureId {
        self.id
    }

    /// Size in texels.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}

impl Drop for Texture {
    fn drop(&mut self) {
        self.dropped.borrow_mut().push(self.id.0);
    }
}

/// A semaphore the render submission waits for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SemaphoreWait {
    /// The semaphore.
    pub semaphore: vk::Semaphore,
    /// The timeline value (0 for binary semaphores).
    pub value: u64,
    /// The stages that wait.
    pub stages: vk::PipelineStageFlags2,
}

/// A semaphore the render submission signals.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SemaphoreSignal {
    /// The semaphore.
    pub semaphore: vk::Semaphore,
    /// The timeline value (0 for binary semaphores).
    pub value: u64,
    /// The stages after which it signals.
    pub stages: vk::PipelineStageFlags2,
}

/// Where and how a frame is rendered.
pub struct RenderTarget<'a> {
    /// The colour attachment (a `UNORM` format; `COLOR_ATTACHMENT` usage).
    pub image: &'a Image,
    /// The layout the image is in: `UNDEFINED` when its content does not
    /// matter (buffer age 0), otherwise its last layout.
    pub old_layout: vk::ImageLayout,
    /// The layout to leave it in (`GENERAL` for dmabufs handed to the
    /// compositor, `TRANSFER_SRC_OPTIMAL` for readbacks).
    pub final_layout: vk::ImageLayout,
    /// Transfer ownership to `VK_QUEUE_FAMILY_FOREIGN_EXT` at the end (a
    /// dmabuf the compositor reads) and acquire it back at the start.
    pub foreign: bool,
    /// Buffer pixels per logical pixel.
    pub scale: f32,
    /// What to repaint, in logical pixels (the scene's damage united with
    /// the damage of the frames the buffer missed). Pixels outside keep the
    /// image's content.
    pub damage: &'a Region,
    /// Fills the damaged area with this colour first (premultiplied
    /// transparent for overlays); `None` keeps what is there.
    pub clear: Option<Color>,
    /// Semaphores to wait for.
    pub wait: &'a [SemaphoreWait],
    /// Semaphores to signal (the binary one `hypertk-present` exports as a
    /// sync file).
    pub signal: &'a [SemaphoreSignal],
}

/// Renderer options.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RendererOptions {
    /// Descriptors in the bindless texture array.
    pub max_textures: u32,
    /// Side of each glyph atlas page in texels.
    pub atlas_size: u32,
    /// Frames that may be in flight before [`Renderer::render`] waits.
    pub frames_in_flight: u32,
}

impl Default for RendererOptions {
    fn default() -> Self {
        RendererOptions {
            max_textures: 4096,
            atlas_size: 1024,
            frames_in_flight: 3,
        }
    }
}

/// The size of the renderer's pool of offscreen images (the targets of
/// layers and blur levels), from [`Renderer::offscreen_stats`].
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct OffscreenStats {
    /// Pooled images, in use or kept for reuse.
    pub images: usize,
    /// Their texel bytes (width × height × 4; the driver may round the
    /// allocations up).
    pub bytes: u64,
}

/// The renderer of one Vulkan device; shared by every window of a process.
pub struct Renderer {
    pub(crate) options: RendererOptions,
    pub(crate) registry: Registry,
    pub(crate) atlas: Atlas,
    pub(crate) rasterizer: Rasterizer,
    pub(crate) offscreen: OffscreenPool,
    pub(crate) frames: Vec<FrameSlot>,
    pub(crate) frame_pool: vk::DescriptorPool,
    pub(crate) timeline: TimelineSemaphore,
    pub(crate) command_pool: CommandPool,
    /// The serial of the last submitted frame (the timeline's target).
    pub(crate) serial: u64,
    /// The 1×1 white texture (default mask, missing textures).
    pub(crate) white: u64,
    pub(crate) gpu: Gpu,
}

/// Offscreen images unused for this many frames are freed (every frame
/// trims the pool, and so does [`Renderer::trim`]).
const OFFSCREEN_KEEP_FRAMES: u64 = 30;

/// Offscreen images unused for this long are freed too: frames stop when
/// the windows are idle, so the frame count alone would keep them.
const OFFSCREEN_KEEP_TIME: Duration = Duration::from_secs(1);

/// Bytes of offscreen images above which the least recently used ones are
/// freed at once (those of the last [`OFFSCREEN_RECENT_FRAMES`] frames
/// stay: the current scene needs them).
const OFFSCREEN_BUDGET: u64 = 256 << 20;

/// Frames whose offscreen images the byte budget never frees.
const OFFSCREEN_RECENT_FRAMES: u64 = 8;

/// Atlas pages unused for this many frames are freed (every frame trims,
/// and so does [`Renderer::trim`]).
const ATLAS_KEEP_FRAMES: u64 = 600;

impl Renderer {
    /// Creates pipelines (from the pipeline cache), the descriptor pools of
    /// the textures (`max_textures` sets per pool), the atlases' bookkeeping
    /// and the command pool.
    pub fn new(ctx: &Context, options: RendererOptions) -> Result<Renderer, Error> {
        if options.frames_in_flight == 0 || options.atlas_size < 64 {
            return Err(Error::Unsupported(format!("renderer options {options:?}")));
        }
        let mut gpu = Gpu::new(ctx, options.max_textures)?;
        // The pipelines of the offscreen format exist from the start.
        for kind in [
            gpu::PipelineKind::Rect,
            gpu::PipelineKind::Image,
            gpu::PipelineKind::BlurDown,
            gpu::PipelineKind::BlurUp,
        ] {
            gpu.pipeline(kind, textures::OFFSCREEN_FORMAT)?;
        }
        let command_pool = CommandPool::new(ctx, ctx.graphics_queue().family())?;
        let timeline = TimelineSemaphore::new(ctx, 0)?;
        let count = options.frames_in_flight;
        let sizes = [vk::DescriptorPoolSize {
            ty: vk::DescriptorType::STORAGE_BUFFER,
            descriptor_count: 2 * count,
        }];
        let info = vk::DescriptorPoolCreateInfo::default()
            .max_sets(count)
            .pool_sizes(&sizes);
        // SAFETY: valid create info on a live device.
        let frame_pool = unsafe { gpu.device.create_descriptor_pool(&info, None) }?;
        let layouts = vec![gpu.frame_set_layout; count as usize];
        let alloc = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(frame_pool)
            .set_layouts(&layouts);
        // SAFETY: the pool was sized for exactly these sets.
        let sets = unsafe { gpu.device.allocate_descriptor_sets(&alloc) }?;
        let mut frames = Vec::with_capacity(count as usize);
        for set in sets {
            frames.push(FrameSlot::new(&gpu, &command_pool, set)?);
        }
        let max_dimension = gpu.max_image_dimension;
        let mut registry = Registry::new();
        let white = registry.create(&mut gpu, 1, 1, vk::Format::R8G8B8A8_UNORM, 1)?;
        registry.queue_upload(white, IRect::new(0, 0, 1, 1), &[255; 4], false);
        Ok(Renderer {
            options,
            registry,
            atlas: Atlas::new(options.atlas_size),
            rasterizer: Rasterizer::new(),
            offscreen: OffscreenPool::new(max_dimension),
            frames,
            frame_pool,
            timeline,
            command_pool,
            serial: 0,
            white,
            gpu,
        })
    }

    /// Uploads a texture (`pixels` tightly packed rows); with `mipmaps`, the
    /// levels are generated by blits.
    pub fn create_texture(
        &mut self,
        width: u32,
        height: u32,
        format: TextureFormat,
        pixels: &[u8],
        mipmaps: bool,
    ) -> Result<Texture, Error> {
        let (vk_format, bpp) = texture_format(format);
        if width == 0 || height == 0 {
            return Err(Error::Unsupported(format!(
                "empty texture {width}×{height}"
            )));
        }
        let expected = width as usize * height as usize * bpp;
        if pixels.len() != expected {
            return Err(Error::Unsupported(format!(
                "texture {width}×{height} {format:?} needs {expected} bytes, got {}",
                pixels.len()
            )));
        }
        let mip_levels = if mipmaps {
            32 - width.max(height).leading_zeros()
        } else {
            1
        };
        let id = self
            .registry
            .create(&mut self.gpu, width, height, vk_format, mip_levels)?;
        self.registry.queue_upload(
            id,
            IRect::new(0, 0, width as i32, height as i32),
            pixels,
            mip_levels > 1,
        );
        Ok(Texture {
            id: TextureId(id),
            width,
            height,
            dropped: self.registry.dropped.clone(),
        })
    }

    /// Replaces part of a texture.
    pub fn update_texture(
        &mut self,
        texture: &Texture,
        area: IRect,
        pixels: &[u8],
    ) -> Result<(), Error> {
        let id = texture.id.0;
        let Some(entry) = self.registry.entries.get(&id) else {
            return Err(Error::Unsupported(format!("texture {id} does not exist")));
        };
        if entry.imported {
            return Err(Error::Unsupported(
                "imported textures cannot be updated".into(),
            ));
        }
        let extent = entry.image.extent;
        if area.x < 0
            || area.y < 0
            || area.width <= 0
            || area.height <= 0
            || (area.x + area.width) as u32 > extent.width
            || (area.y + area.height) as u32 > extent.height
        {
            return Err(Error::Unsupported(format!(
                "area {area:?} outside the {}×{} texture",
                extent.width, extent.height
            )));
        }
        let bpp = format_bytes(entry.image.format);
        let expected = area.width as usize * area.height as usize * bpp;
        if pixels.len() != expected {
            return Err(Error::Unsupported(format!(
                "update of {area:?} needs {expected} bytes, got {}",
                pixels.len()
            )));
        }
        let mipmaps = entry.mip_levels > 1;
        self.registry.queue_upload(id, area, pixels, mipmaps);
        Ok(())
    }

    /// Takes an image as a texture (dmabuf imports, video frames, window
    /// captures); it must have `SAMPLED` usage and be in
    /// `SHADER_READ_ONLY_OPTIMAL` or `GENERAL` when drawn.
    pub fn import_texture(&mut self, image: Image) -> Result<Texture, Error> {
        let set = self
            .gpu
            .texture_set(image.view, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)?;
        let (width, height) = (image.extent.width, image.extent.height);
        let coverage = image.format == vk::Format::R8_UNORM;
        let image = TextureImage::from_image(image);
        let mip_levels = image.mip_levels;
        let id = self.registry.insert(TextureEntry {
            image,
            set,
            coverage,
            mip_levels,
            layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            imported: true,
            last_used: 0,
        });
        Ok(Texture {
            id: TextureId(id),
            width,
            height,
            dropped: self.registry.dropped.clone(),
        })
    }

    /// Records and submits one frame of `scene` into `target`. Returns after
    /// the submission (the work runs on the GPU; `target.signal` tells when
    /// it is done). Glyphs missing from the atlas are rasterised from
    /// `fonts`.
    pub fn render(
        &mut self,
        scene: &Scene,
        target: &RenderTarget<'_>,
        fonts: &FontDb,
    ) -> Result<(), Error> {
        let extent = target.image.extent;
        let full = IRect::new(0, 0, extent.width as i32, extent.height as i32);
        // The region's rectangles may overlap (and rounding out to pixels
        // makes neighbours overlap): split them so that each pixel is drawn
        // once when the damage is drawn rectangle by rectangle.
        let damage: Vec<IRect> = prim::disjoint(
            &target
                .damage
                .to_pixels(target.scale)
                .into_iter()
                .map(|r| prim::intersect(r, full))
                .filter(|r| !prim::is_empty(*r))
                .collect::<Vec<_>>(),
        );
        self.render_frame(scene, target, &damage, fonts, None)?;
        Ok(())
    }

    /// Renders the whole scene offscreen into a new
    /// `width × height` RGBA8 (premultiplied) image at `scale`, waits, and
    /// returns the pixels (render tests).
    pub fn render_to_pixels(
        &mut self,
        scene: &Scene,
        width: u32,
        height: u32,
        scale: f32,
        clear: Color,
        fonts: &FontDb,
    ) -> Result<Vec<u8>, Error> {
        if width == 0 || height == 0 {
            return Ok(Vec::new());
        }
        let image = Image::new(
            &self.gpu.ctx,
            &ImageDesc::new(
                width,
                height,
                vk::Format::R8G8B8A8_UNORM,
                vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
            ),
        )?;
        let size = width as u64 * height as u64 * 4;
        let readback = Buffer::new(
            &self.gpu.ctx,
            size,
            vk::BufferUsageFlags::TRANSFER_DST,
            true,
        )?;
        let region = Region::from_rect(hypertk_core::geom::Rect::new(
            0.0,
            0.0,
            width as f32 / scale,
            height as f32 / scale,
        ));
        let target = RenderTarget {
            image: &image,
            old_layout: vk::ImageLayout::UNDEFINED,
            final_layout: vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            foreign: false,
            scale,
            damage: &region,
            clear: Some(clear),
            wait: &[],
            signal: &[],
        };
        let damage = [IRect::new(0, 0, width as i32, height as i32)];
        let serial = self.render_frame(scene, &target, &damage, fonts, Some(&readback))?;
        self.timeline.wait(serial, None)?;
        let mut pixels = vec![0u8; size as usize];
        readback.read(0, &mut pixels);
        Ok(pixels)
    }

    /// The size of the pool of offscreen images (diagnostics and leak
    /// tests).
    pub fn offscreen_stats(&self) -> OffscreenStats {
        OffscreenStats {
            images: self.offscreen.images.len(),
            bytes: self
                .offscreen
                .images
                .iter()
                .map(|o| o.image.extent.width as u64 * o.image.extent.height as u64 * 4)
                .sum(),
        }
    }

    /// How long after the last frame [`Renderer::trim`] frees every pooled
    /// offscreen image: windows call it from a timer this long after their
    /// last frame, so the memory of layers and blurs comes back while the
    /// process is idle.
    pub const IDLE_TRIM_AFTER: Duration = OFFSCREEN_KEEP_TIME;

    /// Frees pooled offscreen images unused for 30 frames or for a second
    /// ([`Renderer::IDLE_TRIM_AFTER`]), the least recently used ones beyond
    /// a byte budget (256 MiB), atlas pages unused for 600 frames, and
    /// dropped textures the GPU is done with. Every frame does this too;
    /// call it when no frames are drawn for a while.
    pub fn trim(&mut self) {
        let completed = self.timeline.value().unwrap_or(0);
        self.registry.collect_dropped();
        self.trim_pools(completed, Instant::now());
        self.registry.destroy_completed(&self.gpu, completed);
        // Mapped memory the allocator keeps for the next staging buffer
        // goes back too (the renderer is idle).
        self.gpu.ctx.trim_memory();
    }

    /// Frees every pooled offscreen image the GPU is done with, however
    /// recently it was used (a window's surface went away). Frames that
    /// need layers or blurs again allocate new images.
    pub fn release_offscreen(&mut self) {
        let completed = self.timeline.value().unwrap_or(0);
        self.offscreen.release_idle(&self.gpu, completed);
    }

    /// The offscreen and atlas part of [`Renderer::trim`], run between
    /// frames (atlas pages go to the retired textures).
    pub(crate) fn trim_pools(&mut self, completed: u64, now: Instant) {
        self.offscreen.trim(
            &self.gpu,
            &TrimPolicy {
                completed,
                serial: self.serial,
                now,
                keep_frames: OFFSCREEN_KEEP_FRAMES,
                keep_time: OFFSCREEN_KEEP_TIME,
                budget: OFFSCREEN_BUDGET,
                recent_frames: OFFSCREEN_RECENT_FRAMES,
            },
        );
        let before = self.serial.saturating_sub(ATLAS_KEEP_FRAMES);
        if self.atlas.pages.iter().any(|page| page.last_used < before) {
            for texture in self.atlas.remove_pages(|page| page.last_used < before) {
                self.registry.retire(texture);
            }
        }
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        if let Err(e) = self.gpu.ctx.wait_idle() {
            log::warn!("waiting for the device before dropping the renderer: {e}");
        }
        self.registry.clear(&self.gpu);
        self.offscreen.clear(&self.gpu);
        for frame in &mut self.frames {
            frame.destroy(&self.gpu, &self.command_pool);
        }
        // SAFETY: the device is idle; the pool's sets are no longer used.
        unsafe {
            self.gpu
                .device
                .destroy_descriptor_pool(self.frame_pool, None);
        }
    }
}

/// The Vulkan format and bytes per texel of a texture format.
fn texture_format(format: TextureFormat) -> (vk::Format, usize) {
    match format {
        TextureFormat::Rgba8Premultiplied => (vk::Format::R8G8B8A8_UNORM, 4),
        TextureFormat::Bgra8Premultiplied => (vk::Format::B8G8R8A8_UNORM, 4),
        TextureFormat::Alpha8 => (vk::Format::R8_UNORM, 1),
    }
}

fn format_bytes(format: vk::Format) -> usize {
    match format {
        vk::Format::R8_UNORM => 1,
        _ => 4,
    }
}
