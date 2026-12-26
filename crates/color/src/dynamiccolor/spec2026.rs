//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/dynamiccolor/color_spec_2026.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.
//!
//! PORT: upstream's methods are functions taking `this`, the spec instance
//! the closures call back into (see `helpers.rs`); `super.x()` is the
//! function of `spec2025`. Upstream has no palette delegate of its own for
//! 2026 (its `DynamicScheme` uses the 2021 one, which rejects the only
//! variant that keeps this spec); the 2026 palettes here are the 2025 ones.

use super::helpers::{Sp, curve, dc, t_max_c, t_min_c, tdp, tone_max_chroma, tone_min_chroma};
use super::{
    DeltaConstraint, DynamicColor, DynamicScheme, Platform, SpecVersion, TonePolarity, Variant,
    extend_spec_version, spec2025,
};
use crate::hct::Hct;
use crate::palettes::TonalPalette;
use crate::utils::math::clamp_double;

const V2026: SpecVersion = SpecVersion::Spec2026;

fn is_cmf(s: &DynamicScheme) -> bool {
    s.variant == Variant::Cmf
}

/// `Object.assign({}, s, {isDark: false, contrastLevel: 0})`.
fn fixed_scheme(s: &DynamicScheme) -> DynamicScheme {
    let mut scheme = s.clone();
    scheme.is_dark = false;
    scheme.contrast_level = 0.0;
    scheme
}

/// The first of the extra source colours, else the source colour.
fn secondary_source(s: &DynamicScheme) -> Hct {
    s.source_color_hcts
        .get(1)
        .copied()
        .unwrap_or(s.source_color_hct)
}

pub(super) fn surface(this: Sp) -> DynamicColor {
    let color2026 = dc("surface", |s| s.neutral_palette)
        .tone(|s| {
            if is_cmf(s) {
                if s.is_dark { 4.0 } else { 98.0 }
            } else {
                // Undefined use case.
                0.0
            }
        })
        .marked_background()
        .build();
    extend_spec_version(spec2025::surface(this), V2026, color2026)
}

pub(super) fn surface_dim(this: Sp) -> DynamicColor {
    let color2026 = dc("surface_dim", |s| s.neutral_palette)
        .tone(|s| {
            if is_cmf(s) {
                if s.is_dark { 4.0 } else { 87.0 }
            } else {
                0.0
            }
        })
        .chroma_multiplier(|s| {
            if is_cmf(s) {
                if s.is_dark { 1.0 } else { 1.7 }
            } else {
                0.0
            }
        })
        .marked_background()
        .build();
    extend_spec_version(spec2025::surface_dim(this), V2026, color2026)
}

pub(super) fn surface_bright(this: Sp) -> DynamicColor {
    let color2026 = dc("surface_bright", |s| s.neutral_palette)
        .tone(|s| {
            if is_cmf(s) {
                if s.is_dark { 18.0 } else { 98.0 }
            } else {
                0.0
            }
        })
        .chroma_multiplier(|s| {
            if is_cmf(s) {
                if s.is_dark { 1.7 } else { 1.0 }
            } else {
                0.0
            }
        })
        .marked_background()
        .build();
    extend_spec_version(spec2025::surface_bright(this), V2026, color2026)
}

pub(super) fn surface_container_lowest(this: Sp) -> DynamicColor {
    let color2026 = dc("surface_container_lowest", |s| s.neutral_palette)
        .tone(|s| {
            if is_cmf(s) {
                if s.is_dark { 0.0 } else { 100.0 }
            } else {
                0.0
            }
        })
        .marked_background()
        .build();
    extend_spec_version(spec2025::surface_container_lowest(this), V2026, color2026)
}

pub(super) fn surface_container_low(this: Sp) -> DynamicColor {
    let color2026 = dc("surface_container_low", |s| s.neutral_palette)
        .tone(|s| {
            if is_cmf(s) {
                if s.is_dark { 6.0 } else { 96.0 }
            } else {
                0.0
            }
        })
        .chroma_multiplier(|s| if is_cmf(s) { 1.25 } else { 0.0 })
        .marked_background()
        .build();
    extend_spec_version(spec2025::surface_container_low(this), V2026, color2026)
}

pub(super) fn surface_container(this: Sp) -> DynamicColor {
    let color2026 = dc("surface_container", |s| s.neutral_palette)
        .tone(|s| {
            if is_cmf(s) {
                if s.is_dark { 9.0 } else { 94.0 }
            } else {
                0.0
            }
        })
        .chroma_multiplier(|s| if is_cmf(s) { 1.4 } else { 0.0 })
        .marked_background()
        .build();
    extend_spec_version(spec2025::surface_container(this), V2026, color2026)
}

pub(super) fn surface_container_high(this: Sp) -> DynamicColor {
    let color2026 = dc("surface_container_high", |s| s.neutral_palette)
        .tone(|s| {
            if is_cmf(s) {
                if s.is_dark { 12.0 } else { 92.0 }
            } else {
                0.0
            }
        })
        .chroma_multiplier(|s| if is_cmf(s) { 1.5 } else { 0.0 })
        .marked_background()
        .build();
    extend_spec_version(spec2025::surface_container_high(this), V2026, color2026)
}

pub(super) fn surface_container_highest(this: Sp) -> DynamicColor {
    let color2026 = dc("surface_container_highest", |s| s.neutral_palette)
        .tone(|s| {
            if is_cmf(s) {
                if s.is_dark { 15.0 } else { 90.0 }
            } else {
                0.0
            }
        })
        .chroma_multiplier(|s| if is_cmf(s) { 1.7 } else { 0.0 })
        .marked_background()
        .build();
    extend_spec_version(spec2025::surface_container_highest(this), V2026, color2026)
}

pub(super) fn on_surface(this: Sp) -> DynamicColor {
    let color2026 = dc("on_surface", |s| s.neutral_palette)
        .chroma_multiplier(|s| if is_cmf(s) { 1.7 } else { 0.0 })
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|s| if s.is_dark { curve(11.0) } else { curve(9.0) })
        .build();
    extend_spec_version(spec2025::on_surface(this), V2026, color2026)
}

pub(super) fn on_surface_variant(this: Sp) -> DynamicColor {
    let color2026 = dc("on_surface_variant", |s| s.neutral_palette)
        .chroma_multiplier(|s| if is_cmf(s) { 1.7 } else { 0.0 })
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|s| if s.is_dark { curve(6.0) } else { curve(4.5) })
        .build();
    extend_spec_version(spec2025::on_surface_variant(this), V2026, color2026)
}

pub(super) fn outline(this: Sp) -> DynamicColor {
    let color2026 = dc("outline", |s| s.neutral_palette)
        .chroma_multiplier(|s| if is_cmf(s) { 1.7 } else { 0.0 })
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| curve(3.0))
        .build();
    extend_spec_version(spec2025::outline(this), V2026, color2026)
}

pub(super) fn outline_variant(this: Sp) -> DynamicColor {
    let color2026 = dc("outline_variant", |s| s.neutral_palette)
        .chroma_multiplier(|s| if is_cmf(s) { 1.7 } else { 0.0 })
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| curve(1.5))
        .build();
    extend_spec_version(spec2025::outline_variant(this), V2026, color2026)
}

pub(super) fn inverse_surface(this: Sp) -> DynamicColor {
    let color2026 = dc("inverse_surface", |s| s.neutral_palette)
        .tone(|s| if s.is_dark { 98.0 } else { 4.0 })
        .chroma_multiplier(|s| if is_cmf(s) { 1.7 } else { 0.0 })
        .marked_background()
        .build();
    extend_spec_version(spec2025::inverse_surface(this), V2026, color2026)
}

pub(super) fn inverse_on_surface(this: Sp) -> DynamicColor {
    let color2026 = dc("inverse_on_surface", |s| s.neutral_palette)
        .background(move |_| this.inverse_surface())
        .contrast_curve(|_| curve(7.0))
        .build();
    extend_spec_version(spec2025::inverse_on_surface(this), V2026, color2026)
}

pub(super) fn primary(this: Sp) -> DynamicColor {
    let color2026 = dc("primary", |s| s.primary_palette)
        .tone(|s| {
            if s.source_color_hct.chroma() <= 12.0 {
                if s.is_dark { 80.0 } else { 40.0 }
            } else {
                s.source_color_hct.tone()
            }
        })
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| curve(4.5))
        .tone_delta_pair_opt(move |s| {
            if s.platform == Platform::Phone {
                Some(tdp(
                    this.primary_container(),
                    this.primary(),
                    5.0,
                    TonePolarity::RelativeLighter,
                    true,
                    Some(DeltaConstraint::Farther),
                ))
            } else {
                None
            }
        })
        .build();
    extend_spec_version(spec2025::primary(this), V2026, color2026)
}

pub(super) fn on_primary(this: Sp) -> DynamicColor {
    let color2026 = dc("on_primary", |s| s.primary_palette)
        .background(move |_| this.primary())
        .contrast_curve(|_| curve(6.0))
        .build();
    extend_spec_version(spec2025::on_primary(this), V2026, color2026)
}

pub(super) fn primary_container(this: Sp) -> DynamicColor {
    let color2026 = dc("primary_container", |s| s.primary_palette)
        .tone(|s| {
            if !s.is_dark && s.source_color_hct.chroma() <= 12.0 {
                return 90.0;
            }
            if s.source_color_hct.tone() > 55.0 {
                clamp_double(61.0, 90.0, s.source_color_hct.tone())
            } else {
                clamp_double(30.0, 49.0, s.source_color_hct.tone())
            }
        })
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve_opt(|s| {
            if s.contrast_level > 0.0 {
                Some(curve(1.5))
            } else {
                None
            }
        })
        .build();
    extend_spec_version(spec2025::primary_container(this), V2026, color2026)
}

pub(super) fn on_primary_container(this: Sp) -> DynamicColor {
    let color2026 = dc("on_primary_container", |s| s.primary_palette)
        .background(move |_| this.primary_container())
        .contrast_curve(|_| curve(6.0))
        .build();
    extend_spec_version(spec2025::on_primary_container(this), V2026, color2026)
}

pub(super) fn primary_fixed(this: Sp) -> DynamicColor {
    let color2026 = dc("primary_fixed", |s| s.primary_palette)
        .tone(move |s| this.primary_container().get_tone(&fixed_scheme(s)))
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve_opt(|s| {
            if s.contrast_level > 0.0 {
                Some(curve(1.5))
            } else {
                None
            }
        })
        .build();
    extend_spec_version(spec2025::primary_fixed(this), V2026, color2026)
}

pub(super) fn primary_fixed_dim(this: Sp) -> DynamicColor {
    let color2026 = dc("primary_fixed_dim", |s| s.primary_palette)
        .tone(move |s| this.primary_fixed().get_tone(s))
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .tone_delta_pair(move |_| {
            tdp(
                this.primary_fixed_dim(),
                this.primary_fixed(),
                5.0,
                TonePolarity::Darker,
                true,
                Some(DeltaConstraint::Exact),
            )
        })
        .contrast_curve_opt(|s| {
            if s.contrast_level > 0.0 {
                Some(curve(1.5))
            } else {
                None
            }
        })
        .build();
    extend_spec_version(spec2025::primary_fixed_dim(this), V2026, color2026)
}

pub(super) fn on_primary_fixed(this: Sp) -> DynamicColor {
    let color2026 = dc("on_primary_fixed", |s| s.primary_palette)
        .background(move |s| {
            if this.primary_fixed().get_tone(s) > 57.0 {
                this.primary_fixed_dim()
            } else {
                this.primary_fixed()
            }
        })
        .contrast_curve(|_| curve(7.0))
        .build();
    extend_spec_version(spec2025::on_primary_fixed(this), V2026, color2026)
}

pub(super) fn on_primary_fixed_variant(this: Sp) -> DynamicColor {
    let color2026 = dc("on_primary_fixed_variant", |s| s.primary_palette)
        .background(move |s| {
            if this.primary_fixed().get_tone(s) > 57.0 {
                this.primary_fixed_dim()
            } else {
                this.primary_fixed()
            }
        })
        .contrast_curve(|_| curve(4.5))
        .build();
    extend_spec_version(spec2025::on_primary_fixed_variant(this), V2026, color2026)
}

pub(super) fn secondary(this: Sp) -> DynamicColor {
    let color2026 = dc("secondary", |s| s.secondary_palette)
        .tone(|s| {
            if s.is_dark {
                t_min_c(&s.secondary_palette)
            } else {
                t_max_c(&s.secondary_palette)
            }
        })
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| curve(4.5))
        .tone_delta_pair_opt(move |s| {
            if s.platform == Platform::Phone {
                Some(tdp(
                    this.secondary_container(),
                    this.secondary(),
                    5.0,
                    TonePolarity::RelativeLighter,
                    true,
                    Some(DeltaConstraint::Farther),
                ))
            } else {
                None
            }
        })
        .build();
    extend_spec_version(spec2025::secondary(this), V2026, color2026)
}

pub(super) fn on_secondary(this: Sp) -> DynamicColor {
    let color2026 = dc("on_secondary", |s| s.secondary_palette)
        .background(move |_| this.secondary())
        .contrast_curve(|_| curve(6.0))
        .build();
    extend_spec_version(spec2025::on_secondary(this), V2026, color2026)
}

pub(super) fn secondary_container(this: Sp) -> DynamicColor {
    let color2026 = dc("secondary_container", |s| s.secondary_palette)
        .tone(|s| {
            if s.is_dark {
                tone_min_chroma(&s.secondary_palette, 20.0, 49.0)
            } else {
                tone_max_chroma(&s.secondary_palette, 61.0, 90.0, 1.0)
            }
        })
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve_opt(|s| {
            if s.contrast_level > 0.0 {
                Some(curve(1.5))
            } else {
                None
            }
        })
        .build();
    extend_spec_version(spec2025::secondary_container(this), V2026, color2026)
}

pub(super) fn on_secondary_container(this: Sp) -> DynamicColor {
    let color2026 = dc("on_secondary_container", |s| s.secondary_palette)
        .background(move |_| this.secondary_container())
        .contrast_curve(|_| curve(6.0))
        .build();
    extend_spec_version(spec2025::on_secondary_container(this), V2026, color2026)
}

pub(super) fn secondary_fixed(this: Sp) -> DynamicColor {
    let color2026 = dc("secondary_fixed", |s| s.secondary_palette)
        .tone(move |s| this.secondary_container().get_tone(&fixed_scheme(s)))
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve_opt(|s| {
            if s.contrast_level > 0.0 {
                Some(curve(1.5))
            } else {
                None
            }
        })
        .build();
    extend_spec_version(spec2025::secondary_fixed(this), V2026, color2026)
}

pub(super) fn secondary_fixed_dim(this: Sp) -> DynamicColor {
    let color2026 = dc("secondary_fixed_dim", |s| s.secondary_palette)
        .tone(move |s| this.secondary_fixed().get_tone(s))
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .tone_delta_pair(move |_| {
            tdp(
                this.secondary_fixed_dim(),
                this.secondary_fixed(),
                5.0,
                TonePolarity::Darker,
                true,
                Some(DeltaConstraint::Exact),
            )
        })
        .contrast_curve_opt(|s| {
            if s.contrast_level > 0.0 {
                Some(curve(1.5))
            } else {
                None
            }
        })
        .build();
    extend_spec_version(spec2025::secondary_fixed_dim(this), V2026, color2026)
}

pub(super) fn on_secondary_fixed(this: Sp) -> DynamicColor {
    let color2026 = dc("on_secondary_fixed", |s| s.secondary_palette)
        .background(move |s| {
            if this.secondary_fixed().get_tone(s) > 57.0 {
                this.secondary_fixed_dim()
            } else {
                this.secondary_fixed()
            }
        })
        .contrast_curve(|_| curve(7.0))
        .build();
    extend_spec_version(spec2025::on_secondary_fixed(this), V2026, color2026)
}

pub(super) fn on_secondary_fixed_variant(this: Sp) -> DynamicColor {
    let color2026 = dc("on_secondary_fixed_variant", |s| s.secondary_palette)
        .background(move |s| {
            if this.secondary_fixed().get_tone(s) > 57.0 {
                this.secondary_fixed_dim()
            } else {
                this.secondary_fixed()
            }
        })
        .contrast_curve(|_| curve(4.5))
        .build();
    extend_spec_version(spec2025::on_secondary_fixed_variant(this), V2026, color2026)
}

pub(super) fn tertiary(this: Sp) -> DynamicColor {
    let color2026 = dc("tertiary", |s| s.tertiary_palette)
        .tone(|s| secondary_source(s).tone())
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| curve(4.5))
        .tone_delta_pair_opt(move |s| {
            if s.platform == Platform::Phone {
                Some(tdp(
                    this.tertiary_container(),
                    this.tertiary(),
                    5.0,
                    TonePolarity::RelativeLighter,
                    true,
                    Some(DeltaConstraint::Farther),
                ))
            } else {
                None
            }
        })
        .build();
    extend_spec_version(spec2025::tertiary(this), V2026, color2026)
}

pub(super) fn on_tertiary(this: Sp) -> DynamicColor {
    let color2026 = dc("on_tertiary", |s| s.tertiary_palette)
        .background(move |_| this.tertiary())
        .contrast_curve(|_| curve(6.0))
        .build();
    extend_spec_version(spec2025::on_tertiary(this), V2026, color2026)
}

pub(super) fn tertiary_container(this: Sp) -> DynamicColor {
    let color2026 = dc("tertiary_container", |s| s.tertiary_palette)
        .tone(|s| {
            let secondary_source_color_hct = secondary_source(s);
            if secondary_source_color_hct.tone() > 55.0 {
                clamp_double(61.0, 90.0, secondary_source_color_hct.tone())
            } else {
                clamp_double(20.0, 49.0, secondary_source_color_hct.tone())
            }
        })
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve_opt(|s| {
            if s.contrast_level > 0.0 {
                Some(curve(1.5))
            } else {
                None
            }
        })
        .build();
    extend_spec_version(spec2025::tertiary_container(this), V2026, color2026)
}

pub(super) fn on_tertiary_container(this: Sp) -> DynamicColor {
    let color2026 = dc("on_tertiary_container", |s| s.tertiary_palette)
        .background(move |_| this.tertiary_container())
        .contrast_curve(|_| curve(6.0))
        .build();
    extend_spec_version(spec2025::on_tertiary_container(this), V2026, color2026)
}

pub(super) fn tertiary_fixed(this: Sp) -> DynamicColor {
    let color2026 = dc("tertiary_fixed", |s| s.tertiary_palette)
        .tone(move |s| this.tertiary_container().get_tone(&fixed_scheme(s)))
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve_opt(|s| {
            if s.contrast_level > 0.0 {
                Some(curve(1.5))
            } else {
                None
            }
        })
        .build();
    extend_spec_version(spec2025::tertiary_fixed(this), V2026, color2026)
}

pub(super) fn tertiary_fixed_dim(this: Sp) -> DynamicColor {
    let color2026 = dc("tertiary_fixed_dim", |s| s.tertiary_palette)
        .tone(move |s| this.tertiary_fixed().get_tone(s))
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .tone_delta_pair(move |_| {
            tdp(
                this.tertiary_fixed_dim(),
                this.tertiary_fixed(),
                5.0,
                TonePolarity::Darker,
                true,
                Some(DeltaConstraint::Exact),
            )
        })
        .contrast_curve_opt(|s| {
            if s.contrast_level > 0.0 {
                Some(curve(1.5))
            } else {
                None
            }
        })
        .build();
    extend_spec_version(spec2025::tertiary_fixed_dim(this), V2026, color2026)
}

pub(super) fn on_tertiary_fixed(this: Sp) -> DynamicColor {
    let color2026 = dc("on_tertiary_fixed", |s| s.tertiary_palette)
        .background(move |s| {
            if this.tertiary_fixed().get_tone(s) > 57.0 {
                this.tertiary_fixed_dim()
            } else {
                this.tertiary_fixed()
            }
        })
        .contrast_curve(|_| curve(7.0))
        .build();
    extend_spec_version(spec2025::on_tertiary_fixed(this), V2026, color2026)
}

pub(super) fn on_tertiary_fixed_variant(this: Sp) -> DynamicColor {
    let color2026 = dc("on_tertiary_fixed_variant", |s| s.tertiary_palette)
        .background(move |s| {
            if this.tertiary_fixed().get_tone(s) > 57.0 {
                this.tertiary_fixed_dim()
            } else {
                this.tertiary_fixed()
            }
        })
        .contrast_curve(|_| curve(4.5))
        .build();
    extend_spec_version(spec2025::on_tertiary_fixed_variant(this), V2026, color2026)
}

pub(super) fn error(this: Sp) -> DynamicColor {
    let color2026 = dc("error", |s| s.error_palette)
        .tone(|s| t_max_c(&s.error_palette))
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve(|_| curve(4.5))
        .tone_delta_pair_opt(move |s| {
            if s.platform == Platform::Phone {
                Some(tdp(
                    this.error_container(),
                    this.error(),
                    5.0,
                    TonePolarity::RelativeLighter,
                    true,
                    Some(DeltaConstraint::Farther),
                ))
            } else {
                None
            }
        })
        .build();
    extend_spec_version(spec2025::error(this), V2026, color2026)
}

pub(super) fn on_error(this: Sp) -> DynamicColor {
    let color2026 = dc("on_error", |s| s.error_palette)
        .background(move |_| this.error())
        .contrast_curve(|_| curve(6.0))
        .build();
    extend_spec_version(spec2025::on_error(this), V2026, color2026)
}

pub(super) fn error_container(this: Sp) -> DynamicColor {
    let color2026 = dc("error_container", |s| s.error_palette)
        .tone(|s| {
            if s.is_dark {
                t_min_c(&s.error_palette)
            } else {
                t_max_c(&s.error_palette)
            }
        })
        .marked_background()
        .background(move |s| this.highest_surface(s))
        .contrast_curve_opt(|s| {
            if s.contrast_level > 0.0 {
                Some(curve(1.5))
            } else {
                None
            }
        })
        .build();
    extend_spec_version(spec2025::error_container(this), V2026, color2026)
}

pub(super) fn on_error_container(this: Sp) -> DynamicColor {
    let color2026 = dc("on_error_container", |s| s.error_palette)
        .background(move |_| this.error_container())
        .contrast_curve(|_| curve(6.0))
        .build();
    extend_spec_version(spec2025::on_error_container(this), V2026, color2026)
}

// Remapped colours.

pub(super) fn primary_dim(this: Sp) -> DynamicColor {
    let mut color2026 = this.primary();
    color2026.name = "primary_dim".to_string();
    extend_spec_version(spec2025::primary_dim(this), V2026, color2026)
}

pub(super) fn secondary_dim(this: Sp) -> DynamicColor {
    let mut color2026 = this.secondary();
    color2026.name = "secondary_dim".to_string();
    extend_spec_version(spec2025::secondary_dim(this), V2026, color2026)
}

pub(super) fn tertiary_dim(this: Sp) -> DynamicColor {
    let mut color2026 = this.tertiary();
    color2026.name = "tertiary_dim".to_string();
    extend_spec_version(spec2025::tertiary_dim(this), V2026, color2026)
}

pub(super) fn error_dim(this: Sp) -> DynamicColor {
    let mut color2026 = this.error();
    color2026.name = "error_dim".to_string();
    extend_spec_version(spec2025::error_dim(this), V2026, color2026)
}

// The palettes of this spec are the 2025 ones.

pub(super) fn get_primary_palette(
    variant: Variant,
    source: &Hct,
    is_dark: bool,
    platform: Platform,
    contrast_level: f64,
) -> TonalPalette {
    spec2025::get_primary_palette(variant, source, is_dark, platform, contrast_level)
}

pub(super) fn get_secondary_palette(
    variant: Variant,
    source: &Hct,
    is_dark: bool,
    platform: Platform,
    contrast_level: f64,
) -> TonalPalette {
    spec2025::get_secondary_palette(variant, source, is_dark, platform, contrast_level)
}

pub(super) fn get_tertiary_palette(
    variant: Variant,
    source: &Hct,
    is_dark: bool,
    platform: Platform,
    contrast_level: f64,
) -> TonalPalette {
    spec2025::get_tertiary_palette(variant, source, is_dark, platform, contrast_level)
}

pub(super) fn get_neutral_palette(
    variant: Variant,
    source: &Hct,
    is_dark: bool,
    platform: Platform,
    contrast_level: f64,
) -> TonalPalette {
    spec2025::get_neutral_palette(variant, source, is_dark, platform, contrast_level)
}

pub(super) fn get_neutral_variant_palette(
    variant: Variant,
    source: &Hct,
    is_dark: bool,
    platform: Platform,
    contrast_level: f64,
) -> TonalPalette {
    spec2025::get_neutral_variant_palette(variant, source, is_dark, platform, contrast_level)
}

pub(super) fn get_error_palette(
    variant: Variant,
    source: &Hct,
    is_dark: bool,
    platform: Platform,
    contrast_level: f64,
) -> Option<TonalPalette> {
    spec2025::get_error_palette(variant, source, is_dark, platform, contrast_level)
}
