//! HyperTK, no upstream counterpart: fitting and resampling.
//!
//! The filter is a separable cubic convolution with the Catmull-Rom kernel
//! (Keys, a = -0.5; support 2), widened by the scale factor when
//! downscaling, applied to premultiplied sRGB-encoded RGBA (the space the
//! renderer blends in). See `docs/api/hypertk-image.md`.

use crate::Pixmap;

/// The largest size with the aspect ratio of `size` that fits in `bounds`,
/// each side rounded to the nearest integer and at least 1. Upscales too.
pub fn fit_size(size: (u32, u32), bounds: (u32, u32)) -> (u32, u32) {
    if size.0 == 0 || size.1 == 0 || bounds.0 == 0 || bounds.1 == 0 {
        return (1, 1);
    }
    fit_size_f64((f64::from(size.0), f64::from(size.1)), bounds)
}

/// [`fit_size`] for a fractional source size (an SVG's intrinsic size).
pub(crate) fn fit_size_f64(size: (f64, f64), bounds: (u32, u32)) -> (u32, u32) {
    if size.0 <= 0.0 || size.1 <= 0.0 || bounds.0 == 0 || bounds.1 == 0 {
        return (1, 1);
    }
    let scale = (f64::from(bounds.0) / size.0).min(f64::from(bounds.1) / size.1);
    let side = |length: f64| -> u32 {
        let rounded = (length * scale).round();
        if rounded >= f64::from(u32::MAX) {
            u32::MAX
        } else {
            (rounded as u32).max(1)
        }
    };
    (side(size.0), side(size.1))
}

/// Keys' cubic convolution kernel with a = -0.5 (Catmull-Rom).
fn kernel(x: f64) -> f64 {
    let x = x.abs();
    if x < 1.0 {
        1.5 * x * x * x - 2.5 * x * x + 1.0
    } else if x < 2.0 {
        -0.5 * x * x * x + 2.5 * x * x - 4.0 * x + 2.0
    } else {
        0.0
    }
}

/// The taps of one output sample: the first source index and the weights
/// of the consecutive source samples from there.
struct Taps {
    start: usize,
    weights: Vec<f32>,
}

/// The taps of every output sample of an axis of `source` samples resampled
/// to `destination` samples.
fn axis_taps(source: usize, destination: usize) -> Vec<Taps> {
    let ratio = source as f64 / destination as f64;
    let support = ratio.max(1.0);
    (0..destination)
        .map(|i| {
            let centre = (i as f64 + 0.5) * ratio - 0.5;
            let first = (centre - 2.0 * support).floor() as i64;
            let last = (centre + 2.0 * support).ceil() as i64;
            let first_in = first.max(0);
            let last_in = last.min(source as i64 - 1);
            let mut weights: Vec<f64> = (first_in..=last_in)
                .map(|j| kernel((j as f64 - centre) / support))
                .collect();
            let sum: f64 = weights.iter().sum();
            if sum.abs() > f64::EPSILON {
                for weight in &mut weights {
                    *weight /= sum;
                }
                Taps {
                    start: first_in as usize,
                    weights: weights.into_iter().map(|w| w as f32).collect(),
                }
            } else {
                // Cannot happen for the kernel above (the nearest tap always
                // has a positive weight); nearest sample as a safe answer.
                let nearest = (centre.round().max(0.0) as usize).min(source - 1);
                Taps {
                    start: nearest,
                    weights: vec![1.0],
                }
            }
        })
        .collect()
}

/// The pixmap resampled to exactly `width` x `height` (at least 1 x 1).
pub fn resize(pixmap: &Pixmap, width: u32, height: u32) -> Pixmap {
    let width = width.max(1);
    let height = height.max(1);
    let (sw, sh) = (pixmap.width as usize, pixmap.height as usize);
    if sw == 0 || sh == 0 || pixmap.data.len() != sw * sh * 4 {
        return Pixmap::new(width, height);
    }
    let (dw, dh) = (width as usize, height as usize);

    // Horizontal pass: sh rows of dw pixels, f32.
    let horizontal = axis_taps(sw, dw);
    let mut middle = vec![0f32; sh * dw * 4];
    for y in 0..sh {
        let row = &pixmap.data[y * sw * 4..(y + 1) * sw * 4];
        for (x, taps) in horizontal.iter().enumerate() {
            let mut sum = [0f32; 4];
            for (k, weight) in taps.weights.iter().enumerate() {
                let p = &row[(taps.start + k) * 4..(taps.start + k) * 4 + 4];
                for c in 0..4 {
                    sum[c] += f32::from(p[c]) * weight;
                }
            }
            middle[(y * dw + x) * 4..(y * dw + x) * 4 + 4].copy_from_slice(&sum);
        }
    }

    // Vertical pass into bytes.
    let vertical = axis_taps(sh, dh);
    let mut data = vec![0u8; dw * dh * 4];
    for (y, taps) in vertical.iter().enumerate() {
        for x in 0..dw {
            let mut sum = [0f32; 4];
            for (k, weight) in taps.weights.iter().enumerate() {
                let i = ((taps.start + k) * dw + x) * 4;
                for c in 0..4 {
                    sum[c] += middle[i + c] * weight;
                }
            }
            let to_byte = |v: f32| (v + 0.5).floor().clamp(0.0, 255.0) as u8;
            let alpha = to_byte(sum[3]);
            let out = &mut data[(y * dw + x) * 4..(y * dw + x) * 4 + 4];
            for c in 0..3 {
                out[c] = to_byte(sum[c]).min(alpha);
            }
            out[3] = alpha;
        }
    }
    Pixmap {
        width,
        height,
        data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_values_from_its_definition() {
        assert_eq!(kernel(0.0), 1.0);
        assert_eq!(kernel(1.0), 0.0);
        assert_eq!(kernel(2.0), 0.0);
        // 1.5/8 - 2.5/4 + 1 = 0.5625
        assert!((kernel(0.5) - 0.5625).abs() < 1e-12);
        // -0.5*3.375 + 2.5*2.25 - 6 + 2 = -0.0625
        assert!((kernel(1.5) + 0.0625).abs() < 1e-12);
        assert_eq!(kernel(-0.5), kernel(0.5));
    }

    #[test]
    fn taps_sum_to_one() {
        for (n, m) in [(4, 2), (2, 4), (7, 3), (3, 7), (1, 5), (5, 1)] {
            for taps in axis_taps(n, m) {
                let sum: f32 = taps.weights.iter().sum();
                assert!((sum - 1.0).abs() < 1e-5, "{n}->{m}: {sum}");
                assert!(taps.start + taps.weights.len() <= n);
            }
        }
    }
}
