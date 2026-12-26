//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/dynamiccolor/dynamic_color_test.ts,
//!   typescript/dynamiccolor/fixed_dynamic_color_test.ts,
//!   dart/test/dynamic_color_test.dart ("Values are correct"),
//!   cpp/scheme/scheme_monochrome_test.cc
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.
//!
//! PORT: upstream's `MaterialDynamicColors.x` statics are
//! `MaterialDynamicColors::new().role(Role::X)`; the schemes are those of
//! `hypertk_color::scheme` (phone, 2021 spec, as upstream's constructors
//! default). `fail(...)` collects its message and the test asserts that none
//! was collected.

mod common;

use std::collections::HashMap;

use common::close_to;
use hypertk_color::contrast::ratio_of_tones;
use hypertk_color::dynamiccolor::{ContrastCurve, DynamicColor};
use hypertk_color::scheme;
use hypertk_color::utils::color::lstar_from_argb;
use hypertk_color::{DynamicScheme, Hct, MaterialDynamicColors, Platform, Role, SpecVersion};

const SEED_COLORS: [u32; 4] = [0xffff0000, 0xffffff00, 0xff00ff00, 0xff0000ff];

const CONTRAST_LEVELS: [f64; 9] = [-1.0, -0.75, -0.5, -0.25, 0.0, 0.25, 0.5, 0.75, 1.0];

/// The colours of upstream's `colors` list.
const COLORS: [Role; 49] = [
    Role::Background,
    Role::OnBackground,
    Role::Surface,
    Role::SurfaceDim,
    Role::SurfaceBright,
    Role::SurfaceContainerLowest,
    Role::SurfaceContainerLow,
    Role::SurfaceContainer,
    Role::SurfaceContainerHigh,
    Role::SurfaceContainerHighest,
    Role::OnSurface,
    Role::SurfaceVariant,
    Role::OnSurfaceVariant,
    Role::InverseSurface,
    Role::InverseOnSurface,
    Role::Outline,
    Role::OutlineVariant,
    Role::Shadow,
    Role::Scrim,
    Role::SurfaceTint,
    Role::Primary,
    Role::OnPrimary,
    Role::PrimaryContainer,
    Role::OnPrimaryContainer,
    Role::InversePrimary,
    Role::Secondary,
    Role::OnSecondary,
    Role::SecondaryContainer,
    Role::OnSecondaryContainer,
    Role::Tertiary,
    Role::OnTertiary,
    Role::TertiaryContainer,
    Role::OnTertiaryContainer,
    Role::Error,
    Role::OnError,
    Role::ErrorContainer,
    Role::OnErrorContainer,
    Role::PrimaryFixed,
    Role::PrimaryFixedDim,
    Role::OnPrimaryFixed,
    Role::OnPrimaryFixedVariant,
    Role::SecondaryFixed,
    Role::SecondaryFixedDim,
    Role::OnSecondaryFixed,
    Role::OnSecondaryFixedVariant,
    Role::TertiaryFixed,
    Role::TertiaryFixedDim,
    Role::OnTertiaryFixed,
    Role::OnTertiaryFixedVariant,
];

fn color_by_name() -> HashMap<String, DynamicColor> {
    let colors = MaterialDynamicColors::new();
    COLORS
        .iter()
        .map(|role| {
            let color = colors.role(*role).expect("role of the 2026 spec");
            (color.name.clone(), color)
        })
        .collect()
}

const TEXT_SURFACE_PAIRS: [(&str, &str); 11] = [
    ("on_primary", "primary"),
    ("on_primary_container", "primary_container"),
    ("on_secondary", "secondary"),
    ("on_secondary_container", "secondary_container"),
    ("on_tertiary", "tertiary"),
    ("on_tertiary_container", "tertiary_container"),
    ("on_error", "error"),
    ("on_error_container", "error_container"),
    ("on_background", "background"),
    ("on_surface_variant", "surface_bright"),
    ("on_surface_variant", "surface_dim"),
];

fn get_min_requirement(curve: &ContrastCurve, level: f64) -> f64 {
    if level >= 1.0 {
        return curve.high;
    }
    if level >= 0.5 {
        return curve.medium;
    }
    if level >= 0.0 {
        return curve.normal;
    }
    curve.low
}

fn get_pairs<'a>(resp: bool, fores: &[&'a str], backs: &[&'a str]) -> Vec<(&'a str, &'a str)> {
    let mut ans = Vec::new();
    if resp {
        for i in 0..fores.len() {
            ans.push((fores[i], backs[i]));
        }
    } else {
        for f in fores {
            for b in backs {
                ans.push((*f, *b));
            }
        }
    }
    ans
}

fn schemes() -> Vec<DynamicScheme> {
    let mut schemes = Vec::new();
    for color in SEED_COLORS {
        let color = Hct::from_int(color);
        for contrast_level in CONTRAST_LEVELS {
            for is_dark in [false, true] {
                let args = (
                    color,
                    is_dark,
                    contrast_level,
                    SpecVersion::Spec2021,
                    Platform::Phone,
                );
                schemes.push(scheme::content(args.0, args.1, args.2, args.3, args.4));
                schemes.push(scheme::expressive(args.0, args.1, args.2, args.3, args.4));
                schemes.push(scheme::fidelity(args.0, args.1, args.2, args.3, args.4));
                schemes.push(scheme::monochrome(args.0, args.1, args.2, args.3, args.4));
                schemes.push(scheme::neutral(args.0, args.1, args.2, args.3, args.4));
                schemes.push(scheme::tonal_spot(args.0, args.1, args.2, args.3, args.4));
                schemes.push(scheme::vibrant(args.0, args.1, args.2, args.3, args.4));
            }
        }
    }
    schemes
}

fn role_color(role: Role) -> DynamicColor {
    MaterialDynamicColors::new().role(role).unwrap()
}

#[test]
fn dynamic_color_generates_colors_respecting_contrast() {
    // Parametric test, ensuring that dynamic schemes respect contrast
    // between text-surface pairs.
    let color_by_name = color_by_name();
    let mut failures = Vec::new();
    for scheme in schemes() {
        for (fg_name, bg_name) in TEXT_SURFACE_PAIRS {
            // Expect that each text-surface pair has a minimum contrast of 4.5
            // (unreduced contrast), or 3.0 (reduced contrast).
            let foreground_tone = color_by_name[fg_name].get_hct(&scheme).tone();
            let background_tone = color_by_name[bg_name].get_hct(&scheme).tone();
            let contrast = ratio_of_tones(foreground_tone, background_tone);

            let minimum_requirement = if scheme.contrast_level >= 0.0 {
                4.5
            } else {
                3.0
            };

            if contrast < minimum_requirement {
                failures.push(format!(
                    "{fg_name} on {bg_name} is {contrast}, needed {minimum_requirement} ({:?})",
                    scheme.variant
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

enum Constraint {
    Contrast {
        respectively: bool,
        values: ContrastCurve,
        fore: Vec<&'static str>,
        back: Vec<&'static str>,
    },
    Delta {
        delta: f64,
        respectively: bool,
        fore: Vec<&'static str>,
        back: Vec<&'static str>,
        polarity: &'static str,
    },
    Background {
        objects: Vec<&'static str>,
    },
}

fn constraints() -> Vec<Constraint> {
    let limiting_surfaces = vec!["surface_dim", "surface_bright"];
    let contrast =
        |respectively, values, fore: &[&'static str], back: &[&'static str]| Constraint::Contrast {
            respectively,
            values,
            fore: fore.to_vec(),
            back: back.to_vec(),
        };
    vec![
        // Contrast constraints, as defined in the spec.
        //
        // If "respectively" is set to true, the constraint is tested against
        // every pair of corresponding foreground and background; otherwise,
        // the constraint is tested against every possible pair of foreground
        // and background.
        //
        // Surface contrast constraints.
        contrast(
            false,
            ContrastCurve::new(4.5, 7.0, 11.0, 21.0),
            &["on_surface"],
            &limiting_surfaces,
        ),
        contrast(
            false,
            ContrastCurve::new(3.0, 4.5, 7.0, 11.0),
            &["on_surface_variant"],
            &limiting_surfaces,
        ),
        contrast(
            false,
            ContrastCurve::new(3.0, 4.5, 7.0, 7.0),
            &["primary", "secondary", "tertiary", "error"],
            &limiting_surfaces,
        ),
        contrast(
            false,
            ContrastCurve::new(1.5, 3.0, 4.5, 7.0),
            &["outline"],
            &limiting_surfaces,
        ),
        contrast(
            false,
            ContrastCurve::new(0.0, 0.0, 3.0, 4.5),
            &[
                "primary_container",
                "primary_fixed",
                "primary_fixed_dim",
                "secondary_container",
                "secondary_fixed",
                "secondary_fixed_dim",
                "tertiary_container",
                "tertiary_fixed",
                "tertiary_fixed_dim",
                "error_container",
                "outline_variant",
            ],
            &limiting_surfaces,
        ),
        contrast(
            false,
            ContrastCurve::new(4.5, 7.0, 11.0, 21.0),
            &["inverse_on_surface"],
            &["inverse_surface"],
        ),
        contrast(
            false,
            ContrastCurve::new(3.0, 4.5, 7.0, 7.0),
            &["inverse_primary"],
            &["inverse_surface"],
        ),
        // Accent contrast constraints.
        contrast(
            true,
            ContrastCurve::new(4.5, 7.0, 11.0, 21.0),
            &["on_primary", "on_secondary", "on_tertiary", "on_error"],
            &["primary", "secondary", "tertiary", "error"],
        ),
        contrast(
            true,
            ContrastCurve::new(3.0, 4.5, 7.0, 11.0),
            &[
                "on_primary_container",
                "on_secondary_container",
                "on_tertiary_container",
                "on_error_container",
            ],
            &[
                "primary_container",
                "secondary_container",
                "tertiary_container",
                "error_container",
            ],
        ),
        contrast(
            false,
            ContrastCurve::new(4.5, 7.0, 11.0, 21.0),
            &["on_primary_fixed"],
            &["primary_fixed", "primary_fixed_dim"],
        ),
        contrast(
            false,
            ContrastCurve::new(4.5, 7.0, 11.0, 21.0),
            &["on_secondary_fixed"],
            &["secondary_fixed", "secondary_fixed_dim"],
        ),
        contrast(
            false,
            ContrastCurve::new(4.5, 7.0, 11.0, 21.0),
            &["on_tertiary_fixed"],
            &["tertiary_fixed", "tertiary_fixed_dim"],
        ),
        contrast(
            false,
            ContrastCurve::new(3.0, 4.5, 7.0, 11.0),
            &["on_primary_fixed_variant"],
            &["primary_fixed", "primary_fixed_dim"],
        ),
        contrast(
            false,
            ContrastCurve::new(3.0, 4.5, 7.0, 11.0),
            &["on_secondary_fixed_variant"],
            &["secondary_fixed", "secondary_fixed_dim"],
        ),
        contrast(
            false,
            ContrastCurve::new(3.0, 4.5, 7.0, 11.0),
            &["on_tertiary_fixed_variant"],
            &["tertiary_fixed", "tertiary_fixed_dim"],
        ),
        // Delta constraints.
        Constraint::Delta {
            delta: 10.0,
            respectively: true,
            fore: vec!["primary", "secondary", "tertiary", "error"],
            back: vec![
                "primary_container",
                "secondary_container",
                "tertiary_container",
                "error_container",
            ],
            polarity: "farther",
        },
        Constraint::Delta {
            delta: 10.0,
            respectively: true,
            fore: vec![
                "primary_fixed_dim",
                "secondary_fixed_dim",
                "tertiary_fixed_dim",
            ],
            back: vec!["primary_fixed", "secondary_fixed", "tertiary_fixed"],
            polarity: "darker",
        },
        // Background constraints.
        Constraint::Background {
            objects: vec![
                "background",
                "error",
                "error_container",
                "primary",
                "primary_container",
                "primary_fixed",
                "primary_fixed_dim",
                "secondary",
                "secondary_container",
                "secondary_fixed",
                "secondary_fixed_dim",
                "surface",
                "surface_bright",
                "surface_container",
                "surface_container_high",
                "surface_container_highest",
                "surface_container_low",
                "surface_container_lowest",
                "surface_dim",
                "surface_tint",
                "surface_variant",
                "tertiary",
                "tertiary_container",
                "tertiary_fixed",
                "tertiary_fixed_dim",
            ],
        },
    ]
}

#[test]
fn dynamic_color_constraint_conformance_test() {
    // Tone delta pair:
    // [A, B, delta, "lighter"] = A is lighter than B by delta
    // [A, B, delta, "darker"] = A is darker than B by delta
    // [A, B, delta, "farther"] = A is farther (from + surfaces) than B by delta
    //                          = [A, B, delta, "darker"] in light
    //                          = [A, B, delta, "lighter"] in dark
    // [A, B, delta, "nearer"] = A is nearer (to + surfaces) than B by delta
    //                         = [A, B, delta, "lighter"] in light
    //                         = [A, B, delta, "darker"] in dark
    let color_by_name = color_by_name();
    let constraints = constraints();
    let mut failures = Vec::new();

    for scheme in schemes() {
        let resolved_colors: HashMap<&str, u32> = color_by_name
            .iter()
            .map(|(name, color)| (name.as_str(), color.get_argb(&scheme)))
            .collect();

        for cstr in &constraints {
            match cstr {
                Constraint::Contrast {
                    respectively,
                    values,
                    fore,
                    back,
                } => {
                    let contrast_tolerance = 0.05;
                    let min_requirement = get_min_requirement(values, scheme.contrast_level);
                    for (fore, back) in get_pairs(*respectively, fore, back) {
                        let ftone = lstar_from_argb(resolved_colors[fore]);
                        let btone = lstar_from_argb(resolved_colors[back]);
                        let contrast = ratio_of_tones(ftone, btone);

                        // It's failing only if: a minimum requirement of 4.5
                        // or lower is not reached; a minimum requirement of
                        // >4.5 is not reached, while some colors are not
                        // black or white yet.
                        let failing = if min_requirement <= 4.5 {
                            contrast < min_requirement - contrast_tolerance
                        } else {
                            ftone != 0.0
                                && btone != 0.0
                                && ftone != 100.0
                                && btone != 100.0
                                && contrast < min_requirement - contrast_tolerance
                        };

                        if contrast < min_requirement - contrast_tolerance && min_requirement <= 4.5
                        {
                            // Real fail.
                            failures.push(format!(
                                "Contrast {fore} {ftone:.2} {back} {btone:.2} {contrast:.2} {min_requirement}"
                            ));
                        }
                        if failing && min_requirement > 4.5 {
                            failures.push(format!(
                                "Contrast(stretch-goal) {fore} {ftone:.2} {back} {btone:.2} {contrast:.2} {min_requirement}"
                            ));
                        }
                    }
                }
                Constraint::Delta {
                    delta,
                    respectively,
                    fore,
                    back,
                    polarity,
                } => {
                    // Verifies that the two colors satisfy the required tone
                    // delta constraint.
                    assert!(matches!(
                        *polarity,
                        "nearer" | "farther" | "lighter" | "darker"
                    ));
                    for (fore, back) in get_pairs(*respectively, fore, back) {
                        let ftone = lstar_from_argb(resolved_colors[fore]);
                        let btone = lstar_from_argb(resolved_colors[back]);

                        let is_lighter = *polarity == "lighter"
                            || (*polarity == "nearer" && !scheme.is_dark)
                            || (*polarity == "farther" && scheme.is_dark);

                        let observed_delta = if is_lighter {
                            ftone - btone
                        } else {
                            btone - ftone
                        };

                        if observed_delta < delta - 0.5 {
                            // Failing.
                            failures.push(format!(
                                "Delta {fore} {ftone:.2} {back} {btone:.2} {observed_delta:.2} {delta}"
                            ));
                        }
                    }
                }
                Constraint::Background { objects } => {
                    // Verifies that none of the background tones are in the
                    // "awkward zone" from 50 to 60.
                    for bg in objects {
                        let bgtone = lstar_from_argb(resolved_colors[bg]);
                        if (50.5..59.5).contains(&bgtone) {
                            failures.push(format!("Background {bg} {bgtone:.2}"));
                        }
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

fn tonal_spot_red(is_dark: bool) -> DynamicScheme {
    scheme::tonal_spot(
        Hct::from_int(0xffff0000),
        is_dark,
        0.0,
        SpecVersion::Spec2021,
        Platform::Phone,
    )
}

fn monochrome_red(is_dark: bool) -> DynamicScheme {
    scheme::monochrome(
        Hct::from_int(0xffff0000),
        is_dark,
        0.0,
        SpecVersion::Spec2021,
        Platform::Phone,
    )
}

fn tone_of(role: Role, scheme: &DynamicScheme) -> f64 {
    role_color(role).get_hct(scheme).tone()
}

#[test]
fn fixed_colors_in_non_monochrome_schemes() {
    let scheme = tonal_spot_red(true);
    let expected = [
        (Role::PrimaryFixed, 90.0),
        (Role::PrimaryFixedDim, 80.0),
        (Role::OnPrimaryFixed, 10.0),
        (Role::OnPrimaryFixedVariant, 30.0),
        (Role::SecondaryFixed, 90.0),
        (Role::SecondaryFixedDim, 80.0),
        (Role::OnSecondaryFixed, 10.0),
        (Role::OnSecondaryFixedVariant, 30.0),
        (Role::TertiaryFixed, 90.0),
        (Role::TertiaryFixedDim, 80.0),
        (Role::OnTertiaryFixed, 10.0),
        (Role::OnTertiaryFixedVariant, 30.0),
    ];
    for (role, tone) in expected {
        close_to(tone_of(role, &scheme), tone, 0.0);
    }
}

#[test]
fn fixed_argb_colors_in_non_monochrome_schemes() {
    let scheme = tonal_spot_red(true);
    let expected = [
        (Role::PrimaryFixed, 0xffffdad4),
        (Role::PrimaryFixedDim, 0xffffb4a8),
        (Role::OnPrimaryFixed, 0xff3a0905),
        (Role::OnPrimaryFixedVariant, 0xff73342a),
        (Role::SecondaryFixed, 0xffffdad4),
        (Role::SecondaryFixedDim, 0xffe7bdb6),
        (Role::OnSecondaryFixed, 0xff2c1512),
        (Role::OnSecondaryFixedVariant, 0xff5d3f3b),
        (Role::TertiaryFixed, 0xfffbdfa6),
        (Role::TertiaryFixedDim, 0xffdec48c),
        (Role::OnTertiaryFixed, 0xff251a00),
        (Role::OnTertiaryFixedVariant, 0xff564419),
    ];
    for (role, argb) in expected {
        assert_eq!(scheme.role(role), Some(argb), "{}", role.name());
    }
}

fn monochrome_fixed_expectations() -> [(Role, f64); 12] {
    [
        (Role::PrimaryFixed, 40.0),
        (Role::PrimaryFixedDim, 30.0),
        (Role::OnPrimaryFixed, 100.0),
        (Role::OnPrimaryFixedVariant, 90.0),
        (Role::SecondaryFixed, 80.0),
        (Role::SecondaryFixedDim, 70.0),
        (Role::OnSecondaryFixed, 10.0),
        (Role::OnSecondaryFixedVariant, 25.0),
        (Role::TertiaryFixed, 40.0),
        (Role::TertiaryFixedDim, 30.0),
        (Role::OnTertiaryFixed, 100.0),
        (Role::OnTertiaryFixedVariant, 90.0),
    ]
}

#[test]
fn fixed_colors_in_light_monochrome_schemes() {
    let scheme = monochrome_red(false);
    for (role, tone) in monochrome_fixed_expectations() {
        close_to(tone_of(role, &scheme), tone, 0.0);
    }
}

#[test]
fn fixed_colors_in_dark_monochrome_schemes() {
    let scheme = monochrome_red(true);
    for (role, tone) in monochrome_fixed_expectations() {
        close_to(tone_of(role, &scheme), tone, 0.0);
    }
}

fn argb_of(role: Role, scheme: &DynamicScheme) -> u32 {
    role_color(role).get_argb(scheme)
}

#[test]
fn values_are_correct() {
    // dart/test/dynamic_color_test.dart.
    let scheme_of = |variant: fn(Hct, bool, f64, SpecVersion, Platform) -> DynamicScheme,
                     seed: u32,
                     is_dark: bool,
                     contrast_level: f64| {
        variant(
            Hct::from_int(seed),
            is_dark,
            contrast_level,
            SpecVersion::Spec2021,
            Platform::Phone,
        )
    };
    assert_eq!(
        argb_of(
            Role::OnPrimaryContainer,
            &scheme_of(scheme::fidelity, 0xffff0000, false, 0.5)
        ),
        0xffffffff
    );
    assert_eq!(
        argb_of(
            Role::OnSecondaryContainer,
            &scheme_of(scheme::content, 0xff0000ff, false, 0.5)
        ),
        0xffffffff
    );
    assert_eq!(
        argb_of(
            Role::OnTertiaryContainer,
            &scheme_of(scheme::content, 0xffffff00, true, -0.5)
        ),
        0xff959b1a
    );
    assert_eq!(
        argb_of(
            Role::InverseSurface,
            &scheme_of(scheme::content, 0xff0000ff, false, 0.0)
        ),
        0xff2f2f3b
    );
    assert_eq!(
        argb_of(
            Role::InversePrimary,
            &scheme_of(scheme::content, 0xffff0000, false, -0.5)
        ),
        0xffff422f
    );
    assert_eq!(
        argb_of(
            Role::OutlineVariant,
            &scheme_of(scheme::content, 0xffffff00, true, 0.0)
        ),
        0xff484831
    );
}

#[test]
fn monochrome_dark_theme_monochrome_spec() {
    // cpp/scheme/scheme_monochrome_test.cc.
    let scheme = scheme::monochrome(
        Hct::from_int(0xff0000ff),
        true,
        0.0,
        SpecVersion::Spec2021,
        Platform::Phone,
    );
    let expected = [
        (Role::Primary, 100.0),
        (Role::OnPrimary, 10.0),
        (Role::PrimaryContainer, 85.0),
        (Role::OnPrimaryContainer, 0.0),
        (Role::Secondary, 80.0),
        (Role::OnSecondary, 10.0),
        (Role::SecondaryContainer, 30.0),
        (Role::OnSecondaryContainer, 90.0),
        (Role::Tertiary, 90.0),
        (Role::OnTertiary, 10.0),
        (Role::TertiaryContainer, 60.0),
        (Role::OnTertiaryContainer, 0.0),
    ];
    for (role, tone) in expected {
        assert!(
            (tone_of(role, &scheme) - tone).abs() <= 1.0,
            "{}",
            role.name()
        );
    }
}

#[test]
fn monochrome_light_theme_monochrome_spec() {
    let scheme = scheme::monochrome(
        Hct::from_int(0xff0000ff),
        false,
        0.0,
        SpecVersion::Spec2021,
        Platform::Phone,
    );
    let expected = [
        (Role::Primary, 0.0),
        (Role::OnPrimary, 90.0),
        (Role::PrimaryContainer, 25.0),
        (Role::OnPrimaryContainer, 100.0),
        (Role::Secondary, 40.0),
        (Role::OnSecondary, 100.0),
        (Role::SecondaryContainer, 85.0),
        (Role::OnSecondaryContainer, 10.0),
        (Role::Tertiary, 25.0),
        (Role::OnTertiary, 90.0),
        (Role::TertiaryContainer, 49.0),
        (Role::OnTertiaryContainer, 100.0),
    ];
    for (role, tone) in expected {
        assert!(
            (tone_of(role, &scheme) - tone).abs() <= 1.0,
            "{}",
            role.name()
        );
    }
}
