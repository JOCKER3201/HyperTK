//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/score/score_test.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.
//!
//! PORT: upstream's `Map` of colours to populations is a list of pairs in
//! insertion order.

use hypertk_color::ScoreOptions;
use hypertk_color::score::score;

#[test]
fn scoring_prioritizes_chroma() {
    let colors_to_population = [(0xff000000, 1), (0xffffffff, 1), (0xff0000ff, 1)];

    let ranked = score(
        &colors_to_population,
        ScoreOptions {
            desired: 4,
            ..ScoreOptions::default()
        },
    );

    assert_eq!(ranked.len(), 1);
    assert_eq!(ranked[0], 0xff0000ff);
}

#[test]
fn scoring_prioritizes_chroma_when_proportions_equal() {
    let colors_to_population = [(0xffff0000, 1), (0xff00ff00, 1), (0xff0000ff, 1)];

    let ranked = score(
        &colors_to_population,
        ScoreOptions {
            desired: 4,
            ..ScoreOptions::default()
        },
    );

    assert_eq!(ranked.len(), 3);
    assert_eq!(ranked[0], 0xffff0000);
    assert_eq!(ranked[1], 0xff00ff00);
    assert_eq!(ranked[2], 0xff0000ff);
}

#[test]
fn scoring_generates_gblue_when_no_colors_available() {
    let colors_to_population = [(0xff000000, 1)];

    let ranked = score(
        &colors_to_population,
        ScoreOptions {
            desired: 4,
            ..ScoreOptions::default()
        },
    );

    assert_eq!(ranked.len(), 1);
    assert_eq!(ranked[0], 0xff4285f4);
}

#[test]
fn scoring_dedupes_nearby_hues() {
    let colors_to_population = [
        (0xff008772, 1), // H 180 C 42 T 50
        (0xff318477, 1), // H 184 C 35 T 50
    ];

    let ranked = score(
        &colors_to_population,
        ScoreOptions {
            desired: 4,
            ..ScoreOptions::default()
        },
    );

    assert_eq!(ranked.len(), 1);
    assert_eq!(ranked[0], 0xff008772);
}

#[test]
fn scoring_maximizes_hue_distance() {
    let colors_to_population = [
        (0xff008772, 1), // H 180 C 42 T 50
        (0xff008587, 1), // H 198 C 50 T 50
        (0xff007ebc, 1), // H 245 C 50 T 50
    ];

    let ranked = score(
        &colors_to_population,
        ScoreOptions {
            desired: 2,
            ..ScoreOptions::default()
        },
    );

    assert_eq!(ranked.len(), 2);
    assert_eq!(ranked[0], 0xff007ebc);
    assert_eq!(ranked[1], 0xff008772);
}

#[test]
fn scoring_passes_generated_scenario_one() {
    let colors_to_population = [(0xff7ea16d, 67), (0xffd8ccae, 67), (0xff835c0d, 49)];

    let ranked = score(
        &colors_to_population,
        ScoreOptions {
            desired: 3,
            fallback_color_argb: 0xff8d3819,
            filter: false,
        },
    );

    assert_eq!(ranked.len(), 3);
    assert_eq!(ranked[0], 0xff7ea16d);
    assert_eq!(ranked[1], 0xffd8ccae);
    assert_eq!(ranked[2], 0xff835c0d);
}

#[test]
fn scoring_passes_generated_scenario_two() {
    let colors_to_population = [
        (0xffd33881, 14),
        (0xff3205cc, 77),
        (0xff0b48cf, 36),
        (0xffa08f5d, 81),
    ];

    let ranked = score(
        &colors_to_population,
        ScoreOptions {
            desired: 4,
            fallback_color_argb: 0xff7d772b,
            filter: true,
        },
    );

    assert_eq!(ranked.len(), 3);
    assert_eq!(ranked[0], 0xff3205cc);
    assert_eq!(ranked[1], 0xffa08f5d);
    assert_eq!(ranked[2], 0xffd33881);
}

#[test]
fn scoring_passes_generated_scenario_three() {
    let colors_to_population = [
        (0xffbe94a6, 23),
        (0xffc33fd7, 42),
        (0xff899f36, 90),
        (0xff94c574, 82),
    ];

    let ranked = score(
        &colors_to_population,
        ScoreOptions {
            desired: 3,
            fallback_color_argb: 0xffaa79a4,
            filter: true,
        },
    );

    assert_eq!(ranked.len(), 3);
    assert_eq!(ranked[0], 0xff94c574);
    assert_eq!(ranked[1], 0xffc33fd7);
    assert_eq!(ranked[2], 0xffbe94a6);
}

#[test]
fn scoring_passes_generated_scenario_four() {
    let colors_to_population = [
        (0xffdf241c, 85),
        (0xff685859, 44),
        (0xffd06d5f, 34),
        (0xff561c54, 27),
        (0xff713090, 88),
    ];

    let ranked = score(
        &colors_to_population,
        ScoreOptions {
            desired: 5,
            fallback_color_argb: 0xff58c19c,
            filter: false,
        },
    );

    assert_eq!(ranked.len(), 2);
    assert_eq!(ranked[0], 0xffdf241c);
    assert_eq!(ranked[1], 0xff561c54);
}

#[test]
fn scoring_passes_generated_scenario_five() {
    let colors_to_population = [
        (0xffbe66f8, 41),
        (0xff4bbda9, 88),
        (0xff80f6f9, 44),
        (0xffab8017, 43),
        (0xffe89307, 65),
    ];

    let ranked = score(
        &colors_to_population,
        ScoreOptions {
            desired: 3,
            fallback_color_argb: 0xff916691,
            filter: false,
        },
    );

    assert_eq!(ranked.len(), 3);
    assert_eq!(ranked[0], 0xffab8017);
    assert_eq!(ranked[1], 0xff4bbda9);
    assert_eq!(ranked[2], 0xffbe66f8);
}

#[test]
fn scoring_passes_generated_scenario_six() {
    let colors_to_population = [
        (0xff18ea8f, 93),
        (0xff327593, 18),
        (0xff066a18, 53),
        (0xfffa8a23, 74),
        (0xff04ca1f, 62),
    ];

    let ranked = score(
        &colors_to_population,
        ScoreOptions {
            desired: 2,
            fallback_color_argb: 0xff4c377a,
            filter: false,
        },
    );

    assert_eq!(ranked.len(), 2);
    assert_eq!(ranked[0], 0xff18ea8f);
    assert_eq!(ranked[1], 0xfffa8a23);
}

#[test]
fn scoring_passes_generated_scenario_seven() {
    let colors_to_population = [
        (0xff2e05ed, 23),
        (0xff153e55, 90),
        (0xff9ab220, 23),
        (0xff153379, 66),
        (0xff68bcc3, 81),
    ];

    let ranked = score(
        &colors_to_population,
        ScoreOptions {
            desired: 2,
            fallback_color_argb: 0xfff588dc,
            filter: true,
        },
    );

    assert_eq!(ranked.len(), 2);
    assert_eq!(ranked[0], 0xff2e05ed);
    assert_eq!(ranked[1], 0xff9ab220);
}

#[test]
fn scoring_passes_generated_scenario_eight() {
    let colors_to_population = [
        (0xff816ec5, 24),
        (0xff6dcb94, 19),
        (0xff3cae91, 98),
        (0xff5b542f, 25),
    ];

    let ranked = score(
        &colors_to_population,
        ScoreOptions {
            desired: 1,
            fallback_color_argb: 0xff84b0fd,
            filter: false,
        },
    );

    assert_eq!(ranked.len(), 1);
    assert_eq!(ranked[0], 0xff3cae91);
}

#[test]
fn scoring_passes_generated_scenario_nine() {
    let colors_to_population = [
        (0xff206f86, 52),
        (0xff4a620d, 96),
        (0xfff51401, 85),
        (0xff2b8ebf, 3),
        (0xff277766, 59),
    ];

    let ranked = score(
        &colors_to_population,
        ScoreOptions {
            desired: 3,
            fallback_color_argb: 0xff02b415,
            filter: true,
        },
    );

    assert_eq!(ranked.len(), 3);
    assert_eq!(ranked[0], 0xfff51401);
    assert_eq!(ranked[1], 0xff4a620d);
    assert_eq!(ranked[2], 0xff2b8ebf);
}

#[test]
fn scoring_passes_generated_scenario_ten() {
    let colors_to_population = [
        (0xff8b1d99, 54),
        (0xff27effe, 43),
        (0xff6f558d, 2),
        (0xff77fdf2, 78),
    ];

    let ranked = score(
        &colors_to_population,
        ScoreOptions {
            desired: 4,
            fallback_color_argb: 0xff5e7a10,
            filter: true,
        },
    );

    assert_eq!(ranked.len(), 3);
    assert_eq!(ranked[0], 0xff27effe);
    assert_eq!(ranked[1], 0xff8b1d99);
    assert_eq!(ranked[2], 0xff6f558d);
}
