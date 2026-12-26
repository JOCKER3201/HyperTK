//! HyperTK, no upstream counterpart: matchers shared by the ported MCU tests.
//!
//! `close_to` is jasmine's `toBeCloseTo(expected, digits)`: the numbers
//! differ by less than `10^-digits / 2`. `assert_color` is upstream's
//! `matchesColor` of `utils/test_utils.ts`.

#![allow(dead_code)]

use hypertk_color::utils::string::hex_from_argb;

/// jasmine's `toBeCloseTo(expected, digits)`.
#[track_caller]
pub fn close_to(actual: f64, expected: f64, digits: f64) {
    let tolerance = 10f64.powf(-digits) / 2.0;
    assert!(
        (expected - actual).abs() < tolerance,
        "expected {actual} to be close to {expected} ({digits} digits)"
    );
}

/// Upstream's `matchesColor`.
#[track_caller]
pub fn assert_color(actual: u32, expected: u32) {
    assert!(
        actual == expected,
        "Expected color {} to match: {}",
        hex_from_argb(actual),
        hex_from_argb(expected)
    );
}
