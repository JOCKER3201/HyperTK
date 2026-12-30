// HyperTK, no upstream counterpart.
//! Textures whose image another party writes (captured windows and
//! outputs): imported dmabufs sampled without a CPU copy, with explicit
//! synchronisation in both directions. Contract:
//! `docs/api/hypertk-svc-wayland.md` section 4; the svc-wayland-capture
//! agent implements it (and the code it needs in `record.rs` and
//! `textures.rs`, additively).
//!
//! **Import** ([`Renderer::import_external_texture`]): like
//! `import_texture`, plus the texture is marked external. With
//! [`ExternalTextureOptions::foreign`] the image belongs to the foreign
//! queue family between frames: a frame that samples it first records an
//! acquire barrier (`VK_QUEUE_FAMILY_FOREIGN_EXT` to the graphics family,
//! `GENERAL` to `SHADER_READ_ONLY_OPTIMAL`, the image's content kept) and,
//! after its draws, a release barrier back (`SHADER_READ_ONLY_OPTIMAL` to
//! `GENERAL`, to the foreign family). Without it the same layout
//! transitions are recorded without a queue family transfer (the image
//! rests in `GENERAL` between frames). With
//! [`ExternalTextureOptions::opaque`] the texture's view reads alpha as 1
//! (`VkComponentMapping { a: ONE }`; X formats leave the fourth byte
//! undefined).
//!
//! **Acquire** ([`Renderer::external_content_changed`]): new content was
//! written; `acquire` (a sync file; `None`: complete already) is imported
//! into a binary semaphore (`BinarySemaphore::import_sync_file`, temporary)
//! that the next submitted frame sampling the texture waits for at
//! `FRAGMENT_SHADER`; a newer call before that frame replaces the pending
//! fence (the older one is merged with `merge_sync_files` so nothing is
//! lost). The scene must be damaged where the texture shows (the element
//! changes its node or calls `Scene::damage_node`).
//!
//! **Release** ([`Renderer::external_release_fence`]): a sync file that
//! signals once every frame submitted so far that sampled the texture has
//! finished on the GPU; `None` when no submitted frame sampled it since it
//! was imported, or when the driver reported the last such frame's signal
//! as complete already (software drivers export a signalled payload as
//! fd -1): the producer may hand the buffer back at once. Built from an
//! exportable binary semaphore that each submission sampling external
//! textures signals (`BinarySemaphore::export_sync_file`), one per frame
//! slot, exported once right after the submission and duplicated per
//! request. Without `Extensions::semaphore_sync_fd` no release fence can be
//! made: [`Error::Unsupported`] once a frame sampled the texture.
//!
//! Dropping the [`Texture`] works as for every texture: the image is
//! destroyed once the GPU no longer uses it.

use std::os::fd::{AsFd, OwnedFd};
use std::rc::Rc;

use hyperwm_vulkan::sync::{merge_sync_files, wait_sync_file};
use hyperwm_vulkan::{Image, vk};

use crate::gpu::Gpu;
use crate::textures::{TextureEntry, TextureImage};
use crate::{Error, Renderer, Texture};

/// How an external texture is synchronised and sampled.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct ExternalTextureOptions {
    /// The image is a dmabuf another process writes: acquire it from and
    /// release it to `VK_QUEUE_FAMILY_FOREIGN_EXT` around every frame that
    /// samples it (requires `Extensions::queue_family_foreign`; without it,
    /// `VK_QUEUE_FAMILY_EXTERNAL`).
    pub foreign: bool,
    /// Alpha reads as 1 (X formats).
    pub opaque: bool,
}

/// The renderer's bookkeeping of one external texture (kept in
/// `Registry::external` under the texture's id).
pub(crate) struct ExternalState {
    /// The queue family the image rests in between frames
    /// (`QUEUE_FAMILY_FOREIGN_EXT`, `QUEUE_FAMILY_EXTERNAL`, or
    /// `QUEUE_FAMILY_IGNORED` without a transfer).
    pub family: u32,
    /// The swizzled view of an opaque texture (destroyed with the state).
    pub opaque_view: Option<vk::ImageView>,
    /// The acquire fence the next sampling frame waits for.
    pub pending_acquire: Option<OwnedFd>,
    /// The content changed without a fence after the last sampling frame
    /// (nothing to wait for).
    pub sampled: bool,
    /// The release fence of the frames submitted so far that sampled it.
    pub release: Option<Rc<OwnedFd>>,
}

impl ExternalState {
    /// Destroys the state's Vulkan objects (the GPU no longer uses them).
    pub fn destroy(&mut self, gpu: &Gpu) {
        if let Some(view) = self.opaque_view.take() {
            // SAFETY: the texture's last frame completed (the caller
            // destroys retired states only then) and the view was created
            // on this device.
            unsafe { gpu.device.destroy_image_view(view, None) };
        }
    }

    /// A frame that samples the texture was submitted; `fence` is the
    /// frame's release sync file (`None`: complete already).
    pub fn frame_submitted(&mut self, fence: Option<&Rc<OwnedFd>>) {
        self.sampled = true;
        let Some(fence) = fence else {
            return;
        };
        // An earlier frame that has not finished yet is kept in the new
        // fence (one queue completes in order, but the contract does not
        // depend on it).
        let merged = match self.release.take() {
            Some(old)
                if !wait_sync_file(old.as_fd(), Some(std::time::Duration::ZERO))
                    .unwrap_or(true) =>
            {
                merge_sync_files(old.as_fd(), fence.as_fd())
                    .map(Rc::new)
                    .unwrap_or_else(|_| fence.clone())
            }
            _ => fence.clone(),
        };
        self.release = Some(merged);
    }
}

/// The queue family an external image of `options` rests in.
fn resting_family(gpu: &Gpu, options: ExternalTextureOptions) -> u32 {
    if !options.foreign {
        vk::QUEUE_FAMILY_IGNORED
    } else if gpu.ctx.extensions().queue_family_foreign {
        vk::QUEUE_FAMILY_FOREIGN_EXT
    } else {
        vk::QUEUE_FAMILY_EXTERNAL
    }
}

/// A view of `image` whose alpha reads as 1.
fn opaque_view(gpu: &Gpu, image: &Image) -> Result<vk::ImageView, Error> {
    let info = vk::ImageViewCreateInfo::default()
        .image(image.raw)
        .view_type(vk::ImageViewType::TYPE_2D)
        .format(image.format)
        .components(vk::ComponentMapping {
            r: vk::ComponentSwizzle::IDENTITY,
            g: vk::ComponentSwizzle::IDENTITY,
            b: vk::ComponentSwizzle::IDENTITY,
            a: vk::ComponentSwizzle::ONE,
        })
        .subresource_range(vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        });
    // SAFETY: `image` is a live image of this device with SAMPLED usage.
    Ok(unsafe { gpu.device.create_image_view(&info, None) }?)
}

impl Renderer {
    /// Takes `image` (`SAMPLED` usage) as an external texture.
    pub fn import_external_texture(
        &mut self,
        image: Image,
        options: ExternalTextureOptions,
    ) -> Result<Texture, Error> {
        let opaque = if options.opaque {
            Some(opaque_view(&self.gpu, &image)?)
        } else {
            None
        };
        let view = opaque.unwrap_or(image.view);
        let set = match self
            .gpu
            .texture_set(view, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
        {
            Ok(set) => set,
            Err(e) => {
                if let Some(view) = opaque {
                    // SAFETY: the view was just created and is unused.
                    unsafe { self.gpu.device.destroy_image_view(view, None) };
                }
                return Err(e);
            }
        };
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
        self.registry.external.insert(
            id,
            ExternalState {
                family: resting_family(&self.gpu, options),
                opaque_view: opaque,
                pending_acquire: None,
                sampled: false,
                release: None,
            },
        );
        Ok(Texture {
            id: hypertk_scene::TextureId(id),
            width,
            height,
            dropped: self.registry.dropped.clone(),
        })
    }

    /// The external texture has new content; the next frame that samples
    /// it waits for `acquire`. [`Error::Unsupported`] for a texture that is
    /// not external.
    pub fn external_content_changed(
        &mut self,
        texture: &Texture,
        acquire: Option<OwnedFd>,
    ) -> Result<(), Error> {
        let id = texture.id().0;
        let Some(state) = self.registry.external.get_mut(&id) else {
            return Err(Error::Unsupported(format!(
                "texture {id} is not an external texture"
            )));
        };
        let Some(acquire) = acquire else {
            return Ok(());
        };
        state.pending_acquire = Some(match state.pending_acquire.take() {
            Some(older) => match merge_sync_files(older.as_fd(), acquire.as_fd()) {
                Ok(merged) => merged,
                Err(e) => {
                    // Waiting for the newer fence alone could sample
                    // unfinished content of the older write: wait here.
                    log::warn!("merging acquire fences failed ({e}); waiting for the older one");
                    let _ = wait_sync_file(older.as_fd(), None);
                    acquire
                }
            },
            None => acquire,
        });
        Ok(())
    }

    /// A sync file that signals when every submitted frame that sampled the
    /// external texture has finished; `None` when none is pending.
    pub fn external_release_fence(&mut self, texture: &Texture) -> Result<Option<OwnedFd>, Error> {
        let id = texture.id().0;
        let Some(state) = self.registry.external.get(&id) else {
            return Err(Error::Unsupported(format!(
                "texture {id} is not an external texture"
            )));
        };
        if let Some(release) = &state.release {
            return Ok(Some(
                release
                    .try_clone()
                    .map_err(|e| Error::Vulkan(hyperwm_vulkan::Error::Io(e)))?,
            ));
        }
        if state.sampled && !self.gpu.ctx.extensions().semaphore_sync_fd {
            return Err(Error::Unsupported(
                "release fences need VK_KHR_external_semaphore_fd with SYNC_FD".into(),
            ));
        }
        Ok(None)
    }
}
