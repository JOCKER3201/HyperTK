//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/contrast/contrast_test.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.
//!
//! PORT: upstream passes `0.001` as the precision of `toBeCloseTo`, which
//! `close_to` reproduces.

mod common;

use common::close_to;
use hypertk_color::contrast;

#[test]
fn ratio_of_tones_out_of_bounds_input() {
    close_to(21.0, contrast::ratio_of_tones(-10.0, 110.0), 0.001);
}

#[test]
fn lighter_impossible_ratio_errors() {
    close_to(-1.0, contrast::lighter(90.0, 10.0), 0.001);
}

#[test]
fn lighter_out_of_bounds_input_above_errors() {
    close_to(-1.0, contrast::lighter(110.0, 2.0), 0.001);
}

#[test]
fn lighter_out_of_bounds_input_below_errors() {
    close_to(-1.0, contrast::lighter(-10.0, 2.0), 0.001);
}

#[test]
fn lighter_unsafe_returns_max_tone() {
    close_to(100.0, contrast::lighter_unsafe(100.0, 2.0), 0.001);
}

#[test]
fn darker_impossible_ratio_errors() {
    close_to(-1.0, contrast::darker(10.0, 20.0), 0.001);
}

#[test]
fn darker_out_of_bounds_input_above_errors() {
    close_to(-1.0, contrast::darker(110.0, 2.0), 0.001);
}

#[test]
fn darker_out_of_bounds_input_below_errors() {
    close_to(-1.0, contrast::darker(-10.0, 2.0), 0.001);
}

#[test]
fn darker_unsafe_returns_min_tone() {
    close_to(0.0, contrast::darker_unsafe(0.0, 2.0), 0.001);
}
