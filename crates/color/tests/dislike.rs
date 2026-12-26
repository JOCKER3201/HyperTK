//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/dislike/dislike_analyzer_test.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.

use hypertk_color::Hct;
use hypertk_color::dislike::{fix_if_disliked, is_disliked};

const BILE_COLORS: [u32; 5] = [0xff95884b, 0xff716b40, 0xffb08e00, 0xff4c4308, 0xff464521];

#[test]
fn likes_monk_skin_tone_scale_colors() {
    // From https://skintone.google#/get-started
    let monk_skin_tone_scale_colors = [
        0xfff6ede4, 0xfff3e7db, 0xfff7ead0, 0xffeadaba, 0xffd7bd96, 0xffa07e56, 0xff825c43,
        0xff604134, 0xff3a312a, 0xff292420,
    ];
    for color in monk_skin_tone_scale_colors {
        assert!(!is_disliked(&Hct::from_int(color)));
    }
}

#[test]
fn dislikes_bile_colors() {
    for color in BILE_COLORS {
        assert!(is_disliked(&Hct::from_int(color)));
    }
}

#[test]
fn makes_bile_colors_likable() {
    for color in BILE_COLORS {
        let hct = Hct::from_int(color);
        assert!(is_disliked(&hct));
        let likable = fix_if_disliked(hct);
        assert!(!is_disliked(&likable));
    }
}

#[test]
fn likes_tone_67_colors() {
    let color = Hct::from(100.0, 50.0, 67.0);
    assert!(!is_disliked(&color));
    assert_eq!(fix_if_disliked(color).to_int(), color.to_int());
}
