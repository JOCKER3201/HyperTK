//! Ported from Material Color Utilities (Apache-2.0):
//!   cpp/utils/utils_test.cc, cpp/cam/hct_solver_test.cc
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.
//!
//! The C++ tests add expected values the TypeScript tests lack (the
//! TypeScript tree's `utils_test.ts` has only the `yFromLstar` family).
//! `DoubleNear(x, e)` is `near`; `IntFromLstar` is `argb_from_lstar`;
//! `HexFromArgb` of the C++ library has no `#`, its test is skipped (the
//! TypeScript `hexFromArgb` is tested in `utils.rs`).

use hypertk_color::Cam16;
use hypertk_color::utils::color::*;
use hypertk_color::utils::math;

#[track_caller]
fn near(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} is not within {tolerance} of {expected}"
    );
}

const K_MATRIX: [[f64; 3]; 3] = [[1.0, 2.0, 3.0], [-4.0, 5.0, -6.0], [-7.0, -8.0, -9.0]];

#[test]
fn utils_signum() {
    assert_eq!(math::signum(0.001), 1);
    assert_eq!(math::signum(3.0), 1);
    assert_eq!(math::signum(100.0), 1);
    assert_eq!(math::signum(-0.002), -1);
    assert_eq!(math::signum(-4.0), -1);
    assert_eq!(math::signum(-101.0), -1);
    assert_eq!(math::signum(0.0), 0);
}

#[test]
fn utils_rotation_is_positive_for_counterclockwise() {
    assert_eq!(math::rotation_direction(0.0, 30.0), 1.0);
    assert_eq!(math::rotation_direction(0.0, 60.0), 1.0);
    assert_eq!(math::rotation_direction(0.0, 150.0), 1.0);
    assert_eq!(math::rotation_direction(90.0, 240.0), 1.0);
    assert_eq!(math::rotation_direction(300.0, 30.0), 1.0);
    assert_eq!(math::rotation_direction(270.0, 60.0), 1.0);
    assert_eq!(math::rotation_direction(360.0 * 2.0, 15.0), 1.0);
    assert_eq!(
        math::rotation_direction(360.0 * 3.0 + 15.0, -360.0 * 4.0 + 30.0),
        1.0
    );
}

#[test]
fn utils_rotation_is_negative_for_clockwise() {
    assert_eq!(math::rotation_direction(30.0, 0.0), -1.0);
    assert_eq!(math::rotation_direction(60.0, 0.0), -1.0);
    assert_eq!(math::rotation_direction(150.0, 0.0), -1.0);
    assert_eq!(math::rotation_direction(240.0, 90.0), -1.0);
    assert_eq!(math::rotation_direction(30.0, 300.0), -1.0);
    assert_eq!(math::rotation_direction(60.0, 270.0), -1.0);
    assert_eq!(math::rotation_direction(15.0, -360.0 * 2.0), -1.0);
    assert_eq!(
        math::rotation_direction(-360.0 * 4.0 + 270.0, 360.0 * 5.0 + 180.0),
        -1.0
    );
}

#[test]
fn utils_angle_difference() {
    let cases = [
        (0.0, 30.0, 30.0),
        (0.0, 60.0, 60.0),
        (0.0, 150.0, 150.0),
        (90.0, 240.0, 150.0),
        (300.0, 30.0, 90.0),
        (270.0, 60.0, 150.0),
        (30.0, 0.0, 30.0),
        (60.0, 0.0, 60.0),
        (150.0, 0.0, 150.0),
        (240.0, 90.0, 150.0),
        (30.0, 300.0, 90.0),
        (60.0, 270.0, 150.0),
    ];
    for (a, b, difference) in cases {
        assert_eq!(math::difference_degrees(a, b), difference);
    }
}

#[test]
fn utils_angle_sanitation() {
    assert_eq!(math::sanitize_degrees_int(30), 30);
    assert_eq!(math::sanitize_degrees_int(240), 240);
    assert_eq!(math::sanitize_degrees_int(360), 0);
    assert_eq!(math::sanitize_degrees_int(-30), 330);
    assert_eq!(math::sanitize_degrees_int(-750), 330);
    assert_eq!(math::sanitize_degrees_int(-54321), 39);

    near(math::sanitize_degrees_double(30.0), 30.0, 1e-4);
    near(math::sanitize_degrees_double(240.0), 240.0, 1e-4);
    near(math::sanitize_degrees_double(360.0), 0.0, 1e-4);
    near(math::sanitize_degrees_double(-30.0), 330.0, 1e-4);
    near(math::sanitize_degrees_double(-750.0), 330.0, 1e-4);
    near(math::sanitize_degrees_double(-54321.0), 39.0, 1e-4);
    near(math::sanitize_degrees_double(360.125), 0.125, 1e-4);
    near(math::sanitize_degrees_double(-11111.11), 48.89, 1e-4);
}

#[test]
fn utils_matrix_multiply() {
    let one = math::matrix_multiply([1.0, 3.0, 5.0], &K_MATRIX);
    near(one[0], 22.0, 1e-4);
    near(one[1], -19.0, 1e-4);
    near(one[2], -76.0, 1e-4);

    let two = math::matrix_multiply([-11.1, 22.2, -33.3], &K_MATRIX);
    near(two[0], -66.6, 1e-4);
    near(two[1], 355.2, 1e-4);
    near(two[2], 199.8, 1e-4);
}

#[test]
fn utils_channels() {
    assert_eq!(alpha_from_argb(0xff123456), 0xff);
    assert_eq!(alpha_from_argb(0xffabcdef), 0xff);
    assert_eq!(red_from_argb(0xff123456), 0x12);
    assert_eq!(red_from_argb(0xffabcdef), 0xab);
    assert_eq!(green_from_argb(0xff123456), 0x34);
    assert_eq!(green_from_argb(0xffabcdef), 0xcd);
    assert_eq!(blue_from_argb(0xff123456), 0x56);
    assert_eq!(blue_from_argb(0xffabcdef), 0xef);
}

#[test]
fn utils_opaqueness() {
    assert!(is_opaque(0xff123456));
    assert!(!is_opaque(0xf0123456));
    assert!(!is_opaque(0x00123456));
}

#[test]
fn utils_linearized_components() {
    near(linearized(0), 0.0, 1e-4);
    near(linearized(1), 0.0303527, 1e-4);
    near(linearized(2), 0.0607054, 1e-4);
    near(linearized(8), 0.242822, 1e-4);
    near(linearized(9), 0.273174, 1e-4);
    near(linearized(16), 0.518152, 1e-4);
    near(linearized(32), 1.44438, 1e-4);
    near(linearized(64), 5.12695, 1e-4);
    near(linearized(128), 21.5861, 1e-4);
    near(linearized(255), 100.0, 1e-4);
}

#[test]
fn utils_delinearized_components() {
    assert_eq!(delinearized(0.0), 0);
    assert_eq!(delinearized(0.0303527), 1);
    assert_eq!(delinearized(0.0607054), 2);
    assert_eq!(delinearized(0.242822), 8);
    assert_eq!(delinearized(0.273174), 9);
    assert_eq!(delinearized(0.518152), 16);
    assert_eq!(delinearized(1.44438), 32);
    assert_eq!(delinearized(5.12695), 64);
    assert_eq!(delinearized(21.5861), 128);
    assert_eq!(delinearized(100.0), 255);

    assert_eq!(delinearized(25.0), 137);
    assert_eq!(delinearized(50.0), 188);
    assert_eq!(delinearized(75.0), 225);

    // Delinearized clamps out-of-range inputs.
    assert_eq!(delinearized(-1.0), 0);
    assert_eq!(delinearized(-10000.0), 0);
    assert_eq!(delinearized(101.0), 255);
    assert_eq!(delinearized(10000.0), 255);
}

#[test]
fn utils_delinearized_is_left_inverse_of_linearized() {
    for component in [0u8, 1, 2, 8, 9, 16, 32, 64, 128, 255] {
        assert_eq!(delinearized(linearized(component)), component);
    }
}

#[test]
fn utils_argb_from_linrgb() {
    assert_eq!(argb_from_linrgb([25.0, 50.0, 75.0]), 0xff89bce1);
    assert_eq!(argb_from_linrgb([0.03, 0.06, 0.12]), 0xff010204);
}

#[test]
fn utils_lstar_from_argb() {
    near(lstar_from_argb(0xff89bce1), 74.011, 1e-4);
    near(lstar_from_argb(0xff010204), 0.529651, 1e-4);
}

#[test]
fn utils_int_from_lstar() {
    // Given an L* brightness value in [0, 100], `argb_from_lstar` returns a
    // greyscale colour in ARGB format with that brightness. For L* outside
    // the domain [0, 100], returns black or white.
    let cases = [
        (0.0, 0xff000000),
        (0.25, 0xff010101),
        (0.5, 0xff020202),
        (1.0, 0xff040404),
        (2.0, 0xff070707),
        (4.0, 0xff0e0e0e),
        (8.0, 0xff181818),
        (25.0, 0xff3b3b3b),
        (50.0, 0xff777777),
        (75.0, 0xffb9b9b9),
        (99.0, 0xfffcfcfc),
        (100.0, 0xffffffff),
        (-1.0, 0xff000000),
        (-2.0, 0xff000000),
        (-3.0, 0xff000000),
        (-9999999.0, 0xff000000),
        (101.0, 0xffffffff),
        (111.0, 0xffffffff),
        (9999999.0, 0xffffffff),
    ];
    for (lstar, argb) in cases {
        assert_eq!(argb_from_lstar(lstar), argb, "L* {lstar}");
    }
}

#[test]
fn utils_lstar_argb_roundtrip_property() {
    // Confirms that L* -> ARGB -> L* preserves the original value (taking
    // ARGB rounding into consideration).
    for lstar in [0.0, 1.0, 2.0, 8.0, 25.0, 50.0, 75.0, 99.0, 100.0] {
        near(lstar_from_argb(argb_from_lstar(lstar)), lstar, 1.0);
    }
}

#[test]
fn utils_argb_lstar_roundtrip_property() {
    // Confirms that ARGB -> L* -> ARGB preserves the original value for
    // greyscale colours.
    for argb in [
        0xff000000, 0xff010101, 0xff020202, 0xff111111, 0xff333333, 0xff777777, 0xffbbbbbb,
        0xfffefefe, 0xffffffff,
    ] {
        assert_eq!(argb_from_lstar(lstar_from_argb(argb)), argb);
    }
}

#[test]
fn utils_y_lstar_roundtrip_property() {
    for lstar in [0.0, 0.5, 1.0, 10.0, 50.0, 99.0, 100.0] {
        near(lstar_from_y(y_from_lstar(lstar)), lstar, 1e-8);
    }
    for y in [0.0, 0.5, 1.0, 10.0, 50.0, 99.0, 100.0] {
        near(y_from_lstar(lstar_from_y(y)), y, 1e-8);
    }
}

fn hct_solver_recovers(color: u32) {
    let cam = Cam16::from_int(color);
    let tone = lstar_from_argb(color);
    let recovered = hypertk_color::HctSolver::solve_to_int(cam.hue, cam.chroma, tone);
    assert_eq!(recovered, color, "{color:#x}");
}

#[test]
fn hct_solver_red() {
    hct_solver_recovers(0xfffe0315);
}

#[test]
fn hct_solver_green() {
    hct_solver_recovers(0xff15fe03);
}

#[test]
fn hct_solver_blue() {
    hct_solver_recovers(0xff0315fe);
}

#[test]
fn hct_solver_sampled() {
    // Every 4099th colour of the 16_777_216 (4099 is prime to 2^24).
    let mut index = 0u32;
    while index <= 0xffffff {
        hct_solver_recovers(0xff000000 | index);
        index += 4099;
    }
}

#[test]
#[ignore = "exhaustive: all 16_777_216 colours, minutes in a debug build"]
fn hct_solver_exhaustive() {
    for index in 0..=0xffffffu32 {
        hct_solver_recovers(0xff000000 | index);
    }
}
