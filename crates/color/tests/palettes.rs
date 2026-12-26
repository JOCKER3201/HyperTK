//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/palettes/palettes_test.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.

use hypertk_color::palettes::{CorePalette, TonalPalette};

#[test]
fn tonal_palette_of_blue() {
    let blue = TonalPalette::from_int(0xff0000ff);

    assert_eq!(blue.tone(100.0), 0xffffffff);
    assert_eq!(blue.tone(95.0), 0xfff1efff);
    assert_eq!(blue.tone(90.0), 0xffe0e0ff);
    assert_eq!(blue.tone(80.0), 0xffbec2ff);
    assert_eq!(blue.tone(70.0), 0xff9da3ff);
    assert_eq!(blue.tone(60.0), 0xff7c84ff);
    assert_eq!(blue.tone(50.0), 0xff5a64ff);
    assert_eq!(blue.tone(40.0), 0xff343dff);
    assert_eq!(blue.tone(30.0), 0xff0000ef);
    assert_eq!(blue.tone(20.0), 0xff0001ac);
    assert_eq!(blue.tone(10.0), 0xff00006e);
    assert_eq!(blue.tone(0.0), 0xff000000);
}

#[test]
fn core_palette_of_blue() {
    let core = CorePalette::of(0xff0000ff);

    assert_eq!(core.a1.tone(100.0), 0xffffffff);
    assert_eq!(core.a1.tone(95.0), 0xfff1efff);
    assert_eq!(core.a1.tone(90.0), 0xffe0e0ff);
    assert_eq!(core.a1.tone(80.0), 0xffbec2ff);
    assert_eq!(core.a1.tone(70.0), 0xff9da3ff);
    assert_eq!(core.a1.tone(60.0), 0xff7c84ff);
    assert_eq!(core.a1.tone(50.0), 0xff5a64ff);
    assert_eq!(core.a1.tone(40.0), 0xff343dff);
    assert_eq!(core.a1.tone(30.0), 0xff0000ef);
    assert_eq!(core.a1.tone(20.0), 0xff0001ac);
    assert_eq!(core.a1.tone(10.0), 0xff00006e);
    assert_eq!(core.a1.tone(0.0), 0xff000000);

    assert_eq!(core.a2.tone(100.0), 0xffffffff);
    assert_eq!(core.a2.tone(95.0), 0xfff1efff);
    assert_eq!(core.a2.tone(90.0), 0xffe1e0f9);
    assert_eq!(core.a2.tone(80.0), 0xffc5c4dd);
    assert_eq!(core.a2.tone(70.0), 0xffa9a9c1);
    assert_eq!(core.a2.tone(60.0), 0xff8f8fa6);
    assert_eq!(core.a2.tone(50.0), 0xff75758b);
    assert_eq!(core.a2.tone(40.0), 0xff5c5d72);
    assert_eq!(core.a2.tone(30.0), 0xff444559);
    assert_eq!(core.a2.tone(20.0), 0xff2e2f42);
    assert_eq!(core.a2.tone(10.0), 0xff191a2c);
    assert_eq!(core.a2.tone(0.0), 0xff000000);
}

#[test]
fn core_palette_content_of_blue() {
    let core = CorePalette::content_of(0xff0000ff);

    assert_eq!(core.a1.tone(100.0), 0xffffffff);
    assert_eq!(core.a1.tone(95.0), 0xfff1efff);
    assert_eq!(core.a1.tone(90.0), 0xffe0e0ff);
    assert_eq!(core.a1.tone(80.0), 0xffbec2ff);
    assert_eq!(core.a1.tone(70.0), 0xff9da3ff);
    assert_eq!(core.a1.tone(60.0), 0xff7c84ff);
    assert_eq!(core.a1.tone(50.0), 0xff5a64ff);
    assert_eq!(core.a1.tone(40.0), 0xff343dff);
    assert_eq!(core.a1.tone(30.0), 0xff0000ef);
    assert_eq!(core.a1.tone(20.0), 0xff0001ac);
    assert_eq!(core.a1.tone(10.0), 0xff00006e);
    assert_eq!(core.a1.tone(0.0), 0xff000000);

    assert_eq!(core.a2.tone(100.0), 0xffffffff);
    assert_eq!(core.a2.tone(95.0), 0xfff1efff);
    assert_eq!(core.a2.tone(90.0), 0xffe0e0ff);
    assert_eq!(core.a2.tone(80.0), 0xffc1c3f4);
    assert_eq!(core.a2.tone(70.0), 0xffa5a7d7);
    assert_eq!(core.a2.tone(60.0), 0xff8b8dbb);
    assert_eq!(core.a2.tone(50.0), 0xff7173a0);
    assert_eq!(core.a2.tone(40.0), 0xff585b86);
    assert_eq!(core.a2.tone(30.0), 0xff40436d);
    assert_eq!(core.a2.tone(20.0), 0xff2a2d55);
    assert_eq!(core.a2.tone(10.0), 0xff14173f);
    assert_eq!(core.a2.tone(0.0), 0xff000000);
}

#[test]
fn key_color_with_exact_chroma() {
    // Requested chroma is exactly achievable at a certain tone.
    let palette = TonalPalette::from_hue_and_chroma(50.0, 60.0);
    let result = palette.key_color;

    let hue_difference = (result.hue() - 50.0).abs();
    assert!(hue_difference < 10.0);
    let chroma_difference = (result.chroma() - 60.0).abs();
    assert!(chroma_difference < 0.5);
    // Tone might vary, but should be within the range from 0 to 100.
    assert!(result.tone() > 0.0);
    assert!(result.tone() < 100.0);
}

#[test]
fn key_color_with_unusually_high_chroma() {
    // Requested chroma is above what is achievable. For Hue 149, chroma peak
    // is 89.6 at Tone 87.9. The result key color's chroma should be close to
    // the chroma peak.
    let palette = TonalPalette::from_hue_and_chroma(149.0, 200.0);
    let result = palette.key_color;

    let hue_difference = (result.hue() - 149.0).abs();
    assert!(hue_difference < 10.0);
    assert!(result.chroma() > 89.0);
    // Tone might vary, but should be within the range from 0 to 100.
    assert!(result.tone() > 0.0);
    assert!(result.tone() < 100.0);
}

#[test]
fn key_color_with_unusually_low_chroma() {
    // By definition, the key color should be the first tone, starting from
    // Tone 50, matching the given hue and chroma. When requesting a very low
    // chroma, the result should be close to Tone 50, since most tones can
    // produce a low chroma.
    let palette = TonalPalette::from_hue_and_chroma(50.0, 3.0);
    let result = palette.key_color;

    let hue_difference = (result.hue() - 50.0).abs();
    assert!(hue_difference < 10.0);
    let chroma_difference = (result.chroma() - 3.0).abs();
    assert!(chroma_difference < 0.5);
    let tone_difference = (result.tone() - 50.0).abs();
    assert!(tone_difference < 0.5);
}
