//! HyperTK, no upstream counterpart: the embedded backend's images (docs/EMBEDDED.md section 5.4,
//! 5.5; unit embed-draw).
//!
//! Interface (embedded/mod.rs, "The pixels"): one [`WindowImages`] pool per window.
//!
//! A window's frames are drawn into the images of its pool on the shared device. The compositor
//! reads the image a `ShellImage` handed over until a later image replaces it or its element goes,
//! and reports `ImageReleased` once its last read has completed on the GPU; only then is the image
//! drawn into again (hyperwm-embed's render rules). Since an image is reused a few frames after it
//! was last drawn, its content misses the damage drawn into the other images meanwhile: each image
//! keeps that damage (`missed`) and the next draw into it repaints it too, as the client backend
//! repaints by buffer age.

use hypertk_core::geom::{Rect, Region};
use hyperwm_embed::ImageId;

use crate::gpu::vk;
use crate::gpu::vulkan::{Context, Image, ImageDesc};
use crate::window::{WeakWindow, Window};

/// The most images one window keeps. Two suffice while the compositor releases each replaced image
/// before the next frame (it shows one and the window draws the next); the third absorbs a release
/// that comes a frame late.
pub(crate) const MAX_IMAGES: usize = 3;

/// The usage of a pool image: drawn by the renderer, sampled by the compositor, and readable by
/// transfers (screen capture and the fake host's read-back copy the compositor's inputs).
const USAGE: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::COLOR_ATTACHMENT.as_raw()
        | vk::ImageUsageFlags::SAMPLED.as_raw()
        | vk::ImageUsageFlags::TRANSFER_SRC.as_raw(),
);

/// One image of a pool.
struct PoolImage {
    image: Image,
    /// The id it was last handed over under, while the compositor may read it (until
    /// `ImageReleased`).
    held: Option<ImageId>,
    /// Its content is defined (it was drawn once and left in `SHADER_READ_ONLY_OPTIMAL`).
    drawn: bool,
    /// The damage drawn into the pool's other images since this one was last drawn.
    missed: Region,
}

impl PoolImage {
    fn fits(&self, width: u32, height: u32, format: vk::Format) -> bool {
        self.image.extent.width == width
            && self.image.extent.height == height
            && self.image.format == format
    }
}

/// The image of a pool chosen for the next draw.
pub(crate) struct DrawTarget<'a> {
    /// The image.
    pub(crate) image: &'a Image,
    /// The layout it is in (`UNDEFINED` for a new image, whose content does not matter).
    pub(crate) old_layout: vk::ImageLayout,
    /// What to repaint, in logical pixels: the frame's damage and what the image missed (everything
    /// for a new image).
    pub(crate) repaint: Region,
}

/// The image pool of one window on the shared device: an image is reused only after the compositor
/// released it.
#[derive(Default)]
pub(crate) struct WindowImages {
    images: Vec<PoolImage>,
    /// The window the pool draws (set by the first draw): once it is unmapped, closed or gone,
    /// released images are freed at once.
    window: Option<WeakWindow>,
    /// The image the last draw went into (the window's current content), by index.
    current: Option<usize>,
    /// The last draw failed (no image could be made or the render failed); cleared by the next
    /// successful draw, so a persistent failure is logged once.
    failing: bool,
}

impl WindowImages {
    /// The compositor released `image` (`Event::ImageReleased`); true when it was one of this
    /// pool's.
    pub(crate) fn released(&mut self, image: ImageId) -> bool {
        let Some(index) = self.images.iter().position(|i| i.held == Some(image)) else {
            return false;
        };
        self.images[index].held = None;
        // An unmapped window (hidden, its element removed before the compositor's release) draws
        // nothing until it maps again, and a remap repaints it whole: like the client backend,
        // which frees its buffers when a window hides, it keeps no images meanwhile.
        let not_drawing = self.window.as_ref().is_none_or(|window| {
            window
                .upgrade()
                .is_none_or(|w| w.is_closed() || w.surface_identity().is_none())
        });
        if not_drawing {
            // Free what the compositor no longer reads (its reads completed, and the draws were
            // submitted before them on the same queue).
            self.retain(|i| i.held.is_some());
        }
        true
    }

    /// Drops every image (the window's element went; the GPU is idle when a shell object drops).
    pub(crate) fn clear(&mut self) {
        self.images.clear();
        self.current = None;
    }

    /// Whether the pool has drawn the window's content at `width` × `height` in `format` (a frame
    /// without damage keeps showing it).
    pub(crate) fn has_current(&self, width: u32, height: u32, format: vk::Format) -> bool {
        self.current
            .and_then(|index| self.images.get(index))
            .is_some_and(|i| i.drawn && i.fits(width, height, format))
    }

    /// Chooses the image for the next draw of `window` at `(width, height)` pixels in `format` with
    /// `damage` (logical pixels inside `bounds`): a released image of that size, or a new one while
    /// the pool has room. `Ok(None)` when every image is still read by the compositor.
    pub(crate) fn acquire(
        &mut self,
        context: &Context,
        window: &Window,
        (width, height): (u32, u32),
        format: vk::Format,
        damage: &Region,
        bounds: Rect,
    ) -> Result<Option<DrawTarget<'_>>, crate::gpu::Error> {
        if self.window.is_none() {
            self.window = Some(window.downgrade());
        }
        // Released images of another size or format are of no further use.
        self.retain(|i| i.held.is_some() || i.fits(width, height, format));
        let free = self
            .images
            .iter()
            .position(|i| i.held.is_none() && i.fits(width, height, format));
        let index = match free {
            Some(index) => index,
            None if self.images.len() < MAX_IMAGES => {
                let desc = ImageDesc::new(width, height, format, USAGE);
                self.images.push(PoolImage {
                    image: Image::new(context, &desc)?,
                    held: None,
                    drawn: false,
                    missed: Region::new(),
                });
                self.images.len() - 1
            }
            None => return Ok(None),
        };
        let image = &self.images[index];
        let (old_layout, repaint) = if image.drawn {
            let mut repaint = damage.clone();
            repaint.add_region(&image.missed);
            repaint.intersect(bounds);
            (vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL, repaint)
        } else {
            (vk::ImageLayout::UNDEFINED, Region::from_rect(bounds))
        };
        Ok(Some(DrawTarget {
            image: &self.images[index].image,
            old_layout,
            repaint,
        }))
    }

    /// The draw into the image [`WindowImages::acquire`] chose (`raw`) was submitted with `damage`
    /// and the image is handed over as `id`.
    pub(crate) fn drawn(&mut self, raw: vk::Image, damage: &Region, id: ImageId) {
        let Some(index) = self.images.iter().position(|i| i.image.raw == raw) else {
            return;
        };
        for (other, image) in self.images.iter_mut().enumerate() {
            if other != index {
                image.missed.add_region(damage);
            }
        }
        let image = &mut self.images[index];
        image.held = Some(id);
        image.drawn = true;
        image.missed = Region::new();
        self.current = Some(index);
        self.failing = false;
    }

    /// A draw failed; true when the previous one had not (the failure is new and worth an error
    /// in the log).
    pub(crate) fn begin_failing(&mut self) -> bool {
        !std::mem::replace(&mut self.failing, true)
    }

    /// The draw into `raw` failed: its content is undefined.
    pub(crate) fn failed(&mut self, raw: vk::Image) {
        if let Some(image) = self.images.iter_mut().find(|i| i.image.raw == raw) {
            image.drawn = false;
        }
    }

    /// Keeps the images `keep` accepts, with `current` following its image.
    fn retain(&mut self, keep: impl Fn(&PoolImage) -> bool) {
        let current = self
            .current
            .and_then(|index| self.images.get(index))
            .map(|i| i.image.raw);
        self.images.retain(|i| keep(i));
        self.current = current.and_then(|raw| self.images.iter().position(|i| i.image.raw == raw));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_persistent_failure_is_new_once() {
        let mut images = WindowImages::default();
        assert!(images.begin_failing(), "the first failure is new");
        assert!(!images.begin_failing(), "a repeated failure is not");
        // A successful draw (here of an image the pool does not hold: nothing to update) does not
        // end the failure; only `drawn` of a pool image does.
        images.drawn(vk::Image::null(), &Region::new(), ImageId(1));
        assert!(!images.begin_failing());
        images.failing = false;
        assert!(
            images.begin_failing(),
            "a failure after a good draw is new again"
        );
    }

    #[test]
    fn releases_of_unknown_images_are_not_the_pools() {
        let mut images = WindowImages::default();
        assert!(!images.released(ImageId(7)));
        assert!(!images.has_current(10, 10, vk::Format::B8G8R8A8_UNORM));
    }
}
