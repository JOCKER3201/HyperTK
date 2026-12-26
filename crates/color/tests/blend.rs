//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/blend/blend_test.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.

mod common;

use common::assert_color;
use hypertk_color::blend::harmonize;

const RED: u32 = 0xffff0000;
const BLUE: u32 = 0xff0000ff;
const GREEN: u32 = 0xff00ff00;
const YELLOW: u32 = 0xffffff00;

#[test]
fn harmonize_red_to_blue() {
    assert_color(harmonize(RED, BLUE), 0xfffb0057);
}

#[test]
fn harmonize_red_to_green() {
    assert_color(harmonize(RED, GREEN), 0xffd85600);
}

#[test]
fn harmonize_red_to_yellow() {
    assert_color(harmonize(RED, YELLOW), 0xffd85600);
}

#[test]
fn harmonize_blue_to_green() {
    assert_color(harmonize(BLUE, GREEN), 0xff0047a3);
}

#[test]
fn harmonize_blue_to_red() {
    assert_color(harmonize(BLUE, RED), 0xff5700dc);
}

#[test]
fn harmonize_blue_to_yellow() {
    assert_color(harmonize(BLUE, YELLOW), 0xff0047a3);
}

#[test]
fn harmonize_green_to_blue() {
    assert_color(harmonize(GREEN, BLUE), 0xff00fc94);
}

#[test]
fn harmonize_green_to_red() {
    assert_color(harmonize(GREEN, RED), 0xffb1f000);
}

#[test]
fn harmonize_green_to_yellow() {
    assert_color(harmonize(GREEN, YELLOW), 0xffb1f000);
}

#[test]
fn harmonize_yellow_to_blue() {
    assert_color(harmonize(YELLOW, BLUE), 0xffebffba);
}

#[test]
fn harmonize_yellow_to_green() {
    assert_color(harmonize(YELLOW, GREEN), 0xffebffba);
}

#[test]
fn harmonize_yellow_to_red() {
    assert_color(harmonize(YELLOW, RED), 0xfffff6e3);
}
