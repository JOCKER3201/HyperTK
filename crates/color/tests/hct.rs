//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/hct/hct_test.ts, hct_round_trip_test.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.

mod common;

use common::close_to;
use hypertk_color::utils::color::{argb_from_rgb, blue_from_argb, green_from_argb, red_from_argb};
use hypertk_color::{Cam16, Hct, ViewingConditions};

const RED: u32 = 0xffff0000;
const GREEN: u32 = 0xff00ff00;
const BLUE: u32 = 0xff0000ff;
const WHITE: u32 = 0xffffffff;
const BLACK: u32 = 0xff000000;

#[test]
fn cam_to_argb_red() {
    let cam = Cam16::from_int(RED);
    close_to(cam.hue, 27.408, 3.0);
    close_to(cam.chroma, 113.358, 3.0);
    close_to(cam.j, 46.445, 3.0);
    close_to(cam.m, 89.494, 3.0);
    close_to(cam.s, 91.890, 3.0);
    close_to(cam.q, 105.989, 3.0);
}

#[test]
fn cam_to_argb_green() {
    let cam = Cam16::from_int(GREEN);
    close_to(cam.hue, 142.140, 3.0);
    close_to(cam.chroma, 108.410, 3.0);
    close_to(cam.j, 79.332, 3.0);
    close_to(cam.m, 85.588, 3.0);
    close_to(cam.s, 78.605, 3.0);
    close_to(cam.q, 138.520, 3.0);
}

#[test]
fn cam_to_argb_blue() {
    let cam = Cam16::from_int(BLUE);
    close_to(cam.hue, 282.788, 3.0);
    close_to(cam.chroma, 87.231, 3.0);
    close_to(cam.j, 25.466, 3.0);
    close_to(cam.m, 68.867, 3.0);
    close_to(cam.s, 93.675, 3.0);
    close_to(cam.q, 78.481, 3.0);
}

#[test]
fn cam_to_argb_white() {
    let cam = Cam16::from_int(WHITE);
    close_to(cam.hue, 209.492, 3.0);
    close_to(cam.chroma, 2.869, 3.0);
    close_to(cam.j, 100.0, 3.0);
    close_to(cam.m, 2.265, 3.0);
    close_to(cam.s, 12.068, 3.0);
    close_to(cam.q, 155.521, 3.0);
}

#[test]
fn cam_to_argb_black() {
    let cam = Cam16::from_int(BLACK);
    close_to(cam.hue, 0.0, 3.0);
    close_to(cam.chroma, 0.0, 3.0);
    close_to(cam.j, 0.0, 3.0);
    close_to(cam.m, 0.0, 3.0);
    close_to(cam.s, 0.0, 3.0);
    close_to(cam.q, 0.0, 3.0);
}

#[test]
fn cam_to_argb_to_cam_red() {
    assert_eq!(Cam16::from_int(RED).to_int(), RED);
}

#[test]
fn cam_to_argb_to_cam_green() {
    assert_eq!(Cam16::from_int(GREEN).to_int(), GREEN);
}

#[test]
fn cam_to_argb_to_cam_blue() {
    assert_eq!(Cam16::from_int(BLUE).to_int(), BLUE);
}

#[test]
fn argb_to_hct_green() {
    let hct = Hct::from_int(GREEN);
    close_to(hct.hue(), 142.139, 2.0);
    close_to(hct.chroma(), 108.410, 2.0);
    close_to(hct.tone(), 87.737, 2.0);
}

#[test]
fn argb_to_hct_blue() {
    let hct = Hct::from_int(BLUE);
    close_to(hct.hue(), 282.788, 2.0);
    close_to(hct.chroma(), 87.230, 2.0);
    close_to(hct.tone(), 32.302, 2.0);
}

#[test]
fn argb_to_hct_blue_tone_90() {
    let hct = Hct::from(282.788, 87.230, 90.0);
    close_to(hct.hue(), 282.239, 2.0);
    close_to(hct.chroma(), 19.144, 2.0);
    close_to(hct.tone(), 90.035, 2.0);
}

#[test]
fn viewing_conditions_default() {
    let vc = ViewingConditions::standard();
    close_to(vc.n, 0.184, 3.0);
    close_to(vc.aw, 29.981, 3.0);
    close_to(vc.nbb, 1.017, 3.0);
    close_to(vc.ncb, 1.017, 3.0);
    close_to(vc.c, 0.69, 3.0);
    close_to(vc.nc, 1.0, 3.0);
    close_to(vc.rgb_d[0], 1.021, 3.0);
    close_to(vc.rgb_d[1], 0.986, 3.0);
    close_to(vc.rgb_d[2], 0.934, 3.0);
    close_to(vc.fl, 0.388, 3.0);
    close_to(vc.f_l_root, 0.789, 3.0);
    close_to(vc.z, 1.909, 3.0);
}

fn color_is_on_boundary(argb: u32) -> bool {
    red_from_argb(argb) == 0
        || red_from_argb(argb) == 255
        || green_from_argb(argb) == 0
        || green_from_argb(argb) == 255
        || blue_from_argb(argb) == 0
        || blue_from_argb(argb) == 255
}

#[test]
fn cam_solver_returns_a_sufficiently_close_color() {
    for hue in (15..360).step_by(30) {
        for chroma in (0..=100).step_by(10) {
            for tone in (20..=80).step_by(10) {
                let (hue, chroma, tone) = (f64::from(hue), f64::from(chroma), f64::from(tone));
                let hct_color = Hct::from(hue, chroma, tone);

                if chroma > 0.0 {
                    assert!((hct_color.hue() - hue).abs() <= 4.0);
                }

                assert!(hct_color.chroma() >= 0.0);
                assert!(hct_color.chroma() <= chroma + 2.5);

                if hct_color.chroma() < chroma - 2.5 {
                    assert!(color_is_on_boundary(hct_color.to_int()));
                }

                assert!((hct_color.tone() - tone).abs() <= 0.5);
            }
        }
    }
}

#[test]
fn hct_roundtrip_preserves_original_color() {
    // Testing 512 out of 16_777_216 colors.
    for r in (0..296u32).step_by(37) {
        for g in (0..296u32).step_by(37) {
            for b in (0..296u32).step_by(37) {
                let argb = argb_from_rgb(r.min(255) as u8, g.min(255) as u8, b.min(255) as u8);
                let hct = Hct::from_int(argb);
                let reconstructed = Hct::from(hct.hue(), hct.chroma(), hct.tone()).to_int();
                assert_eq!(reconstructed, argb);
            }
        }
    }
}

// Tests of this port (no upstream counterpart): the setters re-solve and the
// hue predicates use upstream's half-open ranges.

#[test]
fn hct_setters_re_solve() {
    let mut hct = Hct::from_int(0xff6750a4);
    let chroma = hct.chroma();
    hct.set_tone(50.0);
    close_to(hct.tone(), 50.0, 0.0);
    hct.set_chroma(chroma / 2.0);
    assert!(hct.chroma() < chroma);
    hct.set_hue(120.0);
    close_to(hct.hue(), 120.0, -0.5);
}

#[test]
fn hct_hue_ranges() {
    assert!(Hct::is_blue(250.0) && Hct::is_blue(269.9) && !Hct::is_blue(270.0));
    assert!(Hct::is_yellow(105.0) && !Hct::is_yellow(125.0));
    assert!(Hct::is_cyan(170.0) && !Hct::is_cyan(207.0));
}
