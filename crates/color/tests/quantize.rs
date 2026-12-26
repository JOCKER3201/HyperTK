//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/quantize/quantizer_celebi_test.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.
//!
//! PORT: upstream's `Map` results are `Vec<(color, count)>` in insertion
//! order; `answer.get(c)` is `count_of`.

use hypertk_color::quantize::{
    ColorCounts, QuantizerCelebi, QuantizerMap, QuantizerWsmeans, QuantizerWu, WsmeansOptions,
};

const RED: u32 = 0xffff0000;
const GREEN: u32 = 0xff00ff00;
const BLUE: u32 = 0xff0000ff;

fn count_of(answer: &ColorCounts, color: u32) -> Option<u32> {
    answer.iter().find(|(c, _)| *c == color).map(|(_, n)| *n)
}

fn create_gradient_pixels() -> Vec<u32> {
    let mut pixels = Vec::new();
    for r in (0..256u32).step_by(16) {
        for g in (0..256u32).step_by(16) {
            let b = (r * 3 + g * 5) & 0xff;
            pixels.push(0xff00_0000 | (r << 16) | (g << 8) | b);
        }
    }
    pixels
}

#[test]
fn quantizer_celebi_1r() {
    let answer = QuantizerCelebi::quantize(&[RED], 128);
    assert_eq!(answer.len(), 1);
    assert_eq!(count_of(&answer, RED), Some(1));
}

#[test]
fn quantizer_celebi_1g() {
    let answer = QuantizerCelebi::quantize(&[GREEN], 128);
    assert_eq!(answer.len(), 1);
    assert_eq!(count_of(&answer, GREEN), Some(1));
}

#[test]
fn quantizer_celebi_1b() {
    let answer = QuantizerCelebi::quantize(&[BLUE], 128);
    assert_eq!(answer.len(), 1);
    assert_eq!(count_of(&answer, BLUE), Some(1));
}

#[test]
fn quantizer_celebi_5b() {
    let answer = QuantizerCelebi::quantize(&[BLUE, BLUE, BLUE, BLUE, BLUE], 128);
    assert_eq!(answer.len(), 1);
    assert_eq!(count_of(&answer, BLUE), Some(5));
}

#[test]
fn quantizer_celebi_2r_3g() {
    let answer = QuantizerCelebi::quantize(&[RED, RED, GREEN, GREEN, GREEN], 128);
    assert_eq!(answer.len(), 2);
    assert_eq!(count_of(&answer, RED), Some(2));
    assert_eq!(count_of(&answer, GREEN), Some(3));
}

#[test]
fn quantizer_celebi_1r_1g_1b() {
    let answer = QuantizerCelebi::quantize(&[RED, GREEN, BLUE], 128);
    assert_eq!(answer.len(), 3);
    assert_eq!(count_of(&answer, RED), Some(1));
    assert_eq!(count_of(&answer, GREEN), Some(1));
    assert_eq!(count_of(&answer, BLUE), Some(1));
}

#[test]
fn quantizer_celebi_keeps_black_and_white_apart_in_a_checkerboard() {
    // A 16x16 checkerboard. The Java library used to merge it into one grey
    // (b/586564515); all libraries must return both colors.
    let mut pixels = Vec::new();
    for i in 0..256u32 {
        pixels.push(if (i % 16 + i / 16) % 2 == 0 {
            0xff000000
        } else {
            0xffffffff
        });
    }
    let answer = QuantizerCelebi::quantize(&pixels, 128);
    assert_eq!(answer.len(), 2);
    assert_eq!(count_of(&answer, 0xff000000), Some(128));
    assert_eq!(count_of(&answer, 0xffffffff), Some(128));
}

#[test]
fn quantizer_celebi_counts_pixels_that_are_not_opaque_as_the_java_library_does() {
    // Alpha is ignored: transparent black counts as black.
    let answer = QuantizerCelebi::quantize(&[0x00000000, 0x00000000, RED], 128);
    assert_eq!(answer.len(), 2);
    assert_eq!(count_of(&answer, 0xff000000), Some(2));
    assert_eq!(count_of(&answer, RED), Some(1));
}

#[test]
fn quantizer_celebi_produces_identical_clusters_across_repeated_runs() {
    let pixels = create_gradient_pixels();

    let first = QuantizerCelebi::quantize(&pixels, 32);
    let second = QuantizerCelebi::quantize(&pixels, 32);

    assert_eq!(second, first);
}

#[test]
fn quantizer_wsmeans_produces_identical_clusters_without_starting_centroids() {
    let pixels = create_gradient_pixels();

    let first = QuantizerWsmeans::quantize(&pixels, &[], 16, WsmeansOptions::default());
    let second = QuantizerWsmeans::quantize(&pixels, &[], 16, WsmeansOptions::default());

    assert_eq!(second, first);
}

// Tests of this port (no upstream counterpart): the map quantizer keeps
// insertion order and Wu never returns more colours than asked for.

#[test]
fn quantizer_map_counts_in_order_of_first_appearance() {
    let answer = QuantizerMap::quantize(&[GREEN, RED, GREEN, 0x00000000, RED, GREEN]);
    assert_eq!(answer, vec![(GREEN, 3), (RED, 2), (0x00000000, 1)]);
}

#[test]
fn quantizer_wu_returns_at_most_the_requested_colours() {
    let pixels = create_gradient_pixels();
    for max_colors in [1, 2, 8, 32] {
        let answer = QuantizerWu::quantize(&pixels, max_colors);
        assert!(!answer.is_empty());
        assert!(answer.len() <= max_colors);
    }
}
