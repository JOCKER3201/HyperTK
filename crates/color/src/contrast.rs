//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/contrast/contrast.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.

use crate::utils::color::{lstar_from_y, y_from_lstar};
use crate::utils::math::clamp_double;

/// The contrast ratio of two tones.
pub fn ratio_of_tones(tone_a: f64, tone_b: f64) -> f64 {
    let tone_a = clamp_double(0.0, 100.0, tone_a);
    let tone_b = clamp_double(0.0, 100.0, tone_b);
    ratio_of_ys(y_from_lstar(tone_a), y_from_lstar(tone_b))
}

/// The contrast ratio of two relative luminances.
pub fn ratio_of_ys(y1: f64, y2: f64) -> f64 {
    let lighter = if y1 > y2 { y1 } else { y2 };
    let darker = if lighter == y2 { y1 } else { y2 };
    (lighter + 5.0) / (darker + 5.0)
}

/// A tone with at least that ratio above `tone`, or -1.0 when impossible.
pub fn lighter(tone: f64, ratio: f64) -> f64 {
    if !(0.0..=100.0).contains(&tone) {
        return -1.0;
    }
    let dark_y = y_from_lstar(tone);
    let light_y = ratio * (dark_y + 5.0) - 5.0;
    let real_contrast = ratio_of_ys(light_y, dark_y);
    let delta = (real_contrast - ratio).abs();
    if real_contrast < ratio && delta > 0.04 {
        return -1.0;
    }

    // Ensure gamut mapping, which requires a 'range' on tone, will still
    // result in the correct ratio by darkening slightly.
    let return_value = lstar_from_y(light_y) + 0.4;
    if !(0.0..=100.0).contains(&return_value) {
        return -1.0;
    }
    return_value
}

/// A tone with at least that ratio below `tone`, or -1.0 when impossible.
pub fn darker(tone: f64, ratio: f64) -> f64 {
    if !(0.0..=100.0).contains(&tone) {
        return -1.0;
    }
    let light_y = y_from_lstar(tone);
    let dark_y = ((light_y + 5.0) / ratio) - 5.0;
    let real_contrast = ratio_of_ys(light_y, dark_y);
    let delta = (real_contrast - ratio).abs();
    if real_contrast < ratio && delta > 0.04 {
        return -1.0;
    }

    // Ensure gamut mapping, which requires a 'range' on tone, will still
    // result in the correct ratio by darkening slightly.
    let return_value = lstar_from_y(dark_y) - 0.4;
    if !(0.0..=100.0).contains(&return_value) {
        return -1.0;
    }
    return_value
}

/// [`lighter`], 100.0 when impossible.
pub fn lighter_unsafe(tone: f64, ratio: f64) -> f64 {
    let lighter_safe = lighter(tone, ratio);
    if lighter_safe < 0.0 {
        100.0
    } else {
        lighter_safe
    }
}

/// [`darker`], 0.0 when impossible.
pub fn darker_unsafe(tone: f64, ratio: f64) -> f64 {
    let darker_safe = darker(tone, ratio);
    if darker_safe < 0.0 { 0.0 } else { darker_safe }
}
