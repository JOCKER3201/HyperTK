//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/scheme/scheme_content.ts, scheme_expressive.ts,
//!   scheme_fidelity.ts, scheme_fruit_salad.ts, scheme_monochrome.ts,
//!   scheme_neutral.ts, scheme_rainbow.ts, scheme_tonal_spot.ts,
//!   scheme_vibrant.ts, scheme_cmf.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.
//!
//! PORT: upstream's `DynamicScheme` subclasses only set the variant, so they
//! are functions returning a [`DynamicScheme`] (`SchemeTonalSpot` is
//! [`tonal_spot`]; the overload taking a list of source colours is
//! [`from_variant`]). Upstream's legacy `Scheme` (static schemes) and
//! `SchemeAndroid` are left out.

use crate::dynamiccolor::{DynamicScheme, DynamicSchemeOptions, Platform, SpecVersion, Variant};
use crate::hct::Hct;
use crate::palettes::TonalPalette;

/// A scheme of any variant from source colours (the first leads); panics
/// when `sources` is empty or for `Variant::Cmf` with a spec other than 2026
/// (bugs of the caller, as upstream throws). For `Variant::Cmf` the palettes
/// are upstream's `SchemeCmf`: the second source colour, when there is one,
/// leads the tertiary palette.
pub fn from_variant(
    variant: Variant,
    sources: Vec<Hct>,
    is_dark: bool,
    contrast_level: f64,
    spec_version: SpecVersion,
    platform: Platform,
) -> DynamicScheme {
    let mut options = DynamicSchemeOptions::new(sources[0], variant, is_dark, contrast_level);
    if variant == Variant::Cmf {
        assert!(
            spec_version == SpecVersion::Spec2026,
            "SchemeCmf can only be used with spec version 2026."
        );
        let source = sources[0];
        let secondary_source = sources.get(1).copied().unwrap_or(source);
        options.primary_palette = Some(TonalPalette::from_hue_and_chroma(
            source.hue(),
            source.chroma(),
        ));
        options.secondary_palette = Some(TonalPalette::from_hue_and_chroma(
            source.hue(),
            source.chroma() * 0.5,
        ));
        options.tertiary_palette = Some(if source.to_int() == secondary_source.to_int() {
            TonalPalette::from_hue_and_chroma(source.hue(), source.chroma() * 0.75)
        } else {
            TonalPalette::from_hue_and_chroma(secondary_source.hue(), secondary_source.chroma())
        });
        options.neutral_palette = Some(TonalPalette::from_hue_and_chroma(
            source.hue(),
            source.chroma() * 0.2,
        ));
        options.neutral_variant_palette = Some(TonalPalette::from_hue_and_chroma(
            source.hue(),
            source.chroma() * 0.2,
        ));
        options.error_palette = Some(TonalPalette::from_hue_and_chroma(
            cmf_error_hue(source.hue(), secondary_source.hue()),
            source.chroma().max(50.0),
        ));
    }
    options.source_color_hcts = sources;
    options.spec_version = spec_version;
    options.platform = platform;
    DynamicScheme::new(options)
}

/// Upstream `SchemeCmf.getErrorHue`.
fn cmf_error_hue(primary_hue: f64, tertiary_hue: f64) -> f64 {
    if primary_hue <= 8.0 {
        if tertiary_hue <= 24.0 {
            28.0
        } else if tertiary_hue <= 32.0 {
            16.0
        } else {
            20.0
        }
    } else if primary_hue <= 16.0 {
        if tertiary_hue <= 24.0 {
            32.0
        } else if tertiary_hue <= 32.0 {
            20.0
        } else {
            24.0
        }
    } else if primary_hue <= 20.0 {
        if tertiary_hue <= 28.0 {
            32.0
        } else if tertiary_hue <= 32.0 {
            24.0
        } else {
            28.0
        }
    } else if primary_hue <= 28.0 {
        if tertiary_hue <= 24.0 { 32.0 } else { 16.0 }
    } else if primary_hue <= 32.0 {
        if tertiary_hue <= 20.0 {
            24.0
        } else if tertiary_hue <= 28.0 {
            16.0
        } else {
            20.0
        }
    } else if primary_hue <= 40.0 {
        if tertiary_hue > 20.0 && tertiary_hue <= 28.0 {
            16.0
        } else {
            24.0
        }
    } else if primary_hue <= 152.0 {
        if tertiary_hue > 24.0 && tertiary_hue <= 36.0 {
            20.0
        } else {
            32.0
        }
    } else if primary_hue <= 272.0 {
        if tertiary_hue > 20.0 && tertiary_hue <= 28.0 {
            16.0
        } else {
            24.0
        }
    } else if tertiary_hue > 12.0 && tertiary_hue <= 28.0 {
        32.0
    } else {
        16.0
    }
}

macro_rules! scheme_fn {
    ($name:ident, $variant:expr, $doc:literal) => {
        #[doc = $doc]
        pub fn $name(
            source: Hct,
            is_dark: bool,
            contrast_level: f64,
            spec_version: SpecVersion,
            platform: Platform,
        ) -> DynamicScheme {
            from_variant(
                $variant,
                vec![source],
                is_dark,
                contrast_level,
                spec_version,
                platform,
            )
        }
    };
}

scheme_fn!(content, Variant::Content, "Upstream `SchemeContent`.");
scheme_fn!(
    expressive,
    Variant::Expressive,
    "Upstream `SchemeExpressive`."
);
scheme_fn!(fidelity, Variant::Fidelity, "Upstream `SchemeFidelity`.");
scheme_fn!(
    fruit_salad,
    Variant::FruitSalad,
    "Upstream `SchemeFruitSalad`."
);
scheme_fn!(
    monochrome,
    Variant::Monochrome,
    "Upstream `SchemeMonochrome`."
);
scheme_fn!(neutral, Variant::Neutral, "Upstream `SchemeNeutral`.");
scheme_fn!(rainbow, Variant::Rainbow, "Upstream `SchemeRainbow`.");
scheme_fn!(
    tonal_spot,
    Variant::TonalSpot,
    "Upstream `SchemeTonalSpot`."
);
scheme_fn!(vibrant, Variant::Vibrant, "Upstream `SchemeVibrant`.");
scheme_fn!(
    cmf,
    Variant::Cmf,
    "Upstream `SchemeCmf` (spec 2026 only: panics for another spec)."
);
