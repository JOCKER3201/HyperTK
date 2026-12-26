//! HyperTK, no upstream counterpart: textures (uploaded and imported),
//! their deferred destruction, pending uploads, and the pool of offscreen
//! images for layers and blur passes.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use hypertk_core::geom::IRect;
use hypertk_vk::{Buffer, Image, ImageDesc, vk};

use crate::Error;
use crate::external::ExternalState;
use crate::gpu::{Gpu, TextureSet};

/// Format of offscreen layers and blur levels.
pub(crate) const OFFSCREEN_FORMAT: vk::Format = vk::Format::R8G8B8A8_UNORM;

pub(crate) struct TextureEntry {
    pub image: Image,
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
        let image = Image::new(
            &gpu.ctx,
            &ImageDesc {
                width,
                height,
                format,
                usage: vk::ImageUsageFlags::SAMPLED
                    | vk::ImageUsageFlags::TRANSFER_DST
                    | vk::ImageUsageFlags::TRANSFER_SRC,
                modifiers: Vec::new(),
                exportable: false,
                host_visible: false,
                mip_levels,
            },
        )?;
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

/// An offscreen image of the pool.
pub(crate) struct Offscreen {
    pub image: Image,
    pub set: TextureSet,
    pub layout: vk::ImageLayout,
    /// The frame serial that last used it (an image is used once per
    /// frame).
    pub used_in: u64,
}

pub(crate) struct OffscreenPool {
    pub images: Vec<Offscreen>,
}

impl OffscreenPool {
    pub fn new() -> OffscreenPool {
        OffscreenPool { images: Vec::new() }
    }

    /// An image of exactly `width × height` not yet used in frame `serial`.
    pub fn acquire(
        &mut self,
        gpu: &mut Gpu,
        width: u32,
        height: u32,
        serial: u64,
    ) -> Result<usize, Error> {
        if let Some(i) = self.images.iter().position(|o| {
            o.used_in != serial && o.image.extent.width == width && o.image.extent.height == height
        }) {
            self.images[i].used_in = serial;
            return Ok(i);
        }
        let image = Image::new(
            &gpu.ctx,
            &ImageDesc {
                width,
                height,
                format: OFFSCREEN_FORMAT,
                usage: vk::ImageUsageFlags::COLOR_ATTACHMENT
                    | vk::ImageUsageFlags::SAMPLED
                    | vk::ImageUsageFlags::TRANSFER_SRC,
                modifiers: Vec::new(),
                exportable: false,
                host_visible: false,
                mip_levels: 1,
            },
        )?;
        let set = gpu.texture_set(image.view, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)?;
        self.images.push(Offscreen {
            image,
            set,
            layout: vk::ImageLayout::UNDEFINED,
            used_in: serial,
        });
        Ok(self.images.len() - 1)
    }

    /// Drops images not used since `before` whose frames completed.
    pub fn trim(&mut self, gpu: &Gpu, before: u64, completed: u64) {
        self.images.retain(|o| {
            let keep = o.used_in >= before || o.used_in > completed;
            if !keep {
                gpu.free_texture_set(o.set);
            }
            keep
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
