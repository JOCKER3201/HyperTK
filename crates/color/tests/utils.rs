//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/utils/utils_test.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.
//!
//! PORT: the expected values are upstream's; test names are upstream's
//! `it(...)` texts in snake case.

mod common;

use common::close_to;
use hypertk_color::utils::color::*;
use hypertk_color::utils::math;
use hypertk_color::utils::string::{argb_from_hex, hex_from_argb};

#[test]
fn argb_from_rgb_returns_correct_value_for_black() {
    // Upstream's `it` is named "black" but passes white.
    assert_eq!(argb_from_rgb(255, 255, 255), 0xffffffff);
    assert_eq!(argb_from_rgb(255, 255, 255), 4294967295);
}

#[test]
fn argb_from_rgb_returns_correct_value_for_white() {
    assert_eq!(argb_from_rgb(0, 0, 0), 0xff000000);
    assert_eq!(argb_from_rgb(0, 0, 0), 4278190080);
}

#[test]
fn argb_from_rgb_returns_correct_value_for_random_color() {
    assert_eq!(argb_from_rgb(50, 150, 250), 0xff3296fa);
    assert_eq!(argb_from_rgb(50, 150, 250), 4281505530);
}

fn original_rotation_direction(from: f64, to: f64) -> f64 {
    let a = to - from;
    let b = to - from + 360.0;
    let c = to - from - 360.0;
    let a_abs = a.abs();
    let b_abs = b.abs();
    let c_abs = c.abs();
    if a_abs <= b_abs && a_abs <= c_abs {
        if a >= 0.0 { 1.0 } else { -1.0 }
    } else if b_abs <= a_abs && b_abs <= c_abs {
        if b >= 0.0 { 1.0 } else { -1.0 }
    } else if c >= 0.0 {
        1.0
    } else {
        -1.0
    }
}

#[test]
fn rotation_direction_is_identical_to_the_original_implementation() {
    let mut from = 0.0;
    while from < 360.0 {
        let mut to = 7.5;
        while to < 360.0 {
            let expected_answer = original_rotation_direction(from, to);
            let actual_answer = math::rotation_direction(from, to);
            assert_eq!(actual_answer, expected_answer);
            assert_eq!(actual_answer.abs(), 1.0);
            to += 15.0;
        }
        from += 15.0;
    }
}

#[test]
fn y_from_lstar_satisfies_given_values() {
    let cases = [
        (0.0, 0.0),
        (0.1, 0.0110705),
        (0.2, 0.0221411),
        (0.3, 0.0332116),
        (0.4, 0.0442822),
        (0.5, 0.0553528),
        (1.0, 0.1107056),
        (2.0, 0.2214112),
        (3.0, 0.3321169),
        (4.0, 0.4428225),
        (5.0, 0.5535282),
        (8.0, 0.8856451),
        (10.0, 1.1260199),
        (15.0, 1.9085832),
        (20.0, 2.9890524),
        (25.0, 4.4154767),
        (30.0, 6.2359055),
        (40.0, 11.2509737),
        (50.0, 18.4186518),
        (60.0, 28.1233342),
        (70.0, 40.7494157),
        (80.0, 56.6812907),
        (90.0, 76.3033539),
        (95.0, 87.6183294),
        (99.0, 97.4360239),
        (100.0, 100.0),
    ];
    for (lstar, y) in cases {
        close_to(y_from_lstar(lstar), y, 5.0);
    }
}

#[test]
fn y_from_lstar_is_inverse_of_lstar_from_y() {
    let mut y = 0.0;
    while y <= 100.0 {
        let lstar = lstar_from_y(y);
        let reconstructed_y = y_from_lstar(lstar);
        close_to(reconstructed_y, y, 8.0);
        y += 0.1;
    }
}

#[test]
fn lstar_from_y_satisfies_given_values() {
    let cases = [
        (0.0, 0.0),
        (0.1, 0.9032962),
        (0.2, 1.8065925),
        (0.3, 2.7098888),
        (0.4, 3.6131851),
        (0.5, 4.5164814),
        (0.8856451, 8.0),
        (1.0, 8.9914424),
        (2.0, 15.4872443),
        (3.0, 20.0438970),
        (4.0, 23.6714419),
        (5.0, 26.7347653),
        (10.0, 37.8424304),
        (15.0, 45.6341970),
        (20.0, 51.8372115),
        (25.0, 57.0754208),
        (30.0, 61.6542222),
        (40.0, 69.4695307),
        (50.0, 76.0692610),
        (60.0, 81.8381891),
        (70.0, 86.9968642),
        (80.0, 91.6848609),
        (90.0, 95.9967686),
        (95.0, 98.0335184),
        (99.0, 99.6120372),
        (100.0, 100.0),
    ];
    for (y, lstar) in cases {
        close_to(lstar_from_y(y), lstar, 5.0);
    }
}

#[test]
fn lstar_from_y_is_inverse_of_y_from_lstar() {
    let mut lstar = 0.0;
    while lstar <= 100.0 {
        let y = y_from_lstar(lstar);
        let reconstructed_lstar = lstar_from_y(y);
        close_to(reconstructed_lstar, lstar, 8.0);
        lstar += 0.1;
    }
}

// Tests of this port: the string and channel helpers have no upstream test.
// Their expected values are the specification of the functions (hex digits,
// the 3, 6 and 8 digit forms of `argbFromHex`).

#[test]
fn hex_round_trip() {
    assert_eq!(hex_from_argb(0xff3296fa), "#3296fa");
    assert_eq!(hex_from_argb(0xff000000), "#000000");
    assert_eq!(argb_from_hex("#3296fa"), Some(0xff3296fa));
    assert_eq!(argb_from_hex("3296FA"), Some(0xff3296fa));
    assert_eq!(argb_from_hex("#abc"), Some(0xffaabbcc));
    assert_eq!(argb_from_hex("#80112233"), Some(0xff112233));
    assert_eq!(argb_from_hex("#12"), None);
    assert_eq!(argb_from_hex("#12345"), None);
    assert_eq!(argb_from_hex("#gg0000"), None);
}

#[test]
fn channels_and_opacity() {
    let argb = 0x80_12_34_56;
    assert_eq!(alpha_from_argb(argb), 0x80);
    assert_eq!(red_from_argb(argb), 0x12);
    assert_eq!(green_from_argb(argb), 0x34);
    assert_eq!(blue_from_argb(argb), 0x56);
    assert!(!is_opaque(argb));
    assert!(is_opaque(0xff123456));
}

#[test]
fn degrees_and_clamps() {
    assert_eq!(math::sanitize_degrees_int(-30), 330);
    assert_eq!(math::sanitize_degrees_int(725), 5);
    assert_eq!(math::sanitize_degrees_double(-0.5), 359.5);
    assert_eq!(math::sanitize_degrees_double(360.0), 0.0);
    assert_eq!(math::difference_degrees(10.0, 350.0), 20.0);
    assert_eq!(math::signum(-3.0), -1);
    assert_eq!(math::signum(0.0), 0);
    assert_eq!(math::signum(2.0), 1);
    assert_eq!(math::clamp_int(0, 10, 11), 10);
    assert_eq!(math::clamp_int(0, 10, -1), 0);
    assert_eq!(math::clamp_double(0.0, 1.0, 0.5), 0.5);
    assert_eq!(math::lerp(0.0, 10.0, 0.25), 2.5);
}

#[test]
fn delinearized_rounds_half_up_and_clamps() {
    // 0.5 of 255 is 127.5: JavaScript's `Math.round` gives 128.
    let linear = linearized(128);
    assert_eq!(delinearized(linear), 128);
    assert_eq!(delinearized(-5.0), 0);
    assert_eq!(delinearized(120.0), 255);
}
