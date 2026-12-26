//! HyperTK, no upstream counterpart: tests of `hypertk_color::theme`.
//!
//! `role_table` of the baseline seed against Material 3's baseline scheme
//! (tonal spot of `#6750A4`, as the QML shell's `Core/js/baseline.js` lists
//! it: `[dark, light]` per role, as matugen produced it); the AOSP
//! `WallpaperColors.calculateOptimalSize` formula by hand. Of the 49 roles
//! of the baseline, 45 roles match in both modes and the dark values of all
//! match; the light values of the four `on*Container` roles differ because
//! MCU 0.4.0's 2021 spec uses tone 30 where the baseline has tone 10. With
//! `OnContainerTones::Original2021` (the 2021 spec before its 2024 update)
//! all 49 roles match in both modes.

use hypertk_color::theme::{
    MAX_BITMAP_SIZE, MAX_WALLPAPER_EXTRACTION_AREA, extraction_size, role_table, role_table_with,
    scheme_for, scheme_for_with, source_colors_from_rgba,
};
use hypertk_color::utils::color::lstar_from_argb;
use hypertk_color::utils::string::argb_from_hex;
use hypertk_color::{OnContainerTones, Role, ScoreOptions, SpecVersion, Variant};

/// The baseline roles: `(camel case name, dark, light)`.
const BASELINE: [(&str, &str, &str); 49] = [
    ("background", "#141218", "#fdf7ff"),
    ("error", "#ffb4ab", "#ba1a1a"),
    ("errorContainer", "#93000a", "#ffdad6"),
    ("inverseOnSurface", "#322f35", "#f5eff7"),
    ("inversePrimary", "#65558f", "#cfbdfe"),
    ("inverseSurface", "#e6e0e9", "#322f35"),
    ("onBackground", "#e6e0e9", "#1d1b20"),
    ("onError", "#690005", "#ffffff"),
    ("onErrorContainer", "#ffdad6", "#410002"),
    ("onPrimary", "#36275d", "#ffffff"),
    ("onPrimaryContainer", "#e9ddff", "#201047"),
    ("onPrimaryFixed", "#201047", "#201047"),
    ("onPrimaryFixedVariant", "#4d3d75", "#4d3d75"),
    ("onSecondary", "#332d41", "#ffffff"),
    ("onSecondaryContainer", "#e8def8", "#1e192b"),
    ("onSecondaryFixed", "#1e192b", "#1e192b"),
    ("onSecondaryFixedVariant", "#4a4458", "#4a4458"),
    ("onSurface", "#e6e0e9", "#1d1b20"),
    ("onSurfaceVariant", "#cac4cf", "#49454e"),
    ("onTertiary", "#4a2532", "#ffffff"),
    ("onTertiaryContainer", "#ffd9e3", "#31101d"),
    ("onTertiaryFixed", "#31101d", "#31101d"),
    ("onTertiaryFixedVariant", "#633b48", "#633b48"),
    ("outline", "#948f99", "#7a757f"),
    ("outlineVariant", "#49454e", "#cac4cf"),
    ("primary", "#cfbdfe", "#65558f"),
    ("primaryContainer", "#4d3d75", "#e9ddff"),
    ("primaryFixed", "#e9ddff", "#e9ddff"),
    ("primaryFixedDim", "#cfbdfe", "#cfbdfe"),
    ("scrim", "#000000", "#000000"),
    ("secondary", "#cbc2db", "#625b71"),
    ("secondaryContainer", "#4a4458", "#e8def8"),
    ("secondaryFixed", "#e8def8", "#e8def8"),
    ("secondaryFixedDim", "#cbc2db", "#cbc2db"),
    ("shadow", "#000000", "#000000"),
    ("surface", "#141218", "#fdf7ff"),
    ("surfaceBright", "#3b383e", "#fdf7ff"),
    ("surfaceContainer", "#211f24", "#f2ecf4"),
    ("surfaceContainerHigh", "#2b292f", "#ece6ee"),
    ("surfaceContainerHighest", "#36343a", "#e6e0e9"),
    ("surfaceContainerLow", "#1d1b20", "#f8f2fa"),
    ("surfaceContainerLowest", "#0f0d13", "#ffffff"),
    ("surfaceDim", "#141218", "#ded8e0"),
    ("surfaceTint", "#cfbdfe", "#65558f"),
    ("surfaceVariant", "#49454e", "#e7e0eb"),
    ("tertiary", "#efb8c8", "#7e5260"),
    ("tertiaryContainer", "#633b48", "#ffd9e3"),
    ("tertiaryFixed", "#ffd9e3", "#ffd9e3"),
    ("tertiaryFixedDim", "#efb8c8", "#efb8c8"),
];

/// The light values of these roles are tone 10 of their palette in the
/// baseline (the Material 3 values matugen produced) and tone 30 in MCU's
/// 2021 spec (`color_spec_2021.ts`, version 0.4.0: `s.isDark ? 90 : 30`).
const MCU_LIGHT_TONE_30: [&str; 4] = [
    "onErrorContainer",
    "onPrimaryContainer",
    "onSecondaryContainer",
    "onTertiaryContainer",
];

#[test]
fn role_table_of_the_baseline_seed_is_material_baseline() {
    let table = role_table(0xff6750a4, Variant::TonalSpot, 0.0, SpecVersion::Spec2021);
    let mut mismatches = Vec::new();
    for (name, dark, light) in BASELINE {
        let role = Role::from_name(name).unwrap_or_else(|| panic!("no role {name}"));
        let colors = table
            .iter()
            .find(|colors| colors.role == role)
            .unwrap_or_else(|| panic!("{name} is missing from the table"));
        if Some(colors.dark) != argb_from_hex(dark) {
            mismatches.push(format!("{name} dark: {:08x} != {dark}", colors.dark));
        }
        if MCU_LIGHT_TONE_30.contains(&name) {
            // Known difference of the light value: see `MCU_LIGHT_TONE_30`.
            let baseline_tone = lstar_from_argb(argb_from_hex(light).unwrap());
            let mcu_tone = lstar_from_argb(colors.light);
            if (baseline_tone - 10.0).abs() > 1.0 || (mcu_tone - 30.0).abs() > 1.0 {
                mismatches.push(format!(
                    "{name} light: tones {baseline_tone} (baseline) and {mcu_tone} (MCU)"
                ));
            }
        } else if Some(colors.light) != argb_from_hex(light) {
            mismatches.push(format!("{name} light: {:08x} != {light}", colors.light));
        }
    }
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}

/// With the 2021 spec's original light `on*Container` tones, the baseline
/// seed gives the baseline exactly: all 49 roles, dark and light.
#[test]
fn role_table_with_the_original_2021_tones_is_the_baseline() {
    let table = role_table_with(
        0xff6750a4,
        Variant::TonalSpot,
        0.0,
        SpecVersion::Spec2021,
        OnContainerTones::Original2021,
    );
    let mut mismatches = Vec::new();
    for (name, dark, light) in BASELINE {
        let role = Role::from_name(name).unwrap_or_else(|| panic!("no role {name}"));
        let colors = table
            .iter()
            .find(|colors| colors.role == role)
            .unwrap_or_else(|| panic!("{name} is missing from the table"));
        if Some(colors.dark) != argb_from_hex(dark) {
            mismatches.push(format!("{name} dark: {:08x} != {dark}", colors.dark));
        }
        if Some(colors.light) != argb_from_hex(light) {
            mismatches.push(format!("{name} light: {:08x} != {light}", colors.light));
        }
    }
    assert!(mismatches.is_empty(), "{mismatches:#?}");
    // The default is MCU 0.4.0's.
    assert_eq!(
        role_table(0xff6750a4, Variant::TonalSpot, 0.0, SpecVersion::Spec2021),
        role_table_with(
            0xff6750a4,
            Variant::TonalSpot,
            0.0,
            SpecVersion::Spec2021,
            OnContainerTones::Mcu,
        )
    );
}

/// The option changes only the light tones of the four roles in the tonal
/// schemes of the 2021 spec: the fidelity-like schemes derive the tone of
/// the primary, secondary and tertiary roles from the container and
/// monochrome has its own tones in both versions, dark mode is untouched,
/// and the 2025 spec does not read it.
#[test]
fn the_original_2021_tones_change_only_the_tonal_light_on_containers() {
    let changed = [
        Role::OnPrimaryContainer,
        Role::OnSecondaryContainer,
        Role::OnTertiaryContainer,
        Role::OnErrorContainer,
    ];
    let seed = 0xff6750a4;
    for variant in Variant::ALL {
        if variant == Variant::Cmf {
            continue;
        }
        for spec in [SpecVersion::Spec2021, SpecVersion::Spec2025] {
            for contrast in [-1.0, 0.0, 0.5, 1.0] {
                let mcu = role_table(seed, variant, contrast, spec);
                let original = role_table_with(
                    seed,
                    variant,
                    contrast,
                    spec,
                    OnContainerTones::Original2021,
                );
                let effective_2021 = scheme_for(seed, variant, false, contrast, spec).spec_version
                    == SpecVersion::Spec2021;
                // `on_error_container` has no fidelity branch: only
                // monochrome keeps its own tone there.
                let tonal_for = |role: Role| match role {
                    Role::OnErrorContainer => variant != Variant::Monochrome,
                    _ => !matches!(
                        variant,
                        Variant::Fidelity | Variant::Content | Variant::Monochrome
                    ),
                };
                for (a, b) in mcu.iter().zip(&original) {
                    assert_eq!(a.role, b.role);
                    assert_eq!(
                        a.dark, b.dark,
                        "{variant:?} {spec:?} {contrast} {:?}",
                        a.role
                    );
                    if !(effective_2021 && tonal_for(a.role) && changed.contains(&a.role)) {
                        assert_eq!(
                            a.light, b.light,
                            "{variant:?} {spec:?} {contrast} {:?}",
                            a.role
                        );
                    }
                }
                if effective_2021 && contrast == 0.0 {
                    let light = scheme_for_with(
                        seed,
                        variant,
                        false,
                        contrast,
                        spec,
                        OnContainerTones::Original2021,
                    );
                    for role in changed.into_iter().filter(|role| tonal_for(*role)) {
                        let tone = lstar_from_argb(light.role(role).unwrap());
                        assert!((tone - 10.0).abs() < 0.5, "{variant:?} {role:?}: {tone}");
                    }
                }
            }
        }
    }
}

#[test]
fn role_table_follows_role_order_and_the_spec() {
    let table_2021 = role_table(0xff6750a4, Variant::TonalSpot, 0.0, SpecVersion::Spec2021);
    let roles: Vec<Role> = table_2021.iter().map(|colors| colors.role).collect();
    let expected: Vec<Role> = Role::ALL
        .into_iter()
        .filter(|role| {
            !matches!(
                role,
                Role::PrimaryDim | Role::SecondaryDim | Role::TertiaryDim | Role::ErrorDim
            )
        })
        .collect();
    assert_eq!(roles, expected);

    // The 2025 spec adds the dim roles.
    let table_2025 = role_table(0xff6750a4, Variant::TonalSpot, 0.0, SpecVersion::Spec2025);
    assert_eq!(table_2025.len(), Role::ALL.len());
    assert!(
        table_2025
            .iter()
            .any(|colors| colors.role == Role::PrimaryDim)
    );
}

#[test]
fn scheme_for_matches_role_table() {
    let dark = scheme_for(
        0xff6750a4,
        Variant::Vibrant,
        true,
        0.5,
        SpecVersion::Spec2021,
    );
    let light = scheme_for(
        0xff6750a4,
        Variant::Vibrant,
        false,
        0.5,
        SpecVersion::Spec2021,
    );
    for colors in role_table(0xff6750a4, Variant::Vibrant, 0.5, SpecVersion::Spec2021) {
        assert_eq!(dark.role(colors.role), Some(colors.dark));
        assert_eq!(light.role(colors.role), Some(colors.light));
    }
}

#[test]
fn role_table_of_every_variant_works() {
    for variant in Variant::ALL {
        for spec in [
            SpecVersion::Spec2021,
            SpecVersion::Spec2025,
            SpecVersion::Spec2026,
        ] {
            let table = role_table(0xff3a7bd5, variant, 0.0, spec);
            assert!(!table.is_empty(), "{variant:?} {spec:?}");
        }
    }
}

#[test]
fn extraction_size_is_the_aosp_formula() {
    assert_eq!(MAX_BITMAP_SIZE, 112);
    assert_eq!(MAX_WALLPAPER_EXTRACTION_AREA, 12544);
    // Not larger than the area: unchanged.
    assert_eq!(extraction_size(100, 100), (100, 100));
    assert_eq!(extraction_size(112, 112), (112, 112));
    assert_eq!(extraction_size(1, 1), (1, 1));
    // scale = sqrt(12544 / 1000000) = 0.112 exactly: 1000 -> 112.
    assert_eq!(extraction_size(1000, 1000), (112, 112));
    // 1920 x 1080: scale = sqrt(12544 / 2073600) = 0.0777777..., so 149.33
    // and 84.0 (1080 * 0.07777777777777778 = 84.00000000000001): truncated.
    assert_eq!(extraction_size(1920, 1080), (149, 84));
    // Very wide or tall images: the short side would become 0 and is 1.
    // scale = sqrt(12544 / 100000) = 0.35417..., 100000 * scale = 35417.7.
    assert_eq!(extraction_size(100000, 1), (35417, 1));
    assert_eq!(extraction_size(7, 100000), (1, 13386));
}

fn rgba_of(color: u32, count: usize) -> Vec<u8> {
    let (r, g, b) = ((color >> 16) as u8, (color >> 8) as u8, color as u8);
    let mut bytes = Vec::new();
    for _ in 0..count {
        bytes.extend_from_slice(&[r, g, b, 255]);
    }
    bytes
}

#[test]
fn source_colors_come_from_the_most_chromatic_opaque_pixels() {
    let mut rgba = rgba_of(0xff0000ff, 40);
    rgba.extend(rgba_of(0xff808080, 100));
    // Transparent pixels are skipped, whatever their colour.
    for _ in 0..500 {
        rgba.extend_from_slice(&[0, 255, 0, 10]);
    }
    let colors = source_colors_from_rgba(&rgba, ScoreOptions::default());
    assert_eq!(colors[0], 0xff0000ff);
    assert!(!colors.contains(&0xff00ff00));
}

#[test]
fn source_colors_fall_back_to_the_default_blue() {
    // No opaque pixel at all.
    let colors = source_colors_from_rgba(&[1, 2, 3, 0, 4, 5, 6, 7], ScoreOptions::default());
    assert_eq!(colors, vec![0xff4285f4]);
    // Grey only: no chroma.
    let colors = source_colors_from_rgba(&rgba_of(0xff808080, 50), ScoreOptions::default());
    assert_eq!(colors, vec![0xff4285f4]);
    let options = ScoreOptions {
        fallback_color_argb: 0xff112233,
        ..ScoreOptions::default()
    };
    assert_eq!(source_colors_from_rgba(&[], options), vec![0xff112233]);
}
