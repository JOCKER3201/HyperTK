// HyperTK, no upstream counterpart: the player's scene texture output (a
// ring of dmabuf images shared between the main context and the video
// device). Owner: video-player.
//! The scene texture output of a player (module docs of `player`).

use hypertk_render::ExternalTextureOptions;
use hypertk_scene::{BufferTransform, LiveFrame};
use hypertk_vk::format::DRM_FORMAT_MOD_LINEAR;
use hypertk_vk::{Image, ImageDesc, vk};

use crate::error::Error;
use crate::player::VideoContext;
use crate::player::convert::{ConvertParams, Converter, TargetRef};
use crate::player::gpu::TargetImage;

/// Images in the ring.
const RING: usize = 3;
/// The ring's format.
const FORMAT: vk::Format = vk::Format::R8G8B8A8_UNORM;

/// One image of the ring.
struct RingImage {
    texture: hypertk_render::Texture,
    target: TargetImage,
}

/// The ring and what it shows.
#[derive(Default)]
pub(crate) struct TextureOutput {
    ring: Vec<RingImage>,
    size: (u32, u32),
    next: usize,
    serial: u64,
    /// The sequence number of the frame shown.
    pub shown: Option<u64>,
    /// The output cannot work (logged once).
    pub failed: bool,
}

impl TextureOutput {
    /// Converts a frame into the next ring image (of `size`); the frame to
    /// publish on the live texture.
    pub fn show(
        &mut self,
        ctx: &VideoContext,
        converter: &mut Converter,
        picture: &crate::decode::OutputPicture,
        params: &ConvertParams,
        size: (u32, u32),
    ) -> Result<LiveFrame, Error> {
        if self.ring.is_empty() || self.size != size {
            self.release(converter);
            self.create_ring(ctx, converter, size)?;
        }
        let index = self.next % self.ring.len();
        self.next = (index + 1) % self.ring.len();
        let image = &self.ring[index];
        let release = ctx
            .inner
            .renderer
            .borrow_mut()
            .external_release_fence(&image.texture)?;
        let submitted = converter.convert_into(
            picture,
            params,
            TargetRef::of(&image.target),
            release.into_iter().collect(),
            true,
        )?;
        ctx.inner
            .renderer
            .borrow_mut()
            .external_content_changed(&image.texture, submitted.sync_file)?;
        self.serial += 1;
        Ok(LiveFrame {
            texture: image.texture.id(),
            size,
            transform: BufferTransform::Normal,
            serial: self.serial,
        })
    }

    /// Frees the ring (the video device's imports once the conversions
    /// finished; the textures when the renderer no longer uses them).
    pub fn release(&mut self, converter: &mut Converter) {
        for image in self.ring.drain(..) {
            converter.retire_target(image.target);
            drop(image.texture);
        }
        self.shown = None;
    }

    fn create_ring(
        &mut self,
        ctx: &VideoContext,
        converter: &mut Converter,
        size: (u32, u32),
    ) -> Result<(), Error> {
        let vulkan = ctx.vulkan();
        let device = converter.device().clone();
        let main = vulkan.extensions();
        let video = device.features();
        if !(main.dmabuf && main.semaphore_sync_fd && video.dmabuf && video.semaphore_sync_fd) {
            return Err(Error::Unsupported(
                "the video texture without dmabuf and sync-file support on both Vulkan devices"
                    .into(),
            ));
        }
        if size.0 == 0 || size.1 == 0 {
            return Err(Error::Unsupported("an empty video frame".into()));
        }
        let usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::COLOR_ATTACHMENT;
        let mut modifiers: Vec<u64> = vulkan
            .format_modifiers(
                FORMAT,
                vk::FormatFeatureFlags2::SAMPLED_IMAGE | vk::FormatFeatureFlags2::COLOR_ATTACHMENT,
            )
            .iter()
            .map(|m| m.modifier)
            .collect();
        if modifiers.is_empty() {
            modifiers.push(DRM_FORMAT_MOD_LINEAR);
        }
        for _ in 0..RING {
            let image = Image::new(
                vulkan,
                &ImageDesc {
                    width: size.0,
                    height: size.1,
                    format: FORMAT,
                    usage,
                    modifiers: modifiers.clone(),
                    exportable: true,
                    host_visible: false,
                    mip_levels: 1,
                },
            )?;
            let dmabuf = image.export_dmabuf()?;
            let target = TargetImage::import(&device, &dmabuf, FORMAT)?;
            let texture = match ctx.inner.renderer.borrow_mut().import_external_texture(
                image,
                ExternalTextureOptions {
                    foreign: true,
                    opaque: true,
                },
            ) {
                Ok(texture) => texture,
                Err(e) => {
                    target.destroy(&device);
                    return Err(e.into());
                }
            };
            self.ring.push(RingImage { texture, target });
        }
        self.size = size;
        self.next = 0;
        Ok(())
    }
}
