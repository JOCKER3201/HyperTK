//! HyperTK, no upstream counterpart: the embedded backend's draw (docs/EMBEDDED.md section 5.4,
//! 5.5; unit embed-draw).
//!
//! Also the external-content path of section 5.4: a layer window whose content is an image made
//! elsewhere on the shared device (the video wallpaper's frames) hands that image to the compositor
//! as its element's `ShellImage` instead of drawing its scene.
//!
//! A window's frame is drawn as the client backend draws it into a buffer (`Window::draw`): the
//! scene at the window's scale into an image of `round(logical size × scale)` pixels, the damaged
//! area cleared to the window's colour first, but into an image of the window's pool
//! ([`WindowImages`]) on the compositor's device instead of a presented buffer. The draw is
//! submitted on the shared queue inside `Shell::render` and the image handed over with
//! `ImageSync::QueueOrder`, premultiplied, in `SHADER_READ_ONLY_OPTIMAL`, as B8G8R8A8_UNORM with
//! the sRGB colour description: the renderer's shaders write sRGB-encoded values, so a scene is SDR
//! content. HDR content (PQ/BT.2020 video in R16G16B16A16_SFLOAT) reaches the compositor unchanged
//! as an [`ExternalImage`].

use hypertk_core::geom::{Rect, Region};
use hypertk_present::Scale;
use hypertk_render::RenderTarget;
use hyperwm_embed::ImageId;
use hyperwm_embed::color::ColorDescription;
use hyperwm_embed::geometry::PixelRect;
use hyperwm_embed::render::{ImageSync, ShellImage};

use super::Gpu;
use super::images::WindowImages;
use crate::gpu::vk;
use crate::layer_window::LayerWindow;
use crate::window::{EmbeddedFrame, Window};

/// The format of the images a window's scene is drawn into.
pub(crate) const SCENE_FORMAT: vk::Format = vk::Format::B8G8R8A8_UNORM;

/// An image made outside HyperTK's renderer on the compositor's device, shown as a layer window's
/// whole content (section 5.4).
#[non_exhaustive]
pub struct ExternalImage {
    /// The image as the compositor reads it: format, size, layout, colour description (PQ/BT.2020
    /// for HDR video), premultiplication and synchronisation (`ImageSync::Timeline` for work on
    /// another queue). Its `id` is replaced by the backend.
    pub image: ShellImage,
    /// Called once when the compositor no longer reads the image (`Event::ImageReleased`), so its
    /// owner can reuse it.
    pub on_released: Option<Box<dyn FnOnce()>>,
}

impl ExternalImage {
    /// An external image with no release callback.
    pub fn new(image: ShellImage) -> ExternalImage {
        ExternalImage {
            image,
            on_released: None,
        }
    }
}

/// Shows `image` as the whole content of `window` from the next frame on, replacing what its scene
/// draws; `None` goes back to the scene (section 5.4). Only in embedded mode with a device;
/// otherwise it fails with an [`io::ErrorKind::Unsupported`] I/O error and the caller draws through
/// the scene.
///
/// [`io::ErrorKind::Unsupported`]: std::io::ErrorKind::Unsupported
pub fn set_external_image(
    window: &LayerWindow,
    image: Option<ExternalImage>,
) -> Result<(), crate::Error> {
    super::external_image_hook(window, image)
}

/// The size in pixels of a window of logical `size` at `scale`, computed exactly as the client
/// backend sizes its buffers: the logical size rounded to whole pixels (as `Window::configure`
/// hands it to the surface), then [`Scale::apply`] with the scale in 120ths (wp_fractional_scale's
/// unit), so that both backends agree on every side length, half-pixel cases included.
pub(crate) fn pixel_size(width: f32, height: f32, scale: f64) -> (u32, u32) {
    let scale = Scale((scale.max(0.0) * 120.0).round().min(f64::from(u32::MAX)) as u32);
    let side = |logical: f32| scale.apply(logical.max(0.0).round() as u32);
    (side(width), side(height))
}

/// Draws one frame of `window` into a free image of its pool and returns it as image `id` (the
/// interface in embedded/mod.rs, "The pixels"); `None` when nothing could be drawn.
///
/// `None` without a new image also when the frame has no damage and the pool holds the window's
/// current content (the element keeps showing it). When every image of the pool is still read by
/// the compositor, or the draw fails, the window is damaged as a whole, so that a later frame
/// repaints it.
pub(crate) fn draw_window(
    gpu: &Gpu,
    window: &Window,
    frame: &EmbeddedFrame,
    images: &mut WindowImages,
    id: ImageId,
) -> Option<ShellImage> {
    if !(frame.scale.is_finite() && frame.scale > 0.0) {
        return None;
    }
    let (width, height) = pixel_size(frame.size.width, frame.size.height, frame.scale);
    if width == 0 || height == 0 {
        return None;
    }
    let scale = frame.scale as f32;
    // Every pixel of the image, in logical pixels.
    let bounds = Rect::new(0.0, 0.0, width as f32 / scale, height as f32 / scale);
    let mut damage = frame.damage.clone();
    let current = images.has_current(width, height, SCENE_FORMAT);
    if !current {
        damage = Region::from_rect(bounds);
    } else if damage.is_empty() {
        return None;
    }
    damage.intersect(bounds);

    let target = match images.acquire(
        &gpu.context,
        window,
        (width, height),
        SCENE_FORMAT,
        &damage,
        bounds,
    ) {
        Ok(Some(target)) => target,
        Ok(None) => {
            log::debug!("every image of the window is still read by the compositor; drawing later");
            window.damage_all();
            return None;
        }
        Err(e) => {
            // A persistent failure retries every frame: it is logged once per window until a draw
            // succeeds again.
            if images.begin_failing() {
                log::error!("no image to draw the window into: {e}");
            } else {
                log::debug!("no image to draw the window into: {e}");
            }
            window.damage_all();
            return None;
        }
    };
    let raw = target.image.raw;
    let rendered = window.with_scene(|scene, fonts| {
        let render_target = RenderTarget {
            image: target.image,
            old_layout: target.old_layout,
            final_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            foreign: false,
            scale,
            damage: &target.repaint,
            clear: Some(frame.clear),
            wait: &[],
            signal: &[],
        };
        gpu.renderer
            .borrow_mut()
            .render(scene, &render_target, fonts)
    });
    if let Err(e) = rendered {
        if images.begin_failing() {
            log::error!("drawing the window failed: {e}");
        } else {
            log::debug!("drawing the window failed: {e}");
        }
        images.failed(raw);
        window.damage_all();
        return None;
    }
    images.drawn(raw, &damage, id);

    let mut image = ShellImage::new(id, raw, SCENE_FORMAT, width, height);
    image.layout = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
    image.color = ColorDescription::srgb();
    image.premultiplied = true;
    image.sync = ImageSync::QueueOrder;
    image.damage = if current {
        Some(pixel_damage(&damage, scale, width, height))
    } else {
        None
    };
    Some(image)
}

/// `damage` (logical pixels) as image pixels, rounded out and clipped to the image.
fn pixel_damage(damage: &Region, scale: f32, width: u32, height: u32) -> Vec<PixelRect> {
    let (width, height) = (width as i32, height as i32);
    damage
        .to_pixels(scale)
        .into_iter()
        .filter_map(|r| {
            let x0 = r.x.clamp(0, width);
            let y0 = r.y.clamp(0, height);
            let x1 = (r.x + r.width).clamp(0, width);
            let y1 = (r.y + r.height).clamp(0, height);
            (x1 > x0 && y1 > y0).then_some(PixelRect {
                x: x0,
                y: y0,
                width: x1 - x0,
                height: y1 - y0,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_sizes_round_like_client_buffers() {
        assert_eq!(pixel_size(100.0, 50.0, 1.0), (100, 50));
        assert_eq!(pixel_size(101.0, 33.0, 1.5), (152, 50));
        assert_eq!(pixel_size(10.0, 10.0, 1.25), (13, 13));
        assert_eq!(pixel_size(-4.0, 0.0, 2.0), (0, 0));
        // Fractional logical sizes are rounded first, as the client backend's configure does.
        assert_eq!(pixel_size(100.4, 33.5, 1.5), (150, 51));
    }

    #[test]
    fn pixel_sizes_match_the_client_buffer_size_at_every_scale() {
        // Every wp_fractional_scale step from 1 to 3 and every side up to 4000 logical pixels: the
        // embedded image has exactly the size of the client backend's buffer
        // (`Surface::buffer_size`, the logical size through `Scale::apply`).
        for numerator in 120..=360 {
            let client = Scale(numerator);
            let scale = f64::from(numerator) / 120.0;
            for logical in 0..=4000u32 {
                let side = logical as f32;
                assert_eq!(
                    pixel_size(side, side, scale),
                    (client.apply(logical), client.apply(logical)),
                    "{logical} logical pixels at scale {numerator}/120"
                );
            }
        }
        assert_eq!(pixel_size(101.0, 33.0, 1.5), (Scale(180).apply(101), 50));
    }

    #[test]
    fn damage_is_rounded_out_and_clipped_to_the_image() {
        let mut damage = Region::from_rect(Rect::new(1.2, 0.0, 2.0, 2.0));
        damage.add(Rect::new(9.0, 9.0, 5.0, 5.0));
        let rects = pixel_damage(&damage, 1.5, 15, 15);
        assert_eq!(
            rects,
            vec![
                PixelRect {
                    x: 1,
                    y: 0,
                    width: 4,
                    height: 3
                },
                PixelRect {
                    x: 13,
                    y: 13,
                    width: 2,
                    height: 2
                },
            ]
        );
    }
}
