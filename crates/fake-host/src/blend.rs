//! HyperTK, no upstream counterpart: the fake host's compositing on the CPU
//! (docs/EMBEDDED.md, section 4.2).
//!
//! Exact integer arithmetic, so that tests can check pixel values:
//!
//! - every picture is premultiplied RGBA8 (red, green, blue, alpha bytes);
//! - `mul8(a, b) = (a * b + 127) / 255` is the product of two 8-bit
//!   fractions rounded to the nearest value (a tie cannot occur, because 255
//!   is odd);
//! - an element's opacity becomes `round(opacity * 255)` after clamping it
//!   to 0.0..=1.0, and every channel of the source is multiplied by it with
//!   `mul8`;
//! - a source pixel `s` is drawn over a destination pixel `d` with
//!   `d' = min(255, s + mul8(d, 255 - s.alpha))` per channel ("over" for
//!   premultiplied colour);
//! - logical coordinates become pixels with `floor(v * scale + 0.5)`; the
//!   destination rectangle covers the pixels from its rounded left/top edge
//!   up to (not including) its rounded right/bottom edge;
//! - scaling is nearest-neighbour: destination pixel `i` of `n` samples
//!   source pixel `src_x + ((2 * i + 1) * src_width) / (2 * n)`, the source
//!   pixel under the destination pixel's centre.
//!
//! Formats are converted to premultiplied RGBA8 without colour management:
//! 8-bit UNORM and SRGB formats keep their encoded bytes (the BGRA ones are
//! swizzled), `R16G16B16A16_SFLOAT` channels are clamped to 0.0..=1.0 and
//! become `floor(v * 255 + 0.5)` (NaN becomes 0), and images that are not
//! premultiplied are premultiplied with `mul8`.

use ash::vk;

/// The product of two 8-bit fractions, rounded to the nearest value.
pub fn mul8(a: u8, b: u8) -> u8 {
    ((u32::from(a) * u32::from(b) + 127) / 255) as u8
}

/// An opacity as an 8-bit fraction: `round(opacity * 255)` of the clamped
/// value (NaN counts as 0).
pub fn opacity8(opacity: f32) -> u8 {
    if opacity.is_nan() {
        return 0;
    }
    (opacity.clamp(0.0, 1.0) * 255.0 + 0.5).floor() as u8
}

/// A logical coordinate in pixels: `floor(v * scale + 0.5)`.
pub fn to_px(value: f64, scale: f64) -> i64 {
    let v = (value * scale + 0.5).floor();
    if v.is_nan() {
        0
    } else {
        v.clamp(i64::MIN as f64 / 2.0, i64::MAX as f64 / 2.0) as i64
    }
}

/// A rectangle of pixels from `(x0, y0)` up to, not including, `(x1, y1)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PixelBox {
    /// Left edge.
    pub x0: i64,
    /// Top edge.
    pub y0: i64,
    /// Right edge (exclusive).
    pub x1: i64,
    /// Bottom edge (exclusive).
    pub y1: i64,
}

impl PixelBox {
    /// The box of a logical rectangle at `scale`.
    pub fn from_logical(x: f64, y: f64, width: f64, height: f64, scale: f64) -> PixelBox {
        PixelBox {
            x0: to_px(x, scale),
            y0: to_px(y, scale),
            x1: to_px(x + width, scale),
            y1: to_px(y + height, scale),
        }
    }

    /// The common part of two boxes (possibly empty).
    pub fn intersect(self, other: PixelBox) -> PixelBox {
        PixelBox {
            x0: self.x0.max(other.x0),
            y0: self.y0.max(other.y0),
            x1: self.x1.min(other.x1),
            y1: self.y1.min(other.y1),
        }
    }

    /// Whether the box covers no pixel.
    pub fn is_empty(self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }
}

/// A premultiplied RGBA8 picture (rows top to bottom, no padding).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Picture {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height * 4` bytes: red, green, blue, alpha.
    pub rgba: Vec<u8>,
}

impl Picture {
    /// The pixel at `(x, y)`.
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y as usize) * (self.width as usize) + x as usize) * 4;
        [
            self.rgba[i],
            self.rgba[i + 1],
            self.rgba[i + 2],
            self.rgba[i + 3],
        ]
    }
}

/// Bytes per pixel of the formats the fake host reads; `None` for others.
pub fn bytes_per_pixel(format: vk::Format) -> Option<u32> {
    match format {
        vk::Format::R8G8B8A8_UNORM
        | vk::Format::R8G8B8A8_SRGB
        | vk::Format::B8G8R8A8_UNORM
        | vk::Format::B8G8R8A8_SRGB
        | vk::Format::A8B8G8R8_UNORM_PACK32
        | vk::Format::A8B8G8R8_SRGB_PACK32 => Some(4),
        vk::Format::R16G16B16A16_SFLOAT => Some(8),
        _ => None,
    }
}

/// An IEEE 754 half-precision value as `f32`.
pub fn half_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits >> 15) << 31;
    let exponent = u32::from((bits >> 10) & 0x1f);
    let mantissa = u32::from(bits & 0x3ff);
    let value = match (exponent, mantissa) {
        (0, 0) => sign,
        (0, _) => {
            // A subnormal half is a normal f32: shift the mantissa up.
            let mut e: i32 = 127 - 15 + 1;
            let mut m = mantissa;
            while m & 0x400 == 0 {
                m <<= 1;
                e -= 1;
            }
            sign | ((e as u32) << 23) | ((m & 0x3ff) << 13)
        }
        (0x1f, 0) => sign | 0x7f80_0000,
        (0x1f, _) => sign | 0x7fc0_0000 | (mantissa << 13),
        _ => sign | ((exponent + 127 - 15) << 23) | (mantissa << 13),
    };
    f32::from_bits(value)
}

/// A float channel in 0.0..=1.0 as a byte: `floor(v * 255 + 0.5)`.
fn unit_to_u8(value: f32) -> u8 {
    if value.is_nan() {
        return 0;
    }
    (value.clamp(0.0, 1.0) * 255.0 + 0.5).floor() as u8
}

/// Converts tightly packed pixels of `format` to a premultiplied RGBA8
/// picture (module documentation); `None` for a format the fake host does
/// not read or a byte count that does not match.
pub fn convert(
    format: vk::Format,
    width: u32,
    height: u32,
    bytes: &[u8],
    premultiplied: bool,
) -> Option<Picture> {
    let bpp = bytes_per_pixel(format)? as usize;
    let count = (width as usize) * (height as usize);
    if bytes.len() < count * bpp {
        return None;
    }
    let mut rgba = Vec::with_capacity(count * 4);
    for i in 0..count {
        let p = &bytes[i * bpp..(i + 1) * bpp];
        let px = match format {
            vk::Format::B8G8R8A8_UNORM | vk::Format::B8G8R8A8_SRGB => [p[2], p[1], p[0], p[3]],
            vk::Format::R16G16B16A16_SFLOAT => {
                let channel = |c: usize| {
                    unit_to_u8(half_to_f32(u16::from_le_bytes([p[2 * c], p[2 * c + 1]])))
                };
                [channel(0), channel(1), channel(2), channel(3)]
            }
            // R8G8B8A8 and A8B8G8R8_PACK32 (little-endian: the same bytes).
            _ => [p[0], p[1], p[2], p[3]],
        };
        let px = if premultiplied {
            px
        } else {
            [
                mul8(px[0], px[3]),
                mul8(px[1], px[3]),
                mul8(px[2], px[3]),
                px[3],
            ]
        };
        rgba.extend_from_slice(&px);
    }
    Some(Picture {
        width,
        height,
        rgba,
    })
}

/// One element to draw: a picture, where it goes and how.
#[derive(Clone, Copy, Debug)]
pub struct Draw<'a> {
    /// The element's image.
    pub picture: &'a Picture,
    /// The destination rectangle in output pixels.
    pub dst: PixelBox,
    /// The part of the picture to draw: x, y, width, height in image
    /// pixels (already clamped to the picture).
    pub src: (u32, u32, u32, u32),
    /// The clip in output pixels.
    pub clip: Option<PixelBox>,
    /// The opacity as an 8-bit fraction ([`opacity8`]).
    pub opacity: u8,
}

/// The source rectangle of an element: `source` clamped to the picture, or
/// all of it; `None` when nothing is left.
pub fn source_rect(
    picture: &Picture,
    source: Option<(i32, i32, i32, i32)>,
) -> Option<(u32, u32, u32, u32)> {
    let (w, h) = (i64::from(picture.width), i64::from(picture.height));
    let (x0, y0, x1, y1) = match source {
        Some((x, y, sw, sh)) => (
            i64::from(x).clamp(0, w),
            i64::from(y).clamp(0, h),
            (i64::from(x) + i64::from(sw)).clamp(0, w),
            (i64::from(y) + i64::from(sh)).clamp(0, h),
        ),
        None => (0, 0, w, h),
    };
    (x1 > x0 && y1 > y0).then(|| (x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32))
}

/// Draws `draw` over `target` (premultiplied RGBA8 of `width` x `height`).
pub fn draw_over(target: &mut [u8], width: u32, height: u32, draw: &Draw<'_>) {
    let dst = draw.dst;
    if dst.is_empty() || draw.opacity == 0 {
        return;
    }
    let mut area = dst.intersect(PixelBox {
        x0: 0,
        y0: 0,
        x1: i64::from(width),
        y1: i64::from(height),
    });
    if let Some(clip) = draw.clip {
        area = area.intersect(clip);
    }
    if area.is_empty() {
        return;
    }
    // The sampling arithmetic runs in i128: a destination rectangle can span
    // almost the whole i64 range (the shell's commit is data), and
    // `(2 * i + 1) * src_size` must not overflow for any of it.
    let (sx, sy, sw, sh) = draw.src;
    let dw = i128::from(dst.x1) - i128::from(dst.x0);
    let dh = i128::from(dst.y1) - i128::from(dst.y0);
    for y in area.y0..area.y1 {
        let iy = i128::from(y) - i128::from(dst.y0);
        let py = i128::from(sy) + ((2 * iy + 1) * i128::from(sh)) / (2 * dh);
        for x in area.x0..area.x1 {
            let ix = i128::from(x) - i128::from(dst.x0);
            let px = i128::from(sx) + ((2 * ix + 1) * i128::from(sw)) / (2 * dw);
            let mut s = draw.picture.pixel(px as u32, py as u32);
            if draw.opacity != 255 {
                for c in &mut s {
                    *c = mul8(*c, draw.opacity);
                }
            }
            let i = ((y as usize) * (width as usize) + x as usize) * 4;
            let keep = 255 - s[3];
            for c in 0..4 {
                let v = u32::from(s[c]) + u32::from(mul8(target[i + c], keep));
                target[i + c] = v.min(255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn convert_reads_sfloat_and_premultiplies_straight_alpha() {
        // Half floats 1.0, 0.5, 2.0 (clamped), 1.0; then -1.0 (clamped),
        // 0.25, NaN (0), 0.5.
        let halves: [u16; 8] = [
            0x3c00, 0x3800, 0x4000, 0x3c00, 0xbc00, 0x3400, 0x7e00, 0x3800,
        ];
        let bytes: Vec<u8> = halves.iter().flat_map(|h| h.to_le_bytes()).collect();
        let picture = convert(vk::Format::R16G16B16A16_SFLOAT, 2, 1, &bytes, true).unwrap();
        // floor(v·255 + 0.5): 0.5 → 128, 0.25 → 64.
        assert_eq!(picture.rgba, [255, 128, 255, 255, 0, 64, 0, 128]);

        // Straight alpha: each colour channel times alpha with mul8.
        let picture = convert(
            vk::Format::R8G8B8A8_UNORM,
            1,
            1,
            &[200, 100, 255, 128],
            false,
        )
        .unwrap();
        assert_eq!(picture.rgba, [100, 50, 128, 128]);
        let picture = convert(
            vk::Format::B8G8R8A8_SRGB,
            1,
            1,
            &[255, 100, 200, 128],
            false,
        )
        .unwrap();
        assert_eq!(picture.rgba, [100, 50, 128, 128]);

        // A short buffer or an unknown format draws nothing.
        assert!(convert(vk::Format::R8G8B8A8_UNORM, 2, 1, &[0; 4], true).is_none());
        assert!(convert(vk::Format::R32_SFLOAT, 1, 1, &[0; 4], true).is_none());
    }

    #[test]
    fn mul8_rounds_to_nearest() {
        assert_eq!(mul8(255, 255), 255);
        assert_eq!(mul8(255, 0), 0);
        assert_eq!(mul8(128, 128), 64);
        assert_eq!(mul8(200, 128), 100);
        assert_eq!(mul8(1, 127), 0);
        assert_eq!(mul8(1, 128), 1);
    }

    #[test]
    fn halves_convert_exactly() {
        assert_eq!(half_to_f32(0x3c00), 1.0);
        assert_eq!(half_to_f32(0x3800), 0.5);
        assert_eq!(half_to_f32(0xc000), -2.0);
        assert_eq!(half_to_f32(0x0001), 2f32.powi(-24));
        assert!(half_to_f32(0x7e00).is_nan());
        assert_eq!(half_to_f32(0x7c00), f32::INFINITY);
    }

    #[test]
    fn scaling_samples_pixel_centres() {
        let picture = Picture {
            width: 2,
            height: 1,
            rgba: vec![255, 0, 0, 255, 0, 0, 255, 255],
        };
        let mut target = vec![0u8; 4 * 4];
        draw_over(
            &mut target,
            4,
            1,
            &Draw {
                picture: &picture,
                dst: PixelBox {
                    x0: 0,
                    y0: 0,
                    x1: 4,
                    y1: 1,
                },
                src: (0, 0, 2, 1),
                clip: None,
                opacity: 255,
            },
        );
        assert_eq!(&target[0..4], &[255, 0, 0, 255]);
        assert_eq!(&target[4..8], &[255, 0, 0, 255]);
        assert_eq!(&target[8..12], &[0, 0, 255, 255]);
        assert_eq!(&target[12..16], &[0, 0, 255, 255]);
    }

    #[test]
    fn a_box_spanning_the_whole_range_does_not_overflow() {
        let picture = Picture {
            width: 2,
            height: 1,
            rgba: vec![255, 0, 0, 255, 0, 0, 255, 255],
        };
        let mut target = vec![0u8; 4];
        draw_over(
            &mut target,
            1,
            1,
            &Draw {
                picture: &picture,
                dst: PixelBox {
                    x0: i64::MIN,
                    y0: 0,
                    x1: i64::MAX,
                    y1: 1,
                },
                src: (0, 0, 2, 1),
                clip: None,
                opacity: 255,
            },
        );
        // Pixel 0 lies in the right half of the box: the right source pixel.
        assert_eq!(&target[0..4], &[0, 0, 255, 255]);
        let huge = PixelBox::from_logical(-1e19, 0.0, 2e19, 1.0, 1.0);
        assert!(!huge.is_empty());
    }
}
