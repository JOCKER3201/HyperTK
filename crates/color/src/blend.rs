//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/blend/blend.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.

use crate::hct::{Cam16, Hct};
use crate::utils::color::lstar_from_argb;
use crate::utils::math;

/// Shifts `design_color`'s hue towards `source_color`'s (at most 15 degrees).
pub fn harmonize(design_color: u32, source_color: u32) -> u32 {
    let from_hct = Hct::from_int(design_color);
    let to_hct = Hct::from_int(source_color);
    let difference_degrees = math::difference_degrees(from_hct.hue(), to_hct.hue());
    let rotation_degrees = (difference_degrees * 0.5).min(15.0);
    let output_hue = math::sanitize_degrees_double(
        from_hct.hue() + rotation_degrees * math::rotation_direction(from_hct.hue(), to_hct.hue()),
    );
    Hct::from(output_hue, from_hct.chroma(), from_hct.tone()).to_int()
}

/// Blends hue in HCT, keeping `from`'s chroma and tone.
pub fn hct_hue(from: u32, to: u32, amount: f64) -> u32 {
    let ucs = cam16_ucs(from, to, amount);
    let ucs_cam = Cam16::from_int(ucs);
    let from_cam = Cam16::from_int(from);
    Hct::from(ucs_cam.hue, from_cam.chroma, lstar_from_argb(from)).to_int()
}

/// Blends in CAM16-UCS.
pub fn cam16_ucs(from: u32, to: u32, amount: f64) -> u32 {
    let from_cam = Cam16::from_int(from);
    let to_cam = Cam16::from_int(to);

    let from_j = from_cam.jstar;
    let from_a = from_cam.astar;
    let from_b = from_cam.bstar;
    let to_j = to_cam.jstar;
    let to_a = to_cam.astar;
    let to_b = to_cam.bstar;

    let jstar = from_j + (to_j - from_j) * amount;
    let astar = from_a + (to_a - from_a) * amount;
    let bstar = from_b + (to_b - from_b) * amount;

    Cam16::from_ucs(jstar, astar, bstar).to_int()
}
