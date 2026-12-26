//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/dislike/dislike_analyzer.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.

use crate::hct::Hct;
use crate::utils::math::js_round;

/// Whether the colour is in the universally disliked dark-yellow-green range.
pub fn is_disliked(hct: &Hct) -> bool {
    let hue_passes = js_round(hct.hue()) >= 90.0 && js_round(hct.hue()) <= 111.0;
    let chroma_passes = js_round(hct.chroma()) > 16.0;
    let tone_passes = js_round(hct.tone()) < 65.0;
    hue_passes && chroma_passes && tone_passes
}

/// The colour lightened to tone 70 when disliked, else unchanged.
pub fn fix_if_disliked(hct: Hct) -> Hct {
    if is_disliked(&hct) {
        return Hct::from(hct.hue(), hct.chroma(), 70.0);
    }
    hct
}
