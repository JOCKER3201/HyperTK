//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/dynamiccolor/color_spec_2021.ts and the 2021 palette
//!   delegate of typescript/dynamiccolor/dynamic_scheme.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.
//!
//! PORT: upstream's methods are functions taking `this`, the spec instance
//! the closures call back into (see `helpers.rs`).
//!
//! PORT: the light tone of the four `on_*_container` roles of the tonal
//! schemes follows `DynamicScheme::on_container_tones`: tone 30 (MCU 0.4.0,
//! the default) or tone 10 ([`OnContainerTones::Original2021`]). The local
//! MCU tree has no history; tone 10 is written from the published
//! behaviour of MCU's 2021 spec before its 2024 update (Material 3's
//! baseline scheme, and what matugen still produces), not from upstream
//! code.

use super::helpers::{Sp, cc, dc, tdp};
use super::{DynamicColor, DynamicScheme, OnContainerTones, Platform, TonePolarity, Variant};
use crate::dislike::fix_if_disliked;
use crate::hct::Hct;
use crate::palettes::TonalPalette;
use crate::temperature::TemperatureCache;
use crate::utils::math::sanitize_degrees_double;

fn is_fidelity(scheme: &DynamicScheme) -> bool {
    scheme.variant == Variant::Fidelity || scheme.variant == Variant::Content
}

fn is_monochrome(scheme: &DynamicScheme) -> bool {
    scheme.variant == Variant::Monochrome
}

/// The light-mode tone of the `on_*_container` roles of the tonal schemes
/// (neither fidelity-like nor monochrome): 30 in MCU 0.4.0, 10 in the 2021
/// spec before its 2024 update (see the module documentation).
fn light_on_container_tone(scheme: &DynamicScheme) -> f64 {
    match scheme.on_container_tones {
        OnContainerTones::Mcu => 30.0,
        OnContainerTones::Original2021 => 10.0,
    }
}

/// Upstream `findDesiredChromaByTone` of `color_spec_2021.ts`.
fn find_desired_chroma_by_tone(hue: f64, chroma: f64, tone: f64, by_decreasing_tone: bool) -> f64 {
    let mut answer = tone;

    let mut closest_to_chroma = Hct::from(hue, chroma, tone);
    if closest_to_chroma.chroma() < chroma {
        let mut chroma_peak = closest_to_chroma.chroma();
        while closest_to_chroma.chroma() < chroma {
            answer += if by_decreasing_tone { -1.0 } else { 1.0 };
            let potential_solution = Hct::from(hue, chroma, answer);
            if chroma_peak > potential_solution.chroma() {
                break;
            }
            if (potential_solution.chroma() - chroma).abs() < 0.4 {
                break;
            }

            let potential_delta = (potential_solution.chroma() - chroma).abs();
            let current_delta = (closest_to_chroma.chroma() - chroma).abs();
            if potential_delta < current_delta {
                closest_to_chroma = potential_solution;
            }
            chroma_peak = chroma_peak.max(potential_solution.chroma());
        }
    }

    answer
}

// Main palettes.

pub(super) fn primary_palette_key_color(_this: Sp) -> DynamicColor {
    dc("primary_palette_key_color", |s| s.primary_palette)
        .tone(|s| s.primary_palette.key_color.tone())
        .build()
}

pub(super) fn secondary_palette_key_color(_this: Sp) -> DynamicColor {
    dc("secondary_palette_key_color", |s| s.secondary_palette)
        .tone(|s| s.secondary_palette.key_color.tone())
        .build()
}

pub(super) fn tertiary_palette_key_color(_this: Sp) -> DynamicColor {
    dc("tertiary_palette_key_color", |s| s.tertiary_palette)
        .tone(|s| s.tertiary_palette.key_color.tone())
        .build()
}

pub(super) fn neutral_palette_key_color(_this: Sp) -> DynamicColor {
    dc("neutral_palette_key_color", |s| s.neutral_palette)
        .tone(|s| s.neutral_palette.key_color.tone())
        .build()
}

pub(super) fn neutral_variant_palette_key_color(_this: Sp) -> DynamicColor {
    dc("neutral_variant_palette_key_color", |s| {
        s.neutral_variant_palette
    })
    .tone(|s| s.neutral_variant_palette.key_color.tone())
    .build()
}

pub(super) fn error_palette_key_color(_this: Sp) -> DynamicColor {
    dc("error_palette_key_color", |s| s.error_palette)
        .tone(|s| s.error_palette.key_color.tone())
        .build()
}

// Surfaces [S].

pub(super) fn background(_this: Sp) -> DynamicColor {
    dc("background", |s| s.neutral_palette)
        .tone(|s| if s.is_dark { 6.0 } else { 98.0 })
        .marked_background()
        .build()
}

pub(super) fn on_background(this: Sp) -> DynamicColor {
    dc("on_background", |s| s.neutral_palette)
        .tone(|s| if s.is_dark { 90.0 } else { 10.0 })
        .background(move |_| this.background())
        .contrast_curve(|_| cc(3.0, 3.0, 4.5, 7.0))
        .build()
}

pub(super) fn surface(_this: Sp) -> DynamicColor {
    dc("surface", |s| s.neutral_palette)
        .tone(|s| if s.is_dark { 6.0 } else { 98.0 })
        .marked_background()
        .build()
}

pub(super) fn surface_dim(_this: Sp) -> DynamicColor {
    dc("surface_dim", |s| s.neutral_palette)
        .tone(|s| {
            if s.is_dark {
                6.0
            } else {
                cc(87.0, 87.0, 80.0, 75.0).get(s.contrast_level)
            }
        })
        .marked_background()
        .build()
}

pub(super) fn surface_bright(_this: Sp) -> DynamicColor {
    dc("surface_bright", |s| s.neutral_palette)
        .tone(|s| {
            if s.is_dark {
                cc(24.0, 24.0, 29.0, 34.0).get(s.contrast_level)
            } else {
                98.0
            }
        })
        .marked_background()
        .build()
}

pub(super) fn surface_container_lowest(_this: Sp) -> DynamicColor {
    dc("surface_container_lowest", |s| s.neutral_palette)
        .tone(|s| {
            if s.is_dark {
                cc(4.0, 4.0, 2.0, 0.0).get(s.contrast_level)
            } else {
                100.0
            }
        })
        .marked_background()
        .build()
}

pub(super) fn surface_container_low(_this: Sp) -> DynamicColor {
    dc("surface_container_low", |s| s.neutral_palette)
        .tone(|s| {
            if s.is_dark {
                cc(10.0, 10.0, 11.0, 12.0).get(s.contrast_level)
            } else {
                cc(96.0, 96.0, 96.0, 95.0).get(s.contrast_level)
            }
        })
        .marked_background()
        .build()
}

pub(super) fn surface_container(_this: Sp) -> DynamicColor {
    dc("surface_container", |s| s.neutral_palette)
        .tone(|s| {
            if s.is_dark {
                cc(12.0, 12.0, 16.0, 20.0).get(s.contrast_level)
            } else {
                cc(94.0, 94.0, 92.0, 90.0).get(s.contrast_level)
            }
        })
        .marked_background()
        .build()
}

pub(super) fn surface_container_high(_this: Sp) -> DynamicColor {
    dc("surface_container_high", |s| s.neutral_palette)
        .tone(|s| {
            if s.is_dark {
                cc(17.0, 17.0, 21.0, 25.0).get(s.contrast_level)
            } else {
                cc(92.0, 92.0, 88.0, 85.0).get(s.contrast_level)
            }
        })
        .marked_background()
        .build()
}

pub(super) fn surface_container_highest(_this: Sp) -> DynamicColor {
    dc("surface_container_highest", |s| s.neutral_palette)
        .tone(|s| {
            if s.is_dark {
                cc(22.0, 22.0, 26.0, 30.0).get(s.contrast_level)
            } else {
                cc(90.0, 90.0, 84.0, 80.0).get(s.contrast_level)
            }
        })
        .marked_background()
        .build()
}

pub(super) fn on_surface(this: Sp) -> DynamicColor {
    dc("on_surface", |s| s.neutral_palette)
        .tone(|s| if s.is_dark { 90.0 } else { 10.0 })
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| cc(4.5, 7.0, 11.0, 21.0))
        .build()
}

pub(super) fn surface_variant(_this: Sp) -> DynamicColor {
    dc("surface_variant", |s| s.neutral_variant_palette)
        .tone(|s| if s.is_dark { 30.0 } else { 90.0 })
        .marked_background()
        .build()
}

pub(super) fn on_surface_variant(this: Sp) -> DynamicColor {
    dc("on_surface_variant", |s| s.neutral_variant_palette)
        .tone(|s| if s.is_dark { 80.0 } else { 30.0 })
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| cc(3.0, 4.5, 7.0, 11.0))
        .build()
}

pub(super) fn inverse_surface(_this: Sp) -> DynamicColor {
    dc("inverse_surface", |s| s.neutral_palette)
        .tone(|s| if s.is_dark { 90.0 } else { 20.0 })
        .marked_background()
        .build()
}

pub(super) fn inverse_on_surface(this: Sp) -> DynamicColor {
    dc("inverse_on_surface", |s| s.neutral_palette)
        .tone(|s| if s.is_dark { 20.0 } else { 95.0 })
        .background(move |_| this.inverse_surface())
        .contrast_curve(|_| cc(4.5, 7.0, 11.0, 21.0))
        .build()
}

pub(super) fn outline(this: Sp) -> DynamicColor {
    dc("outline", |s| s.neutral_variant_palette)
        .tone(|s| if s.is_dark { 60.0 } else { 50.0 })
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| cc(1.5, 3.0, 4.5, 7.0))
        .build()
}

pub(super) fn outline_variant(this: Sp) -> DynamicColor {
    dc("outline_variant", |s| s.neutral_variant_palette)
        .tone(|s| if s.is_dark { 30.0 } else { 80.0 })
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| cc(1.0, 1.0, 3.0, 4.5))
        .build()
}

pub(super) fn shadow(_this: Sp) -> DynamicColor {
    dc("shadow", |s| s.neutral_palette).tone(|_| 0.0).build()
}

pub(super) fn scrim(_this: Sp) -> DynamicColor {
    dc("scrim", |s| s.neutral_palette).tone(|_| 0.0).build()
}

pub(super) fn surface_tint(_this: Sp) -> DynamicColor {
    dc("surface_tint", |s| s.primary_palette)
        .tone(|s| if s.is_dark { 80.0 } else { 40.0 })
        .marked_background()
        .build()
}

// Primary [P].

pub(super) fn primary(this: Sp) -> DynamicColor {
    dc("primary", |s| s.primary_palette)
        .tone(|s| {
            if is_monochrome(s) {
                return if s.is_dark { 100.0 } else { 0.0 };
            }
            if s.is_dark { 80.0 } else { 40.0 }
        })
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| cc(3.0, 4.5, 7.0, 7.0))
        .tone_delta_pair(move |_| {
            tdp(
                this.primary_container(),
                this.primary(),
                10.0,
                TonePolarity::Nearer,
                false,
                None,
            )
        })
        .build()
}

pub(super) fn on_primary(this: Sp) -> DynamicColor {
    dc("on_primary", |s| s.primary_palette)
        .tone(|s| {
            if is_monochrome(s) {
                return if s.is_dark { 10.0 } else { 90.0 };
            }
            if s.is_dark { 20.0 } else { 100.0 }
        })
        .background(move |_| this.primary())
        .contrast_curve(|_| cc(4.5, 7.0, 11.0, 21.0))
        .build()
}

pub(super) fn primary_container(this: Sp) -> DynamicColor {
    dc("primary_container", |s| s.primary_palette)
        .tone(|s| {
            if is_fidelity(s) {
                return s.source_color_hct.tone();
            }
            if is_monochrome(s) {
                return if s.is_dark { 85.0 } else { 25.0 };
            }
            if s.is_dark { 30.0 } else { 90.0 }
        })
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| cc(1.0, 1.0, 3.0, 4.5))
        .tone_delta_pair(move |_| {
            tdp(
                this.primary_container(),
                this.primary(),
                10.0,
                TonePolarity::Nearer,
                false,
                None,
            )
        })
        .build()
}

pub(super) fn on_primary_container(this: Sp) -> DynamicColor {
    dc("on_primary_container", |s| s.primary_palette)
        .tone(move |s| {
            if is_fidelity(s) {
                return DynamicColor::foreground_tone((this.primary_container().tone)(s), 4.5);
            }
            if is_monochrome(s) {
                return if s.is_dark { 0.0 } else { 100.0 };
            }
            if s.is_dark {
                90.0
            } else {
                light_on_container_tone(s)
            }
        })
        .background(move |_| this.primary_container())
        .contrast_curve(|_| cc(3.0, 4.5, 7.0, 11.0))
        .build()
}

pub(super) fn inverse_primary(this: Sp) -> DynamicColor {
    dc("inverse_primary", |s| s.primary_palette)
        .tone(|s| if s.is_dark { 40.0 } else { 80.0 })
        .background(move |_| this.inverse_surface())
        .contrast_curve(|_| cc(3.0, 4.5, 7.0, 7.0))
        .build()
}

// Secondary [Q].

pub(super) fn secondary(this: Sp) -> DynamicColor {
    dc("secondary", |s| s.secondary_palette)
        .tone(|s| if s.is_dark { 80.0 } else { 40.0 })
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| cc(3.0, 4.5, 7.0, 7.0))
        .tone_delta_pair(move |_| {
            tdp(
                this.secondary_container(),
                this.secondary(),
                10.0,
                TonePolarity::Nearer,
                false,
                None,
            )
        })
        .build()
}

pub(super) fn on_secondary(this: Sp) -> DynamicColor {
    dc("on_secondary", |s| s.secondary_palette)
        .tone(|s| {
            if is_monochrome(s) {
                if s.is_dark { 10.0 } else { 100.0 }
            } else if s.is_dark {
                20.0
            } else {
                100.0
            }
        })
        .background(move |_| this.secondary())
        .contrast_curve(|_| cc(4.5, 7.0, 11.0, 21.0))
        .build()
}

pub(super) fn secondary_container(this: Sp) -> DynamicColor {
    dc("secondary_container", |s| s.secondary_palette)
        .tone(|s| {
            let initial_tone = if s.is_dark { 30.0 } else { 90.0 };
            if is_monochrome(s) {
                return if s.is_dark { 30.0 } else { 85.0 };
            }
            if !is_fidelity(s) {
                return initial_tone;
            }
            find_desired_chroma_by_tone(
                s.secondary_palette.hue,
                s.secondary_palette.chroma,
                initial_tone,
                !s.is_dark,
            )
        })
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| cc(1.0, 1.0, 3.0, 4.5))
        .tone_delta_pair(move |_| {
            tdp(
                this.secondary_container(),
                this.secondary(),
                10.0,
                TonePolarity::Nearer,
                false,
                None,
            )
        })
        .build()
}

pub(super) fn on_secondary_container(this: Sp) -> DynamicColor {
    dc("on_secondary_container", |s| s.secondary_palette)
        .tone(move |s| {
            if is_monochrome(s) {
                return if s.is_dark { 90.0 } else { 10.0 };
            }
            if !is_fidelity(s) {
                return if s.is_dark {
                    90.0
                } else {
                    light_on_container_tone(s)
                };
            }
            DynamicColor::foreground_tone((this.secondary_container().tone)(s), 4.5)
        })
        .background(move |_| this.secondary_container())
        .contrast_curve(|_| cc(3.0, 4.5, 7.0, 11.0))
        .build()
}

// Tertiary [T].

pub(super) fn tertiary(this: Sp) -> DynamicColor {
    dc("tertiary", |s| s.tertiary_palette)
        .tone(|s| {
            if is_monochrome(s) {
                return if s.is_dark { 90.0 } else { 25.0 };
            }
            if s.is_dark { 80.0 } else { 40.0 }
        })
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| cc(3.0, 4.5, 7.0, 7.0))
        .tone_delta_pair(move |_| {
            tdp(
                this.tertiary_container(),
                this.tertiary(),
                10.0,
                TonePolarity::Nearer,
                false,
                None,
            )
        })
        .build()
}

pub(super) fn on_tertiary(this: Sp) -> DynamicColor {
    dc("on_tertiary", |s| s.tertiary_palette)
        .tone(|s| {
            if is_monochrome(s) {
                return if s.is_dark { 10.0 } else { 90.0 };
            }
            if s.is_dark { 20.0 } else { 100.0 }
        })
        .background(move |_| this.tertiary())
        .contrast_curve(|_| cc(4.5, 7.0, 11.0, 21.0))
        .build()
}

pub(super) fn tertiary_container(this: Sp) -> DynamicColor {
    dc("tertiary_container", |s| s.tertiary_palette)
        .tone(|s| {
            if is_monochrome(s) {
                return if s.is_dark { 60.0 } else { 49.0 };
            }
            if !is_fidelity(s) {
                return if s.is_dark { 30.0 } else { 90.0 };
            }
            let proposed_hct = s.tertiary_palette.get_hct(s.source_color_hct.tone());
            fix_if_disliked(proposed_hct).tone()
        })
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| cc(1.0, 1.0, 3.0, 4.5))
        .tone_delta_pair(move |_| {
            tdp(
                this.tertiary_container(),
                this.tertiary(),
                10.0,
                TonePolarity::Nearer,
                false,
                None,
            )
        })
        .build()
}

pub(super) fn on_tertiary_container(this: Sp) -> DynamicColor {
    dc("on_tertiary_container", |s| s.tertiary_palette)
        .tone(move |s| {
            if is_monochrome(s) {
                return if s.is_dark { 0.0 } else { 100.0 };
            }
            if !is_fidelity(s) {
                return if s.is_dark {
                    90.0
                } else {
                    light_on_container_tone(s)
                };
            }
            DynamicColor::foreground_tone((this.tertiary_container().tone)(s), 4.5)
        })
        .background(move |_| this.tertiary_container())
        .contrast_curve(|_| cc(3.0, 4.5, 7.0, 11.0))
        .build()
}

// Error [E].

pub(super) fn error(this: Sp) -> DynamicColor {
    dc("error", |s| s.error_palette)
        .tone(|s| if s.is_dark { 80.0 } else { 40.0 })
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| cc(3.0, 4.5, 7.0, 7.0))
        .tone_delta_pair(move |_| {
            tdp(
                this.error_container(),
                this.error(),
                10.0,
                TonePolarity::Nearer,
                false,
                None,
            )
        })
        .build()
}

pub(super) fn on_error(this: Sp) -> DynamicColor {
    dc("on_error", |s| s.error_palette)
        .tone(|s| if s.is_dark { 20.0 } else { 100.0 })
        .background(move |_| this.error())
        .contrast_curve(|_| cc(4.5, 7.0, 11.0, 21.0))
        .build()
}

pub(super) fn error_container(this: Sp) -> DynamicColor {
    dc("error_container", |s| s.error_palette)
        .tone(|s| if s.is_dark { 30.0 } else { 90.0 })
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| cc(1.0, 1.0, 3.0, 4.5))
        .tone_delta_pair(move |_| {
            tdp(
                this.error_container(),
                this.error(),
                10.0,
                TonePolarity::Nearer,
                false,
                None,
            )
        })
        .build()
}

pub(super) fn on_error_container(this: Sp) -> DynamicColor {
    dc("on_error_container", |s| s.error_palette)
        .tone(|s| {
            if is_monochrome(s) {
                return if s.is_dark { 90.0 } else { 10.0 };
            }
            if s.is_dark {
                90.0
            } else {
                light_on_container_tone(s)
            }
        })
        .background(move |_| this.error_container())
        .contrast_curve(|_| cc(3.0, 4.5, 7.0, 11.0))
        .build()
}

// Primary fixed [PF].

pub(super) fn primary_fixed(this: Sp) -> DynamicColor {
    dc("primary_fixed", |s| s.primary_palette)
        .tone(|s| if is_monochrome(s) { 40.0 } else { 90.0 })
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| cc(1.0, 1.0, 3.0, 4.5))
        .tone_delta_pair(move |_| {
            tdp(
                this.primary_fixed(),
                this.primary_fixed_dim(),
                10.0,
                TonePolarity::Lighter,
                true,
                None,
            )
        })
        .build()
}

pub(super) fn primary_fixed_dim(this: Sp) -> DynamicColor {
    dc("primary_fixed_dim", |s| s.primary_palette)
        .tone(|s| if is_monochrome(s) { 30.0 } else { 80.0 })
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| cc(1.0, 1.0, 3.0, 4.5))
        .tone_delta_pair(move |_| {
            tdp(
                this.primary_fixed(),
                this.primary_fixed_dim(),
                10.0,
                TonePolarity::Lighter,
                true,
                None,
            )
        })
        .build()
}

pub(super) fn on_primary_fixed(this: Sp) -> DynamicColor {
    dc("on_primary_fixed", |s| s.primary_palette)
        .tone(|s| if is_monochrome(s) { 100.0 } else { 10.0 })
        .background(move |_| this.primary_fixed_dim())
        .second_background(move |_| this.primary_fixed())
        .contrast_curve(|_| cc(4.5, 7.0, 11.0, 21.0))
        .build()
}

pub(super) fn on_primary_fixed_variant(this: Sp) -> DynamicColor {
    dc("on_primary_fixed_variant", |s| s.primary_palette)
        .tone(|s| if is_monochrome(s) { 90.0 } else { 30.0 })
        .background(move |_| this.primary_fixed_dim())
        .second_background(move |_| this.primary_fixed())
        .contrast_curve(|_| cc(3.0, 4.5, 7.0, 11.0))
        .build()
}

// Secondary fixed [QF].

pub(super) fn secondary_fixed(this: Sp) -> DynamicColor {
    dc("secondary_fixed", |s| s.secondary_palette)
        .tone(|s| if is_monochrome(s) { 80.0 } else { 90.0 })
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| cc(1.0, 1.0, 3.0, 4.5))
        .tone_delta_pair(move |_| {
            tdp(
                this.secondary_fixed(),
                this.secondary_fixed_dim(),
                10.0,
                TonePolarity::Lighter,
                true,
                None,
            )
        })
        .build()
}

pub(super) fn secondary_fixed_dim(this: Sp) -> DynamicColor {
    dc("secondary_fixed_dim", |s| s.secondary_palette)
        .tone(|s| if is_monochrome(s) { 70.0 } else { 80.0 })
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| cc(1.0, 1.0, 3.0, 4.5))
        .tone_delta_pair(move |_| {
            tdp(
                this.secondary_fixed(),
                this.secondary_fixed_dim(),
                10.0,
                TonePolarity::Lighter,
                true,
                None,
            )
        })
        .build()
}

pub(super) fn on_secondary_fixed(this: Sp) -> DynamicColor {
    dc("on_secondary_fixed", |s| s.secondary_palette)
        .tone(|_| 10.0)
        .background(move |_| this.secondary_fixed_dim())
        .second_background(move |_| this.secondary_fixed())
        .contrast_curve(|_| cc(4.5, 7.0, 11.0, 21.0))
        .build()
}

pub(super) fn on_secondary_fixed_variant(this: Sp) -> DynamicColor {
    dc("on_secondary_fixed_variant", |s| s.secondary_palette)
        .tone(|s| if is_monochrome(s) { 25.0 } else { 30.0 })
        .background(move |_| this.secondary_fixed_dim())
        .second_background(move |_| this.secondary_fixed())
        .contrast_curve(|_| cc(3.0, 4.5, 7.0, 11.0))
        .build()
}

// Tertiary fixed [TF].

pub(super) fn tertiary_fixed(this: Sp) -> DynamicColor {
    dc("tertiary_fixed", |s| s.tertiary_palette)
        .tone(|s| if is_monochrome(s) { 40.0 } else { 90.0 })
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| cc(1.0, 1.0, 3.0, 4.5))
        .tone_delta_pair(move |_| {
            tdp(
                this.tertiary_fixed(),
                this.tertiary_fixed_dim(),
                10.0,
                TonePolarity::Lighter,
                true,
                None,
            )
        })
        .build()
}

pub(super) fn tertiary_fixed_dim(this: Sp) -> DynamicColor {
    dc("tertiary_fixed_dim", |s| s.tertiary_palette)
        .tone(|s| if is_monochrome(s) { 30.0 } else { 80.0 })
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| cc(1.0, 1.0, 3.0, 4.5))
        .tone_delta_pair(move |_| {
            tdp(
                this.tertiary_fixed(),
                this.tertiary_fixed_dim(),
                10.0,
                TonePolarity::Lighter,
                true,
                None,
            )
        })
        .build()
}

pub(super) fn on_tertiary_fixed(this: Sp) -> DynamicColor {
    dc("on_tertiary_fixed", |s| s.tertiary_palette)
        .tone(|s| if is_monochrome(s) { 100.0 } else { 10.0 })
        .background(move |_| this.tertiary_fixed_dim())
        .second_background(move |_| this.tertiary_fixed())
        .contrast_curve(|_| cc(4.5, 7.0, 11.0, 21.0))
        .build()
}

pub(super) fn on_tertiary_fixed_variant(this: Sp) -> DynamicColor {
    dc("on_tertiary_fixed_variant", |s| s.tertiary_palette)
        .tone(|s| if is_monochrome(s) { 90.0 } else { 30.0 })
        .background(move |_| this.tertiary_fixed_dim())
        .second_background(move |_| this.tertiary_fixed())
        .contrast_curve(|_| cc(3.0, 4.5, 7.0, 11.0))
        .build()
}

// Other.

pub(super) fn highest_surface(this: Sp, s: &DynamicScheme) -> DynamicColor {
    if s.is_dark {
        this.surface_bright()
    } else {
        this.surface_dim()
    }
}

// The 2021 palette delegate (`DynamicSchemePalettesDelegateImpl2021`).

fn unsupported(variant: Variant) -> ! {
    panic!("Unsupported variant: {variant:?}")
}

pub(super) fn get_primary_palette(
    variant: Variant,
    source: &Hct,
    _is_dark: bool,
    _platform: Platform,
    _contrast_level: f64,
) -> TonalPalette {
    match variant {
        Variant::Content | Variant::Fidelity => {
            TonalPalette::from_hue_and_chroma(source.hue(), source.chroma())
        }
        Variant::FruitSalad => {
            TonalPalette::from_hue_and_chroma(sanitize_degrees_double(source.hue() - 50.0), 48.0)
        }
        Variant::Monochrome => TonalPalette::from_hue_and_chroma(source.hue(), 0.0),
        Variant::Neutral => TonalPalette::from_hue_and_chroma(source.hue(), 12.0),
        Variant::Rainbow => TonalPalette::from_hue_and_chroma(source.hue(), 48.0),
        Variant::TonalSpot => TonalPalette::from_hue_and_chroma(source.hue(), 36.0),
        Variant::Expressive => {
            TonalPalette::from_hue_and_chroma(sanitize_degrees_double(source.hue() + 240.0), 40.0)
        }
        Variant::Vibrant => TonalPalette::from_hue_and_chroma(source.hue(), 200.0),
        Variant::Cmf => unsupported(variant),
    }
}

pub(super) fn get_secondary_palette(
    variant: Variant,
    source: &Hct,
    _is_dark: bool,
    _platform: Platform,
    _contrast_level: f64,
) -> TonalPalette {
    match variant {
        Variant::Content | Variant::Fidelity => TonalPalette::from_hue_and_chroma(
            source.hue(),
            (source.chroma() - 32.0).max(source.chroma() * 0.5),
        ),
        Variant::FruitSalad => {
            TonalPalette::from_hue_and_chroma(sanitize_degrees_double(source.hue() - 50.0), 36.0)
        }
        Variant::Monochrome => TonalPalette::from_hue_and_chroma(source.hue(), 0.0),
        Variant::Neutral => TonalPalette::from_hue_and_chroma(source.hue(), 8.0),
        Variant::Rainbow => TonalPalette::from_hue_and_chroma(source.hue(), 16.0),
        Variant::TonalSpot => TonalPalette::from_hue_and_chroma(source.hue(), 16.0),
        Variant::Expressive => TonalPalette::from_hue_and_chroma(
            DynamicScheme::get_rotated_hue(
                source,
                &[0.0, 21.0, 51.0, 121.0, 151.0, 191.0, 271.0, 321.0, 360.0],
                &[45.0, 95.0, 45.0, 20.0, 45.0, 90.0, 45.0, 45.0, 45.0],
            ),
            24.0,
        ),
        Variant::Vibrant => TonalPalette::from_hue_and_chroma(
            DynamicScheme::get_rotated_hue(
                source,
                &[0.0, 41.0, 61.0, 101.0, 131.0, 181.0, 251.0, 301.0, 360.0],
                &[18.0, 15.0, 10.0, 12.0, 15.0, 18.0, 15.0, 12.0, 12.0],
            ),
            24.0,
        ),
        Variant::Cmf => unsupported(variant),
    }
}

pub(super) fn get_tertiary_palette(
    variant: Variant,
    source: &Hct,
    _is_dark: bool,
    _platform: Platform,
    _contrast_level: f64,
) -> TonalPalette {
    match variant {
        Variant::Content => TonalPalette::from_hct(fix_if_disliked(
            TemperatureCache::new(*source).analogous(3, 6)[2],
        )),
        Variant::Fidelity => {
            TonalPalette::from_hct(fix_if_disliked(TemperatureCache::new(*source).complement()))
        }
        Variant::FruitSalad => TonalPalette::from_hue_and_chroma(source.hue(), 36.0),
        Variant::Monochrome => TonalPalette::from_hue_and_chroma(source.hue(), 0.0),
        Variant::Neutral => TonalPalette::from_hue_and_chroma(source.hue(), 16.0),
        Variant::Rainbow | Variant::TonalSpot => {
            TonalPalette::from_hue_and_chroma(sanitize_degrees_double(source.hue() + 60.0), 24.0)
        }
        Variant::Expressive => TonalPalette::from_hue_and_chroma(
            DynamicScheme::get_rotated_hue(
                source,
                &[0.0, 21.0, 51.0, 121.0, 151.0, 191.0, 271.0, 321.0, 360.0],
                &[120.0, 120.0, 20.0, 45.0, 20.0, 15.0, 20.0, 120.0, 120.0],
            ),
            32.0,
        ),
        Variant::Vibrant => TonalPalette::from_hue_and_chroma(
            DynamicScheme::get_rotated_hue(
                source,
                &[0.0, 41.0, 61.0, 101.0, 131.0, 181.0, 251.0, 301.0, 360.0],
                &[35.0, 30.0, 20.0, 25.0, 30.0, 35.0, 30.0, 25.0, 25.0],
            ),
            32.0,
        ),
        Variant::Cmf => unsupported(variant),
    }
}

pub(super) fn get_neutral_palette(
    variant: Variant,
    source: &Hct,
    _is_dark: bool,
    _platform: Platform,
    _contrast_level: f64,
) -> TonalPalette {
    match variant {
        Variant::Content | Variant::Fidelity => {
            TonalPalette::from_hue_and_chroma(source.hue(), source.chroma() / 8.0)
        }
        Variant::FruitSalad => TonalPalette::from_hue_and_chroma(source.hue(), 10.0),
        Variant::Monochrome => TonalPalette::from_hue_and_chroma(source.hue(), 0.0),
        Variant::Neutral => TonalPalette::from_hue_and_chroma(source.hue(), 2.0),
        Variant::Rainbow => TonalPalette::from_hue_and_chroma(source.hue(), 0.0),
        Variant::TonalSpot => TonalPalette::from_hue_and_chroma(source.hue(), 6.0),
        Variant::Expressive => {
            TonalPalette::from_hue_and_chroma(sanitize_degrees_double(source.hue() + 15.0), 8.0)
        }
        Variant::Vibrant => TonalPalette::from_hue_and_chroma(source.hue(), 10.0),
        Variant::Cmf => unsupported(variant),
    }
}

pub(super) fn get_neutral_variant_palette(
    variant: Variant,
    source: &Hct,
    _is_dark: bool,
    _platform: Platform,
    _contrast_level: f64,
) -> TonalPalette {
    match variant {
        Variant::Content | Variant::Fidelity => {
            TonalPalette::from_hue_and_chroma(source.hue(), (source.chroma() / 8.0) + 4.0)
        }
        Variant::FruitSalad => TonalPalette::from_hue_and_chroma(source.hue(), 16.0),
        Variant::Monochrome => TonalPalette::from_hue_and_chroma(source.hue(), 0.0),
        Variant::Neutral => TonalPalette::from_hue_and_chroma(source.hue(), 2.0),
        Variant::Rainbow => TonalPalette::from_hue_and_chroma(source.hue(), 0.0),
        Variant::TonalSpot => TonalPalette::from_hue_and_chroma(source.hue(), 8.0),
        Variant::Expressive => {
            TonalPalette::from_hue_and_chroma(sanitize_degrees_double(source.hue() + 15.0), 12.0)
        }
        Variant::Vibrant => TonalPalette::from_hue_and_chroma(source.hue(), 12.0),
        Variant::Cmf => unsupported(variant),
    }
}

pub(super) fn get_error_palette(
    _variant: Variant,
    _source: &Hct,
    _is_dark: bool,
    _platform: Platform,
    _contrast_level: f64,
) -> Option<TonalPalette> {
    None
}
