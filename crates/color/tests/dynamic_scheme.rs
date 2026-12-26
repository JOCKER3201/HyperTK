//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/scheme/dynamic_scheme_test.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.
//!
//! The legacy `Scheme` and `SchemeAndroid` of `scheme_test.ts` are not
//! ported (`docs/api/hypertk-color.md`), so its four tests are skipped:
//! `android scheme` / `blue light scheme`, `blue dark scheme`,
//! `3rd party light scheme`, `3rd party dark scheme`. Their accent colours
//! are tones of `CorePalette`, which `core_palette_accents_of_scheme_android`
//! below checks with the same expected values.
//!
//! The tests after those are of this port: the 2025 and 2026 specs have no
//! expected values upstream, so they check the properties upstream's own
//! parametric tests check (contrast of text-surface pairs, no background in
//! the 50-59 awkward zone), the spec fallbacks and the override chain.

mod common;

use common::{assert_color, close_to};
use hypertk_color::contrast::ratio_of_tones;
use hypertk_color::dynamiccolor::{
    ColorSpec, DynamicColor, SchemeFn, color_spec, extend_spec_version,
};
use hypertk_color::palettes::CorePalette;
use hypertk_color::utils::color::lstar_from_argb;
use hypertk_color::{
    DynamicScheme, DynamicSchemeOptions, Hct, MaterialDynamicColors, Platform, Role, SpecVersion,
    Variant, scheme,
};

#[test]
fn dynamic_scheme_0_length_input() {
    let hue = DynamicScheme::get_rotated_hue(&Hct::from(43.0, 16.0, 16.0), &[], &[]);
    close_to(hue, 43.0, 0.4);
}

#[test]
fn dynamic_scheme_1_length_input_no_rotation() {
    let hue = DynamicScheme::get_rotated_hue(&Hct::from(43.0, 16.0, 16.0), &[0.0], &[0.0]);
    close_to(hue, 43.0, 0.4);
}

#[test]
fn dynamic_scheme_input_length_mismatch_asserts() {
    let hue = DynamicScheme::get_rotated_hue(&Hct::from(43.0, 16.0, 16.0), &[0.0], &[0.0, 1.0]);
    close_to(hue, 43.0, 0.4);
}

#[test]
fn dynamic_scheme_on_boundary_rotation_correct() {
    let hue = DynamicScheme::get_rotated_hue(
        &Hct::from(43.0, 16.0, 16.0),
        &[0.0, 42.0, 360.0],
        &[0.0, 15.0, 0.0],
    );
    close_to(hue, 43.0 + 15.0, 0.4);
}

#[test]
fn dynamic_scheme_rotation_result_larger_than_360_degrees_wraps() {
    let hue = DynamicScheme::get_rotated_hue(
        &Hct::from(43.0, 16.0, 16.0),
        &[0.0, 42.0, 360.0],
        &[0.0, 480.0, 0.0],
    );
    close_to(hue, 163.0, 0.4);
}

#[test]
fn core_palette_accents_of_scheme_android() {
    // `SchemeAndroid.light/dark(argb).colorAccentPrimary` is tone 90 of the
    // core palette's `a1`, `colorAccentSecondary` of `a2`, `colorAccentTertiary`
    // of `a3`; the values are those of `scheme_test.ts`.
    let blue = CorePalette::of(0xff0000ff);
    assert_color(blue.a1.tone(90.0), 0xffe0e0ff);
    let third_party = CorePalette::of(0xff6750a4);
    assert_color(third_party.a1.tone(90.0), 0xffe9ddff);
    assert_color(third_party.a2.tone(90.0), 0xffe8def8);
    assert_color(third_party.a3.tone(90.0), 0xffffd9e3);
}

fn scheme_with(
    variant: Variant,
    seed: u32,
    is_dark: bool,
    contrast_level: f64,
    spec_version: SpecVersion,
    platform: Platform,
) -> DynamicScheme {
    scheme::from_variant(
        variant,
        vec![Hct::from_int(seed)],
        is_dark,
        contrast_level,
        spec_version,
        platform,
    )
}

#[test]
fn spec_version_falls_back_like_upstream() {
    let cases = [
        // (variant, platform, requested, effective)
        (
            Variant::TonalSpot,
            Platform::Phone,
            SpecVersion::Spec2026,
            SpecVersion::Spec2025,
        ),
        (
            Variant::Neutral,
            Platform::Phone,
            SpecVersion::Spec2025,
            SpecVersion::Spec2025,
        ),
        (
            Variant::Vibrant,
            Platform::Watch,
            SpecVersion::Spec2026,
            SpecVersion::Spec2025,
        ),
        (
            Variant::Expressive,
            Platform::Phone,
            SpecVersion::Spec2021,
            SpecVersion::Spec2021,
        ),
        (
            Variant::Content,
            Platform::Phone,
            SpecVersion::Spec2025,
            SpecVersion::Spec2021,
        ),
        (
            Variant::Content,
            Platform::Watch,
            SpecVersion::Spec2025,
            SpecVersion::Spec2025,
        ),
        (
            Variant::Fidelity,
            Platform::Phone,
            SpecVersion::Spec2026,
            SpecVersion::Spec2021,
        ),
        (
            Variant::Monochrome,
            Platform::Watch,
            SpecVersion::Spec2025,
            SpecVersion::Spec2021,
        ),
        (
            Variant::Rainbow,
            Platform::Phone,
            SpecVersion::Spec2025,
            SpecVersion::Spec2021,
        ),
        (
            Variant::FruitSalad,
            Platform::Phone,
            SpecVersion::Spec2026,
            SpecVersion::Spec2021,
        ),
        (
            Variant::Cmf,
            Platform::Phone,
            SpecVersion::Spec2026,
            SpecVersion::Spec2026,
        ),
    ];
    for (variant, platform, requested, effective) in cases {
        let scheme = scheme_with(variant, 0xff6750a4, false, 0.0, requested, platform);
        assert_eq!(
            scheme.spec_version, effective,
            "{variant:?} {platform:?} {requested:?}"
        );
    }
}

#[test]
#[should_panic(expected = "SchemeCmf can only be used with spec version 2026")]
fn cmf_needs_the_2026_spec() {
    scheme_with(
        Variant::Cmf,
        0xff6750a4,
        false,
        0.0,
        SpecVersion::Spec2021,
        Platform::Phone,
    );
}

#[test]
#[should_panic(expected = "source_color_hcts cannot be empty")]
fn empty_source_colors_are_a_bug_of_the_caller() {
    let mut options =
        DynamicSchemeOptions::new(Hct::from_int(0xff6750a4), Variant::TonalSpot, false, 0.0);
    options.source_color_hcts.clear();
    DynamicScheme::new(options);
}

#[test]
fn dim_roles_exist_from_the_2025_spec_on() {
    let old = scheme_with(
        Variant::TonalSpot,
        0xff6750a4,
        false,
        0.0,
        SpecVersion::Spec2021,
        Platform::Phone,
    );
    let new = scheme_with(
        Variant::TonalSpot,
        0xff6750a4,
        false,
        0.0,
        SpecVersion::Spec2025,
        Platform::Phone,
    );
    for role in [
        Role::PrimaryDim,
        Role::SecondaryDim,
        Role::TertiaryDim,
        Role::ErrorDim,
    ] {
        assert_eq!(old.role(role), None, "{}", role.name());
        assert!(new.role(role).is_some(), "{}", role.name());
    }
    assert!(old.role(Role::Primary).is_some());
}

#[test]
fn all_colors_has_the_roles_upstream_lists() {
    let all = MaterialDynamicColors::new().all_colors();
    assert_eq!(all.len(), 49);
    let names: Vec<&str> = all.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names[0], "background");
    assert_eq!(names[17], "primary_dim");
    assert_eq!(names[48], "on_error_container");
    assert!(!names.contains(&"shadow"));
    assert!(!names.contains(&"surface_tint"));
}

#[test]
fn every_role_of_every_spec_has_its_own_name() {
    for version in [
        SpecVersion::Spec2021,
        SpecVersion::Spec2025,
        SpecVersion::Spec2026,
    ] {
        let spec = color_spec(version);
        for role in Role::ALL {
            if let Some(color) = spec.role(role) {
                assert_eq!(color.name, role.name(), "{version:?}");
            } else {
                assert!(
                    matches!(
                        role,
                        Role::PrimaryDim | Role::SecondaryDim | Role::TertiaryDim | Role::ErrorDim
                    ) && version == SpecVersion::Spec2021
                );
            }
        }
    }
}

#[test]
fn extension_selects_by_the_scheme_spec_version() {
    // A colour of the 2026 spec evaluated on a 2021 scheme gives the 2021
    // result (the `extendSpecVersion` wrapping).
    let scheme_2021 = scheme_with(
        Variant::TonalSpot,
        0xff6750a4,
        false,
        0.0,
        SpecVersion::Spec2021,
        Platform::Phone,
    );
    for role in Role::ALL {
        let Some(from_2021) = color_spec(SpecVersion::Spec2021).role(role) else {
            continue;
        };
        let from_2026 = color_spec(SpecVersion::Spec2026).role(role).unwrap();
        assert_eq!(
            from_2026.get_argb(&scheme_2021),
            from_2021.get_argb(&scheme_2021),
            "{}",
            role.name()
        );
    }
}

#[test]
fn extend_spec_version_picks_the_extension_from_its_version() {
    let scheme_2021 = scheme_with(
        Variant::TonalSpot,
        0xff6750a4,
        false,
        0.0,
        SpecVersion::Spec2021,
        Platform::Phone,
    );
    let scheme_2025 = scheme_with(
        Variant::TonalSpot,
        0xff6750a4,
        false,
        0.0,
        SpecVersion::Spec2025,
        Platform::Phone,
    );
    let make = |tone: f64| -> DynamicColor {
        let tone: SchemeFn<f64> = std::sync::Arc::new(move |_| tone);
        DynamicColor::from_palette(hypertk_color::dynamiccolor::FromPaletteOptions {
            name: Some("x".to_string()),
            palette: Some(std::sync::Arc::new(|s: &DynamicScheme| s.primary_palette)),
            tone: Some(tone),
            ..Default::default()
        })
    };
    let color = extend_spec_version(make(20.0), SpecVersion::Spec2025, make(80.0));
    close_to(color.get_hct(&scheme_2021).tone(), 20.0, 0.0);
    close_to(color.get_hct(&scheme_2025).tone(), 80.0, 0.0);
}

#[test]
#[should_panic(expected = "different name")]
fn extend_spec_version_rejects_another_name() {
    let make = |name: &str| {
        DynamicColor::from_palette(hypertk_color::dynamiccolor::FromPaletteOptions {
            name: Some(name.to_string()),
            palette: Some(std::sync::Arc::new(|s: &DynamicScheme| s.primary_palette)),
            ..Default::default()
        })
    };
    extend_spec_version(make("a"), SpecVersion::Spec2025, make("b"));
}

fn contrast_failures(scheme: &DynamicScheme, spec: &dyn ColorSpec, failures: &mut Vec<String>) {
    let pairs = [
        (Role::OnPrimary, Role::Primary),
        (Role::OnPrimaryContainer, Role::PrimaryContainer),
        (Role::OnSecondary, Role::Secondary),
        (Role::OnSecondaryContainer, Role::SecondaryContainer),
        (Role::OnTertiary, Role::Tertiary),
        (Role::OnTertiaryContainer, Role::TertiaryContainer),
        (Role::OnError, Role::Error),
        (Role::OnErrorContainer, Role::ErrorContainer),
        (Role::OnBackground, Role::Background),
        (Role::OnSurfaceVariant, Role::SurfaceBright),
        (Role::OnSurfaceVariant, Role::SurfaceDim),
    ];
    for (fg, bg) in pairs {
        let fg_tone = spec.role(fg).unwrap().get_hct(scheme).tone();
        let bg_tone = spec.role(bg).unwrap().get_hct(scheme).tone();
        let contrast = ratio_of_tones(fg_tone, bg_tone);
        // Upstream's thresholds: 4.5, or 3.0 when contrast is reduced.
        let minimum = if scheme.contrast_level >= 0.0 {
            4.5
        } else {
            3.0
        };
        if contrast < minimum {
            failures.push(format!(
                "{:?} {:?} {:?} dark={} level={}: {} on {} is {contrast}, needed {minimum}",
                scheme.variant,
                scheme.platform,
                scheme.spec_version,
                scheme.is_dark,
                scheme.contrast_level,
                fg.name(),
                bg.name()
            ));
        }
    }
}

#[test]
fn spec_2025_schemes_respect_contrast_and_avoid_the_awkward_zone() {
    let variants = [
        Variant::Neutral,
        Variant::TonalSpot,
        Variant::Expressive,
        Variant::Vibrant,
    ];
    let mut failures = Vec::new();
    for seed in [0xffff0000, 0xffffff00, 0xff00ff00, 0xff0000ff, 0xff6750a4] {
        for variant in variants {
            for platform in [Platform::Phone, Platform::Watch] {
                for level in [-1.0, -0.5, 0.0, 0.5, 1.0] {
                    for is_dark in [false, true] {
                        let scheme = scheme_with(
                            variant,
                            seed,
                            is_dark,
                            level,
                            SpecVersion::Spec2025,
                            platform,
                        );
                        assert_eq!(scheme.spec_version, SpecVersion::Spec2025);
                        let spec = color_spec(SpecVersion::Spec2025);
                        contrast_failures(&scheme, spec, &mut failures);
                        if platform == Platform::Phone {
                            for role in [
                                Role::Background,
                                Role::Surface,
                                Role::SurfaceDim,
                                Role::SurfaceBright,
                                Role::SurfaceContainer,
                                Role::Primary,
                                Role::PrimaryContainer,
                                Role::Secondary,
                                Role::Tertiary,
                                Role::Error,
                            ] {
                                let tone = lstar_from_argb(scheme.role(role).unwrap());
                                if (50.5..59.5).contains(&tone) {
                                    failures.push(format!(
                                        "{variant:?} {} is in the awkward zone: {tone}",
                                        role.name()
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn spec_2026_cmf_schemes_respect_contrast() {
    let mut failures = Vec::new();
    for seed in [0xffff0000, 0xffffff00, 0xff00ff00, 0xff0000ff, 0xff6750a4] {
        for level in [-1.0, -0.5, 0.0, 0.5, 1.0] {
            for is_dark in [false, true] {
                let scheme = scheme_with(
                    Variant::Cmf,
                    seed,
                    is_dark,
                    level,
                    SpecVersion::Spec2026,
                    Platform::Phone,
                );
                assert_eq!(scheme.spec_version, SpecVersion::Spec2026);
                contrast_failures(&scheme, color_spec(SpecVersion::Spec2026), &mut failures);
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn cmf_uses_the_second_source_colour_for_the_tertiary_palette() {
    let first = Hct::from_int(0xff6750a4);
    let second = Hct::from_int(0xff00ff00);
    let one = scheme::from_variant(
        Variant::Cmf,
        vec![first],
        false,
        0.0,
        SpecVersion::Spec2026,
        Platform::Phone,
    );
    let two = scheme::from_variant(
        Variant::Cmf,
        vec![first, second],
        false,
        0.0,
        SpecVersion::Spec2026,
        Platform::Phone,
    );
    close_to(one.tertiary_palette.hue, first.hue(), 6.0);
    close_to(one.tertiary_palette.chroma, first.chroma() * 0.75, 6.0);
    close_to(two.tertiary_palette.hue, second.hue(), 6.0);
    close_to(two.tertiary_palette.chroma, second.chroma(), 6.0);
    assert_eq!(two.source_color_hcts.len(), 2);
    assert_eq!(two.source_color_argb, first.to_int());
}

#[test]
fn error_palette_defaults_to_hue_25_chroma_84_in_the_2021_spec() {
    let scheme = scheme_with(
        Variant::TonalSpot,
        0xff6750a4,
        false,
        0.0,
        SpecVersion::Spec2021,
        Platform::Phone,
    );
    close_to(scheme.error_palette.hue, 25.0, 6.0);
    close_to(scheme.error_palette.chroma, 84.0, 6.0);
}

#[test]
fn variant_names_round_trip() {
    for variant in Variant::ALL {
        assert_eq!(Variant::from_name(variant.name()), Some(variant));
        assert_eq!(
            Variant::from_name(&format!("scheme-{}", variant.name())),
            Some(variant)
        );
    }
    assert_eq!(Variant::from_name("tonal-spot"), Some(Variant::TonalSpot));
    assert_eq!(Variant::from_name("nope"), None);
}

#[test]
fn role_names_round_trip() {
    for role in Role::ALL {
        assert_eq!(Role::from_name(role.name()), Some(role));
        assert_eq!(Role::from_name(&role.camel_name()), Some(role));
    }
    assert_eq!(Role::PrimaryContainer.camel_name(), "primaryContainer");
    assert_eq!(Role::OnSurfaceVariant.camel_name(), "onSurfaceVariant");
    assert_eq!(
        Role::PrimaryPaletteKeyColor.camel_name(),
        "primaryPaletteKeyColor"
    );
}
