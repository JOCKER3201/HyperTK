//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/dynamiccolor/variant.ts, contrast_curve.ts, tone_delta_pair.ts,
//!   dynamic_color.ts, dynamic_scheme.ts, color_spec.ts, color_spec_2021.ts,
//!   color_spec_2025.ts, color_spec_2026.ts, material_dynamic_colors.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.
//!
//! PORT: closures are `Arc<dyn Fn(&DynamicScheme) -> T + Send + Sync>`;
//! `DynamicColor` keeps no per-scheme HCT cache (same results); spec
//! versions and platforms are enums; `ColorSpecDelegate` is the [`ColorSpec`]
//! trait (the palette delegate's methods included), its implementations the
//! unit structs [`ColorSpec2021`], [`ColorSpec2025`], [`ColorSpec2026`];
//! the `MaterialDynamicColors` accessors plus [`Role`] give every role by
//! name; the scheme's per-role getters are [`DynamicScheme::role`].

use std::fmt;
use std::sync::Arc;

use crate::contrast;
use crate::hct::Hct;
use crate::palettes::TonalPalette;
use crate::utils::math::{self, clamp_double};

mod helpers;
mod spec2021;
mod spec2025;
mod spec2026;

/// Upstream `Variant`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Variant {
    Monochrome,
    Neutral,
    TonalSpot,
    Vibrant,
    Expressive,
    Fidelity,
    Content,
    Rainbow,
    FruitSalad,
    Cmf,
}

impl Variant {
    /// Every variant, in upstream's order.
    pub const ALL: [Variant; 10] = [
        Variant::Monochrome,
        Variant::Neutral,
        Variant::TonalSpot,
        Variant::Vibrant,
        Variant::Expressive,
        Variant::Fidelity,
        Variant::Content,
        Variant::Rainbow,
        Variant::FruitSalad,
        Variant::Cmf,
    ];

    /// The settings name: `tonal-spot`, `fruit-salad`, ... (kebab case).
    pub fn name(self) -> &'static str {
        match self {
            Variant::Monochrome => "monochrome",
            Variant::Neutral => "neutral",
            Variant::TonalSpot => "tonal-spot",
            Variant::Vibrant => "vibrant",
            Variant::Expressive => "expressive",
            Variant::Fidelity => "fidelity",
            Variant::Content => "content",
            Variant::Rainbow => "rainbow",
            Variant::FruitSalad => "fruit-salad",
            Variant::Cmf => "cmf",
        }
    }

    /// Parses [`Variant::name`], also with matugen's `scheme-` prefix
    /// (`scheme-tonal-spot`), as the QML shell's settings hold it.
    pub fn from_name(name: &str) -> Option<Variant> {
        let name = name.strip_prefix("scheme-").unwrap_or(name);
        Variant::ALL
            .into_iter()
            .find(|variant| variant.name() == name)
    }
}

/// Upstream `SpecVersion`; ordered (`2021 < 2025 < 2026`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum SpecVersion {
    #[default]
    Spec2021,
    Spec2025,
    Spec2026,
}

/// The light-mode tone the 2021 spec gives `on_primary_container`,
/// `on_secondary_container`, `on_tertiary_container` and
/// `on_error_container` in the tonal schemes (HyperTK, no upstream
/// counterpart). Only the 2021 spec reads it (also for its colours
/// evaluated through the 2025 and 2026 specs on a 2021 scheme).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum OnContainerTones {
    /// MCU 0.4.0's 2021 spec (after its 2024 update): tone 30.
    #[default]
    Mcu,
    /// The 2021 spec before its 2024 update, as Material 3's baseline
    /// scheme and matugen have it: tone 10 instead of 30. The fidelity-like
    /// schemes (`Fidelity`, `Content`) keep the foreground tone derived
    /// from the container for the primary, secondary and tertiary roles
    /// (`on_error_container` has no such branch), and `Monochrome` keeps
    /// its own tones, as both versions do. Written from that published
    /// behaviour (the local MCU tree has no history); the contrast curves
    /// stay MCU 0.4.0's.
    Original2021,
}

/// Upstream `Platform`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Platform {
    #[default]
    Phone,
    Watch,
}

/// Upstream `ContrastCurve`: a value per contrast level (-1, 0, 0.5, 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContrastCurve {
    pub low: f64,
    pub normal: f64,
    pub medium: f64,
    pub high: f64,
}

impl ContrastCurve {
    /// A curve.
    pub const fn new(low: f64, normal: f64, medium: f64, high: f64) -> ContrastCurve {
        ContrastCurve {
            low,
            normal,
            medium,
            high,
        }
    }
    /// The value at a contrast level (-1..1), interpolated linearly.
    pub fn get(&self, contrast_level: f64) -> f64 {
        if contrast_level <= -1.0 {
            self.low
        } else if contrast_level < 0.0 {
            math::lerp(self.low, self.normal, (contrast_level - (-1.0)) / 1.0)
        } else if contrast_level < 0.5 {
            math::lerp(self.normal, self.medium, (contrast_level - 0.0) / 0.5)
        } else if contrast_level < 1.0 {
            math::lerp(self.medium, self.high, (contrast_level - 0.5) / 0.5)
        } else {
            self.high
        }
    }
}

/// Upstream `TonePolarity`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TonePolarity {
    Darker,
    Lighter,
    Nearer,
    Farther,
    RelativeDarker,
    RelativeLighter,
}

/// Upstream `DeltaConstraint`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeltaConstraint {
    Exact,
    Nearer,
    Farther,
}

/// Upstream `ToneDeltaPair`.
#[derive(Clone, Debug)]
pub struct ToneDeltaPair {
    pub role_a: DynamicColor,
    pub role_b: DynamicColor,
    pub delta: f64,
    pub polarity: TonePolarity,
    pub stay_together: bool,
    /// `None` is upstream's `undefined` (treated as `Exact`).
    pub constraint: Option<DeltaConstraint>,
}

/// A function of a scheme.
pub type SchemeFn<T> = Arc<dyn Fn(&DynamicScheme) -> T + Send + Sync>;

/// Upstream `FromPaletteOptions`.
#[derive(Clone, Default)]
pub struct FromPaletteOptions {
    pub name: Option<String>,
    pub palette: Option<SchemeFn<TonalPalette>>,
    pub tone: Option<SchemeFn<f64>>,
    pub chroma_multiplier: Option<SchemeFn<f64>>,
    pub is_background: Option<bool>,
    pub background: Option<SchemeFn<Option<DynamicColor>>>,
    pub second_background: Option<SchemeFn<Option<DynamicColor>>>,
    pub contrast_curve: Option<SchemeFn<Option<ContrastCurve>>>,
    pub tone_delta_pair: Option<SchemeFn<Option<ToneDeltaPair>>>,
}

/// Upstream `DynamicColor`: a colour role as functions of a scheme.
#[derive(Clone)]
pub struct DynamicColor {
    pub name: String,
    pub palette: SchemeFn<TonalPalette>,
    pub tone: SchemeFn<f64>,
    pub is_background: bool,
    pub chroma_multiplier: Option<SchemeFn<f64>>,
    pub background: Option<SchemeFn<Option<DynamicColor>>>,
    pub second_background: Option<SchemeFn<Option<DynamicColor>>>,
    pub contrast_curve: Option<SchemeFn<Option<ContrastCurve>>>,
    pub tone_delta_pair: Option<SchemeFn<Option<ToneDeltaPair>>>,
}

impl fmt::Debug for DynamicColor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DynamicColor")
            .field("name", &self.name)
            .field("is_background", &self.is_background)
            .finish_non_exhaustive()
    }
}

impl DynamicColor {
    /// Upstream `DynamicColor.fromPalette`; panics when `palette` is `None`
    /// (a bug of the caller).
    pub fn from_palette(options: FromPaletteOptions) -> DynamicColor {
        let palette = options
            .palette
            .expect("DynamicColor::from_palette needs a palette");
        let name = options.name.unwrap_or_default();
        let tone = options.tone.unwrap_or_else(|| {
            DynamicColor::get_initial_tone_from_background(options.background.clone())
        });
        // Upstream's constructor throws on these combinations.
        assert!(
            options.background.is_some() || options.second_background.is_none(),
            "Color {name} has second_background defined, but background is not defined."
        );
        assert!(
            options.background.is_some() || options.contrast_curve.is_none(),
            "Color {name} has contrast_curve defined, but background is not defined."
        );
        assert!(
            options.background.is_none() || options.contrast_curve.is_some(),
            "Color {name} has background defined, but contrast_curve is not defined."
        );
        DynamicColor {
            name,
            palette,
            tone,
            is_background: options.is_background.unwrap_or(false),
            chroma_multiplier: options.chroma_multiplier,
            background: options.background,
            second_background: options.second_background,
            contrast_curve: options.contrast_curve,
            tone_delta_pair: options.tone_delta_pair,
        }
    }
    /// Upstream `getInitialToneFromBackground`.
    pub fn get_initial_tone_from_background(
        background: Option<SchemeFn<Option<DynamicColor>>>,
    ) -> SchemeFn<f64> {
        match background {
            None => Arc::new(|_| 50.0),
            Some(background) => Arc::new(move |s| match background(s) {
                Some(color) => color.get_tone(s),
                None => 50.0,
            }),
        }
    }
    /// ARGB in that scheme.
    pub fn get_argb(&self, scheme: &DynamicScheme) -> u32 {
        self.get_hct(scheme).to_int()
    }
    /// HCT in that scheme (through the scheme's spec: upstream `getHct`).
    pub fn get_hct(&self, scheme: &DynamicScheme) -> Hct {
        if scheme.spec_version == SpecVersion::Spec2021 {
            calc2021::get_hct(scheme, self)
        } else {
            calc2025::get_hct(scheme, self)
        }
    }
    /// Tone in that scheme (upstream `getTone`, contrast and delta pairs applied).
    pub fn get_tone(&self, scheme: &DynamicScheme) -> f64 {
        if scheme.spec_version == SpecVersion::Spec2021 {
            calc2021::get_tone(scheme, self)
        } else {
            calc2025::get_tone(scheme, self)
        }
    }
    /// Upstream `foregroundTone`.
    pub fn foreground_tone(bg_tone: f64, ratio: f64) -> f64 {
        let lighter_tone = contrast::lighter_unsafe(bg_tone, ratio);
        let darker_tone = contrast::darker_unsafe(bg_tone, ratio);
        let lighter_ratio = contrast::ratio_of_tones(lighter_tone, bg_tone);
        let darker_ratio = contrast::ratio_of_tones(darker_tone, bg_tone);
        let prefer_lighter = DynamicColor::tone_prefers_light_foreground(bg_tone);

        if prefer_lighter {
            // This handles an edge case where the initial contrast ratio is
            // high (ex. 13.0), and the ratio passed to the function is that
            // high ratio, and both the lighter and darker ratio fails to pass
            // that ratio.
            //
            // This was observed with Tonal Spot's On Primary Container turning
            // black momentarily between high and max contrast in light mode.
            // PC's standard tone was T90, OPC's was T10, it was light mode,
            // and the contrast value was 0.6568521221032331.
            let negligible_difference = (lighter_ratio - darker_ratio).abs() < 0.1
                && lighter_ratio < ratio
                && darker_ratio < ratio;
            if lighter_ratio >= ratio || lighter_ratio >= darker_ratio || negligible_difference {
                lighter_tone
            } else {
                darker_tone
            }
        } else if darker_ratio >= ratio || darker_ratio >= lighter_ratio {
            darker_tone
        } else {
            lighter_tone
        }
    }
    /// Upstream `tonePrefersLightForeground`.
    pub fn tone_prefers_light_foreground(tone: f64) -> bool {
        math::js_round(tone) < 60.0
    }
    /// Upstream `toneAllowsLightForeground`.
    pub fn tone_allows_light_foreground(tone: f64) -> bool {
        math::js_round(tone) <= 49.0
    }
    /// Upstream `enableLightForeground`.
    pub fn enable_light_foreground(tone: f64) -> f64 {
        if DynamicColor::tone_prefers_light_foreground(tone)
            && !DynamicColor::tone_allows_light_foreground(tone)
        {
            return 49.0;
        }
        tone
    }
}

/// Upstream `extendSpecVersion`: `extended` from `spec_version` on, else `original`.
pub fn extend_spec_version(
    original: DynamicColor,
    spec_version: SpecVersion,
    extended: DynamicColor,
) -> DynamicColor {
    assert!(
        original.name == extended.name,
        "Attempting to extend color {} with color {} of different name for spec version {:?}.",
        original.name,
        extended.name,
        spec_version
    );
    assert!(
        original.is_background == extended.is_background,
        "Attempting to extend color {} as a {} with color {} as a {} for spec version {:?}.",
        original.name,
        if original.is_background {
            "background"
        } else {
            "foreground"
        },
        extended.name,
        if extended.is_background {
            "background"
        } else {
            "foreground"
        },
        spec_version
    );

    let original = Arc::new(original);
    let extended = Arc::new(extended);
    let name = original.name.clone();
    let is_background = original.is_background;

    let (o, e) = (original.clone(), extended.clone());
    let palette: SchemeFn<TonalPalette> = Arc::new(move |s| {
        if s.spec_version >= spec_version {
            (e.palette)(s)
        } else {
            (o.palette)(s)
        }
    });
    let (o, e) = (original.clone(), extended.clone());
    let tone: SchemeFn<f64> = Arc::new(move |s| {
        if s.spec_version >= spec_version {
            (e.tone)(s)
        } else {
            (o.tone)(s)
        }
    });
    let (o, e) = (original.clone(), extended.clone());
    let chroma_multiplier: SchemeFn<f64> = Arc::new(move |s| {
        let chroma_multiplier = if s.spec_version >= spec_version {
            &e.chroma_multiplier
        } else {
            &o.chroma_multiplier
        };
        match chroma_multiplier {
            Some(f) => f(s),
            None => 1.0,
        }
    });
    let (o, e) = (original.clone(), extended.clone());
    let background: SchemeFn<Option<DynamicColor>> = Arc::new(move |s| {
        let background = if s.spec_version >= spec_version {
            &e.background
        } else {
            &o.background
        };
        background.as_ref().and_then(|f| f(s))
    });
    let (o, e) = (original.clone(), extended.clone());
    let second_background: SchemeFn<Option<DynamicColor>> = Arc::new(move |s| {
        let second_background = if s.spec_version >= spec_version {
            &e.second_background
        } else {
            &o.second_background
        };
        second_background.as_ref().and_then(|f| f(s))
    });
    let (o, e) = (original.clone(), extended.clone());
    let contrast_curve: SchemeFn<Option<ContrastCurve>> = Arc::new(move |s| {
        let contrast_curve = if s.spec_version >= spec_version {
            &e.contrast_curve
        } else {
            &o.contrast_curve
        };
        contrast_curve.as_ref().and_then(|f| f(s))
    });
    let (o, e) = (original, extended);
    let tone_delta_pair: SchemeFn<Option<ToneDeltaPair>> = Arc::new(move |s| {
        let tone_delta_pair = if s.spec_version >= spec_version {
            &e.tone_delta_pair
        } else {
            &o.tone_delta_pair
        };
        tone_delta_pair.as_ref().and_then(|f| f(s))
    });

    DynamicColor::from_palette(FromPaletteOptions {
        name: Some(name),
        palette: Some(palette),
        tone: Some(tone),
        is_background: Some(is_background),
        chroma_multiplier: Some(chroma_multiplier),
        background: Some(background),
        second_background: Some(second_background),
        contrast_curve: Some(contrast_curve),
        tone_delta_pair: Some(tone_delta_pair),
    })
}

/// Upstream `DynamicSchemeOptions`.
#[derive(Clone, Debug)]
pub struct DynamicSchemeOptions {
    /// Non-empty; the first is the source colour.
    pub source_color_hcts: Vec<Hct>,
    pub variant: Variant,
    pub contrast_level: f64,
    pub is_dark: bool,
    pub platform: Platform,
    pub spec_version: SpecVersion,
    pub primary_palette: Option<TonalPalette>,
    pub secondary_palette: Option<TonalPalette>,
    pub tertiary_palette: Option<TonalPalette>,
    pub neutral_palette: Option<TonalPalette>,
    pub neutral_variant_palette: Option<TonalPalette>,
    pub error_palette: Option<TonalPalette>,
    /// The light `on_*_container` tones of the 2021 spec (HyperTK; default
    /// MCU 0.4.0's).
    pub on_container_tones: OnContainerTones,
}

impl DynamicSchemeOptions {
    /// Options with upstream's defaults (phone, spec 2021, palettes from the spec).
    pub fn new(
        source: Hct,
        variant: Variant,
        is_dark: bool,
        contrast_level: f64,
    ) -> DynamicSchemeOptions {
        DynamicSchemeOptions {
            source_color_hcts: vec![source],
            variant,
            contrast_level,
            is_dark,
            platform: Platform::Phone,
            spec_version: SpecVersion::Spec2021,
            primary_palette: None,
            secondary_palette: None,
            tertiary_palette: None,
            neutral_palette: None,
            neutral_variant_palette: None,
            error_palette: None,
            on_container_tones: OnContainerTones::Mcu,
        }
    }
}

/// Upstream `DynamicScheme`: the palettes and settings the roles are computed from.
#[derive(Clone, Debug, PartialEq)]
pub struct DynamicScheme {
    pub source_color_hct: Hct,
    pub source_color_hcts: Vec<Hct>,
    pub source_color_argb: u32,
    pub variant: Variant,
    pub contrast_level: f64,
    pub is_dark: bool,
    pub platform: Platform,
    /// After upstream's `maybeFallbackSpecVersion`.
    pub spec_version: SpecVersion,
    pub primary_palette: TonalPalette,
    pub secondary_palette: TonalPalette,
    pub tertiary_palette: TonalPalette,
    pub neutral_palette: TonalPalette,
    pub neutral_variant_palette: TonalPalette,
    pub error_palette: TonalPalette,
    /// The light `on_*_container` tones of the 2021 spec (HyperTK; see
    /// [`OnContainerTones`]).
    pub on_container_tones: OnContainerTones,
}

impl DynamicScheme {
    /// Upstream `new DynamicScheme(args)`; panics on empty `source_color_hcts`.
    pub fn new(options: DynamicSchemeOptions) -> DynamicScheme {
        assert!(
            !options.source_color_hcts.is_empty(),
            "source_color_hcts cannot be empty"
        );
        let source_color_hct = options.source_color_hcts[0];
        let source_color_hcts = options.source_color_hcts;
        let source_color_argb = source_color_hct.to_int();
        let variant = options.variant;
        let contrast_level = options.contrast_level;
        let is_dark = options.is_dark;
        let platform = options.platform;
        let spec_version =
            DynamicScheme::maybe_fallback_spec_version(options.spec_version, variant, platform);
        let spec = color_spec(spec_version);
        let palette_of =
            |given: Option<TonalPalette>, from_spec: &dyn Fn(&dyn ColorSpec) -> TonalPalette| {
                given.unwrap_or_else(|| from_spec(spec))
            };
        let primary_palette = palette_of(options.primary_palette, &|spec| {
            spec.get_primary_palette(
                variant,
                &source_color_hct,
                is_dark,
                platform,
                contrast_level,
            )
        });
        let secondary_palette = palette_of(options.secondary_palette, &|spec| {
            spec.get_secondary_palette(
                variant,
                &source_color_hct,
                is_dark,
                platform,
                contrast_level,
            )
        });
        let tertiary_palette = palette_of(options.tertiary_palette, &|spec| {
            spec.get_tertiary_palette(
                variant,
                &source_color_hct,
                is_dark,
                platform,
                contrast_level,
            )
        });
        let neutral_palette = palette_of(options.neutral_palette, &|spec| {
            spec.get_neutral_palette(
                variant,
                &source_color_hct,
                is_dark,
                platform,
                contrast_level,
            )
        });
        let neutral_variant_palette = palette_of(options.neutral_variant_palette, &|spec| {
            spec.get_neutral_variant_palette(
                variant,
                &source_color_hct,
                is_dark,
                platform,
                contrast_level,
            )
        });
        let error_palette = options.error_palette.unwrap_or_else(|| {
            spec.get_error_palette(
                variant,
                &source_color_hct,
                is_dark,
                platform,
                contrast_level,
            )
            .unwrap_or_else(|| TonalPalette::from_hue_and_chroma(25.0, 84.0))
        });
        DynamicScheme {
            source_color_hct,
            source_color_hcts,
            source_color_argb,
            variant,
            contrast_level,
            is_dark,
            platform,
            spec_version,
            primary_palette,
            secondary_palette,
            tertiary_palette,
            neutral_palette,
            neutral_variant_palette,
            error_palette,
            on_container_tones: options.on_container_tones,
        }
    }

    /// Upstream `maybeFallbackSpecVersion`.
    fn maybe_fallback_spec_version(
        spec_version: SpecVersion,
        variant: Variant,
        platform: Platform,
    ) -> SpecVersion {
        if variant == Variant::Cmf {
            return spec_version;
        }
        if variant == Variant::Expressive
            || variant == Variant::Vibrant
            || variant == Variant::TonalSpot
            || variant == Variant::Neutral
            || (platform == Platform::Watch && variant == Variant::Content)
        {
            return if spec_version == SpecVersion::Spec2026 {
                SpecVersion::Spec2025
            } else {
                spec_version
            };
        }
        SpecVersion::Spec2021
    }
    /// Upstream `getPiecewiseHue`.
    pub fn get_piecewise_hue(source_color_hct: &Hct, hue_breakpoints: &[f64], hues: &[f64]) -> f64 {
        let size = (hue_breakpoints.len() as i64 - 1).min(hues.len() as i64);
        let source_hue = source_color_hct.hue();
        for i in 0..size.max(0) as usize {
            if source_hue >= hue_breakpoints[i] && source_hue < hue_breakpoints[i + 1] {
                return math::sanitize_degrees_double(hues[i]);
            }
        }
        // No condition matched, return the source hue.
        source_hue
    }
    /// Upstream `getRotatedHue`.
    pub fn get_rotated_hue(
        source_color_hct: &Hct,
        hue_breakpoints: &[f64],
        rotations: &[f64],
    ) -> f64 {
        let mut rotation =
            DynamicScheme::get_piecewise_hue(source_color_hct, hue_breakpoints, rotations);
        if (hue_breakpoints.len() as i64 - 1).min(rotations.len() as i64) <= 0 {
            // No condition matched, return the source hue.
            rotation = 0.0;
        }
        math::sanitize_degrees_double(source_color_hct.hue() + rotation)
    }
    /// ARGB of a dynamic colour in this scheme.
    pub fn get_argb(&self, color: &DynamicColor) -> u32 {
        color.get_argb(self)
    }
    /// HCT of a dynamic colour in this scheme.
    pub fn get_hct(&self, color: &DynamicColor) -> Hct {
        color.get_hct(self)
    }
    /// ARGB of a role (upstream's getters: `scheme.primary`, ...); `None` for
    /// a role the scheme's spec lacks (the `*_dim` roles before 2025).
    pub fn role(&self, role: Role) -> Option<u32> {
        color_spec(self.spec_version)
            .role(role)
            .map(|color| color.get_argb(self))
    }
}

/// Upstream `ColorSpecDelegate` plus the palettes delegate.
pub trait ColorSpec: Send + Sync {
    /// Upstream `primary_palette_key_color`.
    fn primary_palette_key_color(&self) -> DynamicColor;
    /// Upstream `secondary_palette_key_color`.
    fn secondary_palette_key_color(&self) -> DynamicColor;
    /// Upstream `tertiary_palette_key_color`.
    fn tertiary_palette_key_color(&self) -> DynamicColor;
    /// Upstream `neutral_palette_key_color`.
    fn neutral_palette_key_color(&self) -> DynamicColor;
    /// Upstream `neutral_variant_palette_key_color`.
    fn neutral_variant_palette_key_color(&self) -> DynamicColor;
    /// Upstream `error_palette_key_color`.
    fn error_palette_key_color(&self) -> DynamicColor;
    /// Upstream `background`.
    fn background(&self) -> DynamicColor;
    /// Upstream `on_background`.
    fn on_background(&self) -> DynamicColor;
    /// Upstream `surface`.
    fn surface(&self) -> DynamicColor;
    /// Upstream `surface_dim`.
    fn surface_dim(&self) -> DynamicColor;
    /// Upstream `surface_bright`.
    fn surface_bright(&self) -> DynamicColor;
    /// Upstream `surface_container_lowest`.
    fn surface_container_lowest(&self) -> DynamicColor;
    /// Upstream `surface_container_low`.
    fn surface_container_low(&self) -> DynamicColor;
    /// Upstream `surface_container`.
    fn surface_container(&self) -> DynamicColor;
    /// Upstream `surface_container_high`.
    fn surface_container_high(&self) -> DynamicColor;
    /// Upstream `surface_container_highest`.
    fn surface_container_highest(&self) -> DynamicColor;
    /// Upstream `on_surface`.
    fn on_surface(&self) -> DynamicColor;
    /// Upstream `surface_variant`.
    fn surface_variant(&self) -> DynamicColor;
    /// Upstream `on_surface_variant`.
    fn on_surface_variant(&self) -> DynamicColor;
    /// Upstream `inverse_surface`.
    fn inverse_surface(&self) -> DynamicColor;
    /// Upstream `inverse_on_surface`.
    fn inverse_on_surface(&self) -> DynamicColor;
    /// Upstream `outline`.
    fn outline(&self) -> DynamicColor;
    /// Upstream `outline_variant`.
    fn outline_variant(&self) -> DynamicColor;
    /// Upstream `shadow`.
    fn shadow(&self) -> DynamicColor;
    /// Upstream `scrim`.
    fn scrim(&self) -> DynamicColor;
    /// Upstream `surface_tint`.
    fn surface_tint(&self) -> DynamicColor;
    /// Upstream `primary`.
    fn primary(&self) -> DynamicColor;
    /// Upstream `primary_dim`.
    fn primary_dim(&self) -> Option<DynamicColor>;
    /// Upstream `on_primary`.
    fn on_primary(&self) -> DynamicColor;
    /// Upstream `primary_container`.
    fn primary_container(&self) -> DynamicColor;
    /// Upstream `on_primary_container`.
    fn on_primary_container(&self) -> DynamicColor;
    /// Upstream `inverse_primary`.
    fn inverse_primary(&self) -> DynamicColor;
    /// Upstream `secondary`.
    fn secondary(&self) -> DynamicColor;
    /// Upstream `secondary_dim`.
    fn secondary_dim(&self) -> Option<DynamicColor>;
    /// Upstream `on_secondary`.
    fn on_secondary(&self) -> DynamicColor;
    /// Upstream `secondary_container`.
    fn secondary_container(&self) -> DynamicColor;
    /// Upstream `on_secondary_container`.
    fn on_secondary_container(&self) -> DynamicColor;
    /// Upstream `tertiary`.
    fn tertiary(&self) -> DynamicColor;
    /// Upstream `tertiary_dim`.
    fn tertiary_dim(&self) -> Option<DynamicColor>;
    /// Upstream `on_tertiary`.
    fn on_tertiary(&self) -> DynamicColor;
    /// Upstream `tertiary_container`.
    fn tertiary_container(&self) -> DynamicColor;
    /// Upstream `on_tertiary_container`.
    fn on_tertiary_container(&self) -> DynamicColor;
    /// Upstream `error`.
    fn error(&self) -> DynamicColor;
    /// Upstream `error_dim`.
    fn error_dim(&self) -> Option<DynamicColor>;
    /// Upstream `on_error`.
    fn on_error(&self) -> DynamicColor;
    /// Upstream `error_container`.
    fn error_container(&self) -> DynamicColor;
    /// Upstream `on_error_container`.
    fn on_error_container(&self) -> DynamicColor;
    /// Upstream `primary_fixed`.
    fn primary_fixed(&self) -> DynamicColor;
    /// Upstream `primary_fixed_dim`.
    fn primary_fixed_dim(&self) -> DynamicColor;
    /// Upstream `on_primary_fixed`.
    fn on_primary_fixed(&self) -> DynamicColor;
    /// Upstream `on_primary_fixed_variant`.
    fn on_primary_fixed_variant(&self) -> DynamicColor;
    /// Upstream `secondary_fixed`.
    fn secondary_fixed(&self) -> DynamicColor;
    /// Upstream `secondary_fixed_dim`.
    fn secondary_fixed_dim(&self) -> DynamicColor;
    /// Upstream `on_secondary_fixed`.
    fn on_secondary_fixed(&self) -> DynamicColor;
    /// Upstream `on_secondary_fixed_variant`.
    fn on_secondary_fixed_variant(&self) -> DynamicColor;
    /// Upstream `tertiary_fixed`.
    fn tertiary_fixed(&self) -> DynamicColor;
    /// Upstream `tertiary_fixed_dim`.
    fn tertiary_fixed_dim(&self) -> DynamicColor;
    /// Upstream `on_tertiary_fixed`.
    fn on_tertiary_fixed(&self) -> DynamicColor;
    /// Upstream `on_tertiary_fixed_variant`.
    fn on_tertiary_fixed_variant(&self) -> DynamicColor;
    /// Upstream `highestSurface`.
    fn highest_surface(&self, scheme: &DynamicScheme) -> DynamicColor;
    /// Upstream `getPrimaryPalette`.
    fn get_primary_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> TonalPalette;
    /// Upstream `getSecondaryPalette`.
    fn get_secondary_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> TonalPalette;
    /// Upstream `getTertiaryPalette`.
    fn get_tertiary_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> TonalPalette;
    /// Upstream `getNeutralPalette`.
    fn get_neutral_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> TonalPalette;
    /// Upstream `getNeutralVariantPalette`.
    fn get_neutral_variant_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> TonalPalette;
    /// Upstream `getErrorPalette`; `None` means the default (hue 25, chroma 84).
    fn get_error_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> Option<TonalPalette>;

    /// The dynamic colour of a role.
    fn role(&self, role: Role) -> Option<DynamicColor> {
        Some(match role {
            Role::PrimaryPaletteKeyColor => self.primary_palette_key_color(),
            Role::SecondaryPaletteKeyColor => self.secondary_palette_key_color(),
            Role::TertiaryPaletteKeyColor => self.tertiary_palette_key_color(),
            Role::NeutralPaletteKeyColor => self.neutral_palette_key_color(),
            Role::NeutralVariantPaletteKeyColor => self.neutral_variant_palette_key_color(),
            Role::ErrorPaletteKeyColor => self.error_palette_key_color(),
            Role::Background => self.background(),
            Role::OnBackground => self.on_background(),
            Role::Surface => self.surface(),
            Role::SurfaceDim => self.surface_dim(),
            Role::SurfaceBright => self.surface_bright(),
            Role::SurfaceContainerLowest => self.surface_container_lowest(),
            Role::SurfaceContainerLow => self.surface_container_low(),
            Role::SurfaceContainer => self.surface_container(),
            Role::SurfaceContainerHigh => self.surface_container_high(),
            Role::SurfaceContainerHighest => self.surface_container_highest(),
            Role::OnSurface => self.on_surface(),
            Role::SurfaceVariant => self.surface_variant(),
            Role::OnSurfaceVariant => self.on_surface_variant(),
            Role::InverseSurface => self.inverse_surface(),
            Role::InverseOnSurface => self.inverse_on_surface(),
            Role::Outline => self.outline(),
            Role::OutlineVariant => self.outline_variant(),
            Role::Shadow => self.shadow(),
            Role::Scrim => self.scrim(),
            Role::SurfaceTint => self.surface_tint(),
            Role::Primary => self.primary(),
            Role::PrimaryDim => return self.primary_dim(),
            Role::OnPrimary => self.on_primary(),
            Role::PrimaryContainer => self.primary_container(),
            Role::OnPrimaryContainer => self.on_primary_container(),
            Role::InversePrimary => self.inverse_primary(),
            Role::Secondary => self.secondary(),
            Role::SecondaryDim => return self.secondary_dim(),
            Role::OnSecondary => self.on_secondary(),
            Role::SecondaryContainer => self.secondary_container(),
            Role::OnSecondaryContainer => self.on_secondary_container(),
            Role::Tertiary => self.tertiary(),
            Role::TertiaryDim => return self.tertiary_dim(),
            Role::OnTertiary => self.on_tertiary(),
            Role::TertiaryContainer => self.tertiary_container(),
            Role::OnTertiaryContainer => self.on_tertiary_container(),
            Role::Error => self.error(),
            Role::ErrorDim => return self.error_dim(),
            Role::OnError => self.on_error(),
            Role::ErrorContainer => self.error_container(),
            Role::OnErrorContainer => self.on_error_container(),
            Role::PrimaryFixed => self.primary_fixed(),
            Role::PrimaryFixedDim => self.primary_fixed_dim(),
            Role::OnPrimaryFixed => self.on_primary_fixed(),
            Role::OnPrimaryFixedVariant => self.on_primary_fixed_variant(),
            Role::SecondaryFixed => self.secondary_fixed(),
            Role::SecondaryFixedDim => self.secondary_fixed_dim(),
            Role::OnSecondaryFixed => self.on_secondary_fixed(),
            Role::OnSecondaryFixedVariant => self.on_secondary_fixed_variant(),
            Role::TertiaryFixed => self.tertiary_fixed(),
            Role::TertiaryFixedDim => self.tertiary_fixed_dim(),
            Role::OnTertiaryFixed => self.on_tertiary_fixed(),
            Role::OnTertiaryFixedVariant => self.on_tertiary_fixed_variant(),
        })
    }
}

/// Upstream `ColorSpecDelegateImpl2021`.
#[derive(Clone, Copy, Debug, Default)]
pub struct ColorSpec2021;

impl ColorSpec for ColorSpec2021 {
    fn primary_palette_key_color(&self) -> DynamicColor {
        spec2021::primary_palette_key_color(&ColorSpec2021)
    }

    fn secondary_palette_key_color(&self) -> DynamicColor {
        spec2021::secondary_palette_key_color(&ColorSpec2021)
    }

    fn tertiary_palette_key_color(&self) -> DynamicColor {
        spec2021::tertiary_palette_key_color(&ColorSpec2021)
    }

    fn neutral_palette_key_color(&self) -> DynamicColor {
        spec2021::neutral_palette_key_color(&ColorSpec2021)
    }

    fn neutral_variant_palette_key_color(&self) -> DynamicColor {
        spec2021::neutral_variant_palette_key_color(&ColorSpec2021)
    }

    fn error_palette_key_color(&self) -> DynamicColor {
        spec2021::error_palette_key_color(&ColorSpec2021)
    }

    fn background(&self) -> DynamicColor {
        spec2021::background(&ColorSpec2021)
    }

    fn on_background(&self) -> DynamicColor {
        spec2021::on_background(&ColorSpec2021)
    }

    fn surface(&self) -> DynamicColor {
        spec2021::surface(&ColorSpec2021)
    }

    fn surface_dim(&self) -> DynamicColor {
        spec2021::surface_dim(&ColorSpec2021)
    }

    fn surface_bright(&self) -> DynamicColor {
        spec2021::surface_bright(&ColorSpec2021)
    }

    fn surface_container_lowest(&self) -> DynamicColor {
        spec2021::surface_container_lowest(&ColorSpec2021)
    }

    fn surface_container_low(&self) -> DynamicColor {
        spec2021::surface_container_low(&ColorSpec2021)
    }

    fn surface_container(&self) -> DynamicColor {
        spec2021::surface_container(&ColorSpec2021)
    }

    fn surface_container_high(&self) -> DynamicColor {
        spec2021::surface_container_high(&ColorSpec2021)
    }

    fn surface_container_highest(&self) -> DynamicColor {
        spec2021::surface_container_highest(&ColorSpec2021)
    }

    fn on_surface(&self) -> DynamicColor {
        spec2021::on_surface(&ColorSpec2021)
    }

    fn surface_variant(&self) -> DynamicColor {
        spec2021::surface_variant(&ColorSpec2021)
    }

    fn on_surface_variant(&self) -> DynamicColor {
        spec2021::on_surface_variant(&ColorSpec2021)
    }

    fn inverse_surface(&self) -> DynamicColor {
        spec2021::inverse_surface(&ColorSpec2021)
    }

    fn inverse_on_surface(&self) -> DynamicColor {
        spec2021::inverse_on_surface(&ColorSpec2021)
    }

    fn outline(&self) -> DynamicColor {
        spec2021::outline(&ColorSpec2021)
    }

    fn outline_variant(&self) -> DynamicColor {
        spec2021::outline_variant(&ColorSpec2021)
    }

    fn shadow(&self) -> DynamicColor {
        spec2021::shadow(&ColorSpec2021)
    }

    fn scrim(&self) -> DynamicColor {
        spec2021::scrim(&ColorSpec2021)
    }

    fn surface_tint(&self) -> DynamicColor {
        spec2021::surface_tint(&ColorSpec2021)
    }

    fn primary(&self) -> DynamicColor {
        spec2021::primary(&ColorSpec2021)
    }

    fn primary_dim(&self) -> Option<DynamicColor> {
        None
    }

    fn on_primary(&self) -> DynamicColor {
        spec2021::on_primary(&ColorSpec2021)
    }

    fn primary_container(&self) -> DynamicColor {
        spec2021::primary_container(&ColorSpec2021)
    }

    fn on_primary_container(&self) -> DynamicColor {
        spec2021::on_primary_container(&ColorSpec2021)
    }

    fn inverse_primary(&self) -> DynamicColor {
        spec2021::inverse_primary(&ColorSpec2021)
    }

    fn secondary(&self) -> DynamicColor {
        spec2021::secondary(&ColorSpec2021)
    }

    fn secondary_dim(&self) -> Option<DynamicColor> {
        None
    }

    fn on_secondary(&self) -> DynamicColor {
        spec2021::on_secondary(&ColorSpec2021)
    }

    fn secondary_container(&self) -> DynamicColor {
        spec2021::secondary_container(&ColorSpec2021)
    }

    fn on_secondary_container(&self) -> DynamicColor {
        spec2021::on_secondary_container(&ColorSpec2021)
    }

    fn tertiary(&self) -> DynamicColor {
        spec2021::tertiary(&ColorSpec2021)
    }

    fn tertiary_dim(&self) -> Option<DynamicColor> {
        None
    }

    fn on_tertiary(&self) -> DynamicColor {
        spec2021::on_tertiary(&ColorSpec2021)
    }

    fn tertiary_container(&self) -> DynamicColor {
        spec2021::tertiary_container(&ColorSpec2021)
    }

    fn on_tertiary_container(&self) -> DynamicColor {
        spec2021::on_tertiary_container(&ColorSpec2021)
    }

    fn error(&self) -> DynamicColor {
        spec2021::error(&ColorSpec2021)
    }

    fn error_dim(&self) -> Option<DynamicColor> {
        None
    }

    fn on_error(&self) -> DynamicColor {
        spec2021::on_error(&ColorSpec2021)
    }

    fn error_container(&self) -> DynamicColor {
        spec2021::error_container(&ColorSpec2021)
    }

    fn on_error_container(&self) -> DynamicColor {
        spec2021::on_error_container(&ColorSpec2021)
    }

    fn primary_fixed(&self) -> DynamicColor {
        spec2021::primary_fixed(&ColorSpec2021)
    }

    fn primary_fixed_dim(&self) -> DynamicColor {
        spec2021::primary_fixed_dim(&ColorSpec2021)
    }

    fn on_primary_fixed(&self) -> DynamicColor {
        spec2021::on_primary_fixed(&ColorSpec2021)
    }

    fn on_primary_fixed_variant(&self) -> DynamicColor {
        spec2021::on_primary_fixed_variant(&ColorSpec2021)
    }

    fn secondary_fixed(&self) -> DynamicColor {
        spec2021::secondary_fixed(&ColorSpec2021)
    }

    fn secondary_fixed_dim(&self) -> DynamicColor {
        spec2021::secondary_fixed_dim(&ColorSpec2021)
    }

    fn on_secondary_fixed(&self) -> DynamicColor {
        spec2021::on_secondary_fixed(&ColorSpec2021)
    }

    fn on_secondary_fixed_variant(&self) -> DynamicColor {
        spec2021::on_secondary_fixed_variant(&ColorSpec2021)
    }

    fn tertiary_fixed(&self) -> DynamicColor {
        spec2021::tertiary_fixed(&ColorSpec2021)
    }

    fn tertiary_fixed_dim(&self) -> DynamicColor {
        spec2021::tertiary_fixed_dim(&ColorSpec2021)
    }

    fn on_tertiary_fixed(&self) -> DynamicColor {
        spec2021::on_tertiary_fixed(&ColorSpec2021)
    }

    fn on_tertiary_fixed_variant(&self) -> DynamicColor {
        spec2021::on_tertiary_fixed_variant(&ColorSpec2021)
    }

    fn highest_surface(&self, scheme: &DynamicScheme) -> DynamicColor {
        spec2021::highest_surface(&ColorSpec2021, scheme)
    }

    fn get_primary_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> TonalPalette {
        spec2021::get_primary_palette(variant, source, is_dark, platform, contrast_level)
    }

    fn get_secondary_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> TonalPalette {
        spec2021::get_secondary_palette(variant, source, is_dark, platform, contrast_level)
    }

    fn get_tertiary_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> TonalPalette {
        spec2021::get_tertiary_palette(variant, source, is_dark, platform, contrast_level)
    }

    fn get_neutral_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> TonalPalette {
        spec2021::get_neutral_palette(variant, source, is_dark, platform, contrast_level)
    }

    fn get_neutral_variant_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> TonalPalette {
        spec2021::get_neutral_variant_palette(variant, source, is_dark, platform, contrast_level)
    }

    fn get_error_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> Option<TonalPalette> {
        spec2021::get_error_palette(variant, source, is_dark, platform, contrast_level)
    }
}

/// Upstream `ColorSpecDelegateImpl2025`.
#[derive(Clone, Copy, Debug, Default)]
pub struct ColorSpec2025;

impl ColorSpec for ColorSpec2025 {
    fn primary_palette_key_color(&self) -> DynamicColor {
        spec2021::primary_palette_key_color(&ColorSpec2025)
    }

    fn secondary_palette_key_color(&self) -> DynamicColor {
        spec2021::secondary_palette_key_color(&ColorSpec2025)
    }

    fn tertiary_palette_key_color(&self) -> DynamicColor {
        spec2021::tertiary_palette_key_color(&ColorSpec2025)
    }

    fn neutral_palette_key_color(&self) -> DynamicColor {
        spec2021::neutral_palette_key_color(&ColorSpec2025)
    }

    fn neutral_variant_palette_key_color(&self) -> DynamicColor {
        spec2021::neutral_variant_palette_key_color(&ColorSpec2025)
    }

    fn error_palette_key_color(&self) -> DynamicColor {
        spec2021::error_palette_key_color(&ColorSpec2025)
    }

    fn background(&self) -> DynamicColor {
        spec2025::background(&ColorSpec2025)
    }

    fn on_background(&self) -> DynamicColor {
        spec2025::on_background(&ColorSpec2025)
    }

    fn surface(&self) -> DynamicColor {
        spec2025::surface(&ColorSpec2025)
    }

    fn surface_dim(&self) -> DynamicColor {
        spec2025::surface_dim(&ColorSpec2025)
    }

    fn surface_bright(&self) -> DynamicColor {
        spec2025::surface_bright(&ColorSpec2025)
    }

    fn surface_container_lowest(&self) -> DynamicColor {
        spec2025::surface_container_lowest(&ColorSpec2025)
    }

    fn surface_container_low(&self) -> DynamicColor {
        spec2025::surface_container_low(&ColorSpec2025)
    }

    fn surface_container(&self) -> DynamicColor {
        spec2025::surface_container(&ColorSpec2025)
    }

    fn surface_container_high(&self) -> DynamicColor {
        spec2025::surface_container_high(&ColorSpec2025)
    }

    fn surface_container_highest(&self) -> DynamicColor {
        spec2025::surface_container_highest(&ColorSpec2025)
    }

    fn on_surface(&self) -> DynamicColor {
        spec2025::on_surface(&ColorSpec2025)
    }

    fn surface_variant(&self) -> DynamicColor {
        spec2025::surface_variant(&ColorSpec2025)
    }

    fn on_surface_variant(&self) -> DynamicColor {
        spec2025::on_surface_variant(&ColorSpec2025)
    }

    fn inverse_surface(&self) -> DynamicColor {
        spec2025::inverse_surface(&ColorSpec2025)
    }

    fn inverse_on_surface(&self) -> DynamicColor {
        spec2025::inverse_on_surface(&ColorSpec2025)
    }

    fn outline(&self) -> DynamicColor {
        spec2025::outline(&ColorSpec2025)
    }

    fn outline_variant(&self) -> DynamicColor {
        spec2025::outline_variant(&ColorSpec2025)
    }

    fn shadow(&self) -> DynamicColor {
        spec2021::shadow(&ColorSpec2025)
    }

    fn scrim(&self) -> DynamicColor {
        spec2021::scrim(&ColorSpec2025)
    }

    fn surface_tint(&self) -> DynamicColor {
        spec2025::surface_tint(&ColorSpec2025)
    }

    fn primary(&self) -> DynamicColor {
        spec2025::primary(&ColorSpec2025)
    }

    fn primary_dim(&self) -> Option<DynamicColor> {
        Some(spec2025::primary_dim(&ColorSpec2025))
    }

    fn on_primary(&self) -> DynamicColor {
        spec2025::on_primary(&ColorSpec2025)
    }

    fn primary_container(&self) -> DynamicColor {
        spec2025::primary_container(&ColorSpec2025)
    }

    fn on_primary_container(&self) -> DynamicColor {
        spec2025::on_primary_container(&ColorSpec2025)
    }

    fn inverse_primary(&self) -> DynamicColor {
        spec2025::inverse_primary(&ColorSpec2025)
    }

    fn secondary(&self) -> DynamicColor {
        spec2025::secondary(&ColorSpec2025)
    }

    fn secondary_dim(&self) -> Option<DynamicColor> {
        Some(spec2025::secondary_dim(&ColorSpec2025))
    }

    fn on_secondary(&self) -> DynamicColor {
        spec2025::on_secondary(&ColorSpec2025)
    }

    fn secondary_container(&self) -> DynamicColor {
        spec2025::secondary_container(&ColorSpec2025)
    }

    fn on_secondary_container(&self) -> DynamicColor {
        spec2025::on_secondary_container(&ColorSpec2025)
    }

    fn tertiary(&self) -> DynamicColor {
        spec2025::tertiary(&ColorSpec2025)
    }

    fn tertiary_dim(&self) -> Option<DynamicColor> {
        Some(spec2025::tertiary_dim(&ColorSpec2025))
    }

    fn on_tertiary(&self) -> DynamicColor {
        spec2025::on_tertiary(&ColorSpec2025)
    }

    fn tertiary_container(&self) -> DynamicColor {
        spec2025::tertiary_container(&ColorSpec2025)
    }

    fn on_tertiary_container(&self) -> DynamicColor {
        spec2025::on_tertiary_container(&ColorSpec2025)
    }

    fn error(&self) -> DynamicColor {
        spec2025::error(&ColorSpec2025)
    }

    fn error_dim(&self) -> Option<DynamicColor> {
        Some(spec2025::error_dim(&ColorSpec2025))
    }

    fn on_error(&self) -> DynamicColor {
        spec2025::on_error(&ColorSpec2025)
    }

    fn error_container(&self) -> DynamicColor {
        spec2025::error_container(&ColorSpec2025)
    }

    fn on_error_container(&self) -> DynamicColor {
        spec2025::on_error_container(&ColorSpec2025)
    }

    fn primary_fixed(&self) -> DynamicColor {
        spec2025::primary_fixed(&ColorSpec2025)
    }

    fn primary_fixed_dim(&self) -> DynamicColor {
        spec2025::primary_fixed_dim(&ColorSpec2025)
    }

    fn on_primary_fixed(&self) -> DynamicColor {
        spec2025::on_primary_fixed(&ColorSpec2025)
    }

    fn on_primary_fixed_variant(&self) -> DynamicColor {
        spec2025::on_primary_fixed_variant(&ColorSpec2025)
    }

    fn secondary_fixed(&self) -> DynamicColor {
        spec2025::secondary_fixed(&ColorSpec2025)
    }

    fn secondary_fixed_dim(&self) -> DynamicColor {
        spec2025::secondary_fixed_dim(&ColorSpec2025)
    }

    fn on_secondary_fixed(&self) -> DynamicColor {
        spec2025::on_secondary_fixed(&ColorSpec2025)
    }

    fn on_secondary_fixed_variant(&self) -> DynamicColor {
        spec2025::on_secondary_fixed_variant(&ColorSpec2025)
    }

    fn tertiary_fixed(&self) -> DynamicColor {
        spec2025::tertiary_fixed(&ColorSpec2025)
    }

    fn tertiary_fixed_dim(&self) -> DynamicColor {
        spec2025::tertiary_fixed_dim(&ColorSpec2025)
    }

    fn on_tertiary_fixed(&self) -> DynamicColor {
        spec2025::on_tertiary_fixed(&ColorSpec2025)
    }

    fn on_tertiary_fixed_variant(&self) -> DynamicColor {
        spec2025::on_tertiary_fixed_variant(&ColorSpec2025)
    }

    fn highest_surface(&self, scheme: &DynamicScheme) -> DynamicColor {
        spec2021::highest_surface(&ColorSpec2025, scheme)
    }

    fn get_primary_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> TonalPalette {
        spec2025::get_primary_palette(variant, source, is_dark, platform, contrast_level)
    }

    fn get_secondary_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> TonalPalette {
        spec2025::get_secondary_palette(variant, source, is_dark, platform, contrast_level)
    }

    fn get_tertiary_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> TonalPalette {
        spec2025::get_tertiary_palette(variant, source, is_dark, platform, contrast_level)
    }

    fn get_neutral_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> TonalPalette {
        spec2025::get_neutral_palette(variant, source, is_dark, platform, contrast_level)
    }

    fn get_neutral_variant_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> TonalPalette {
        spec2025::get_neutral_variant_palette(variant, source, is_dark, platform, contrast_level)
    }

    fn get_error_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> Option<TonalPalette> {
        spec2025::get_error_palette(variant, source, is_dark, platform, contrast_level)
    }
}

/// Upstream `ColorSpecDelegateImpl2026`.
#[derive(Clone, Copy, Debug, Default)]
pub struct ColorSpec2026;

impl ColorSpec for ColorSpec2026 {
    fn primary_palette_key_color(&self) -> DynamicColor {
        spec2021::primary_palette_key_color(&ColorSpec2026)
    }

    fn secondary_palette_key_color(&self) -> DynamicColor {
        spec2021::secondary_palette_key_color(&ColorSpec2026)
    }

    fn tertiary_palette_key_color(&self) -> DynamicColor {
        spec2021::tertiary_palette_key_color(&ColorSpec2026)
    }

    fn neutral_palette_key_color(&self) -> DynamicColor {
        spec2021::neutral_palette_key_color(&ColorSpec2026)
    }

    fn neutral_variant_palette_key_color(&self) -> DynamicColor {
        spec2021::neutral_variant_palette_key_color(&ColorSpec2026)
    }

    fn error_palette_key_color(&self) -> DynamicColor {
        spec2021::error_palette_key_color(&ColorSpec2026)
    }

    fn background(&self) -> DynamicColor {
        spec2025::background(&ColorSpec2026)
    }

    fn on_background(&self) -> DynamicColor {
        spec2025::on_background(&ColorSpec2026)
    }

    fn surface(&self) -> DynamicColor {
        spec2026::surface(&ColorSpec2026)
    }

    fn surface_dim(&self) -> DynamicColor {
        spec2026::surface_dim(&ColorSpec2026)
    }

    fn surface_bright(&self) -> DynamicColor {
        spec2026::surface_bright(&ColorSpec2026)
    }

    fn surface_container_lowest(&self) -> DynamicColor {
        spec2026::surface_container_lowest(&ColorSpec2026)
    }

    fn surface_container_low(&self) -> DynamicColor {
        spec2026::surface_container_low(&ColorSpec2026)
    }

    fn surface_container(&self) -> DynamicColor {
        spec2026::surface_container(&ColorSpec2026)
    }

    fn surface_container_high(&self) -> DynamicColor {
        spec2026::surface_container_high(&ColorSpec2026)
    }

    fn surface_container_highest(&self) -> DynamicColor {
        spec2026::surface_container_highest(&ColorSpec2026)
    }

    fn on_surface(&self) -> DynamicColor {
        spec2026::on_surface(&ColorSpec2026)
    }

    fn surface_variant(&self) -> DynamicColor {
        spec2025::surface_variant(&ColorSpec2026)
    }

    fn on_surface_variant(&self) -> DynamicColor {
        spec2026::on_surface_variant(&ColorSpec2026)
    }

    fn inverse_surface(&self) -> DynamicColor {
        spec2026::inverse_surface(&ColorSpec2026)
    }

    fn inverse_on_surface(&self) -> DynamicColor {
        spec2026::inverse_on_surface(&ColorSpec2026)
    }

    fn outline(&self) -> DynamicColor {
        spec2026::outline(&ColorSpec2026)
    }

    fn outline_variant(&self) -> DynamicColor {
        spec2026::outline_variant(&ColorSpec2026)
    }

    fn shadow(&self) -> DynamicColor {
        spec2021::shadow(&ColorSpec2026)
    }

    fn scrim(&self) -> DynamicColor {
        spec2021::scrim(&ColorSpec2026)
    }

    fn surface_tint(&self) -> DynamicColor {
        spec2025::surface_tint(&ColorSpec2026)
    }

    fn primary(&self) -> DynamicColor {
        spec2026::primary(&ColorSpec2026)
    }

    fn primary_dim(&self) -> Option<DynamicColor> {
        Some(spec2026::primary_dim(&ColorSpec2026))
    }

    fn on_primary(&self) -> DynamicColor {
        spec2026::on_primary(&ColorSpec2026)
    }

    fn primary_container(&self) -> DynamicColor {
        spec2026::primary_container(&ColorSpec2026)
    }

    fn on_primary_container(&self) -> DynamicColor {
        spec2026::on_primary_container(&ColorSpec2026)
    }

    fn inverse_primary(&self) -> DynamicColor {
        spec2025::inverse_primary(&ColorSpec2026)
    }

    fn secondary(&self) -> DynamicColor {
        spec2026::secondary(&ColorSpec2026)
    }

    fn secondary_dim(&self) -> Option<DynamicColor> {
        Some(spec2026::secondary_dim(&ColorSpec2026))
    }

    fn on_secondary(&self) -> DynamicColor {
        spec2026::on_secondary(&ColorSpec2026)
    }

    fn secondary_container(&self) -> DynamicColor {
        spec2026::secondary_container(&ColorSpec2026)
    }

    fn on_secondary_container(&self) -> DynamicColor {
        spec2026::on_secondary_container(&ColorSpec2026)
    }

    fn tertiary(&self) -> DynamicColor {
        spec2026::tertiary(&ColorSpec2026)
    }

    fn tertiary_dim(&self) -> Option<DynamicColor> {
        Some(spec2026::tertiary_dim(&ColorSpec2026))
    }

    fn on_tertiary(&self) -> DynamicColor {
        spec2026::on_tertiary(&ColorSpec2026)
    }

    fn tertiary_container(&self) -> DynamicColor {
        spec2026::tertiary_container(&ColorSpec2026)
    }

    fn on_tertiary_container(&self) -> DynamicColor {
        spec2026::on_tertiary_container(&ColorSpec2026)
    }

    fn error(&self) -> DynamicColor {
        spec2026::error(&ColorSpec2026)
    }

    fn error_dim(&self) -> Option<DynamicColor> {
        Some(spec2026::error_dim(&ColorSpec2026))
    }

    fn on_error(&self) -> DynamicColor {
        spec2026::on_error(&ColorSpec2026)
    }

    fn error_container(&self) -> DynamicColor {
        spec2026::error_container(&ColorSpec2026)
    }

    fn on_error_container(&self) -> DynamicColor {
        spec2026::on_error_container(&ColorSpec2026)
    }

    fn primary_fixed(&self) -> DynamicColor {
        spec2026::primary_fixed(&ColorSpec2026)
    }

    fn primary_fixed_dim(&self) -> DynamicColor {
        spec2026::primary_fixed_dim(&ColorSpec2026)
    }

    fn on_primary_fixed(&self) -> DynamicColor {
        spec2026::on_primary_fixed(&ColorSpec2026)
    }

    fn on_primary_fixed_variant(&self) -> DynamicColor {
        spec2026::on_primary_fixed_variant(&ColorSpec2026)
    }

    fn secondary_fixed(&self) -> DynamicColor {
        spec2026::secondary_fixed(&ColorSpec2026)
    }

    fn secondary_fixed_dim(&self) -> DynamicColor {
        spec2026::secondary_fixed_dim(&ColorSpec2026)
    }

    fn on_secondary_fixed(&self) -> DynamicColor {
        spec2026::on_secondary_fixed(&ColorSpec2026)
    }

    fn on_secondary_fixed_variant(&self) -> DynamicColor {
        spec2026::on_secondary_fixed_variant(&ColorSpec2026)
    }

    fn tertiary_fixed(&self) -> DynamicColor {
        spec2026::tertiary_fixed(&ColorSpec2026)
    }

    fn tertiary_fixed_dim(&self) -> DynamicColor {
        spec2026::tertiary_fixed_dim(&ColorSpec2026)
    }

    fn on_tertiary_fixed(&self) -> DynamicColor {
        spec2026::on_tertiary_fixed(&ColorSpec2026)
    }

    fn on_tertiary_fixed_variant(&self) -> DynamicColor {
        spec2026::on_tertiary_fixed_variant(&ColorSpec2026)
    }

    fn highest_surface(&self, scheme: &DynamicScheme) -> DynamicColor {
        spec2021::highest_surface(&ColorSpec2026, scheme)
    }

    fn get_primary_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> TonalPalette {
        spec2026::get_primary_palette(variant, source, is_dark, platform, contrast_level)
    }

    fn get_secondary_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> TonalPalette {
        spec2026::get_secondary_palette(variant, source, is_dark, platform, contrast_level)
    }

    fn get_tertiary_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> TonalPalette {
        spec2026::get_tertiary_palette(variant, source, is_dark, platform, contrast_level)
    }

    fn get_neutral_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> TonalPalette {
        spec2026::get_neutral_palette(variant, source, is_dark, platform, contrast_level)
    }

    fn get_neutral_variant_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> TonalPalette {
        spec2026::get_neutral_variant_palette(variant, source, is_dark, platform, contrast_level)
    }

    fn get_error_palette(
        &self,
        variant: Variant,
        source: &Hct,
        is_dark: bool,
        platform: Platform,
        contrast_level: f64,
    ) -> Option<TonalPalette> {
        spec2026::get_error_palette(variant, source, is_dark, platform, contrast_level)
    }
}

/// Upstream `getSpec` / `ColorSpecs.get`.
pub fn color_spec(version: SpecVersion) -> &'static dyn ColorSpec {
    match version {
        SpecVersion::Spec2021 => &ColorSpec2021,
        SpecVersion::Spec2025 => &ColorSpec2025,
        SpecVersion::Spec2026 => &ColorSpec2026,
    }
}

/// Every colour role of a scheme.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Role {
    PrimaryPaletteKeyColor,
    SecondaryPaletteKeyColor,
    TertiaryPaletteKeyColor,
    NeutralPaletteKeyColor,
    NeutralVariantPaletteKeyColor,
    ErrorPaletteKeyColor,
    Background,
    OnBackground,
    Surface,
    SurfaceDim,
    SurfaceBright,
    SurfaceContainerLowest,
    SurfaceContainerLow,
    SurfaceContainer,
    SurfaceContainerHigh,
    SurfaceContainerHighest,
    OnSurface,
    SurfaceVariant,
    OnSurfaceVariant,
    InverseSurface,
    InverseOnSurface,
    Outline,
    OutlineVariant,
    Shadow,
    Scrim,
    SurfaceTint,
    Primary,
    PrimaryDim,
    OnPrimary,
    PrimaryContainer,
    OnPrimaryContainer,
    InversePrimary,
    Secondary,
    SecondaryDim,
    OnSecondary,
    SecondaryContainer,
    OnSecondaryContainer,
    Tertiary,
    TertiaryDim,
    OnTertiary,
    TertiaryContainer,
    OnTertiaryContainer,
    Error,
    ErrorDim,
    OnError,
    ErrorContainer,
    OnErrorContainer,
    PrimaryFixed,
    PrimaryFixedDim,
    OnPrimaryFixed,
    OnPrimaryFixedVariant,
    SecondaryFixed,
    SecondaryFixedDim,
    OnSecondaryFixed,
    OnSecondaryFixedVariant,
    TertiaryFixed,
    TertiaryFixedDim,
    OnTertiaryFixed,
    OnTertiaryFixedVariant,
}

impl Role {
    /// Every role, in the order of [`ColorSpec`]'s methods.
    pub const ALL: [Role; 59] = [
        Role::PrimaryPaletteKeyColor,
        Role::SecondaryPaletteKeyColor,
        Role::TertiaryPaletteKeyColor,
        Role::NeutralPaletteKeyColor,
        Role::NeutralVariantPaletteKeyColor,
        Role::ErrorPaletteKeyColor,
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
        Role::PrimaryDim,
        Role::OnPrimary,
        Role::PrimaryContainer,
        Role::OnPrimaryContainer,
        Role::InversePrimary,
        Role::Secondary,
        Role::SecondaryDim,
        Role::OnSecondary,
        Role::SecondaryContainer,
        Role::OnSecondaryContainer,
        Role::Tertiary,
        Role::TertiaryDim,
        Role::OnTertiary,
        Role::TertiaryContainer,
        Role::OnTertiaryContainer,
        Role::Error,
        Role::ErrorDim,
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

    /// Upstream's `DynamicColor` name: `primary_container`, `on_surface`, ...
    pub fn name(self) -> &'static str {
        match self {
            Role::PrimaryPaletteKeyColor => "primary_palette_key_color",
            Role::SecondaryPaletteKeyColor => "secondary_palette_key_color",
            Role::TertiaryPaletteKeyColor => "tertiary_palette_key_color",
            Role::NeutralPaletteKeyColor => "neutral_palette_key_color",
            Role::NeutralVariantPaletteKeyColor => "neutral_variant_palette_key_color",
            Role::ErrorPaletteKeyColor => "error_palette_key_color",
            Role::Background => "background",
            Role::OnBackground => "on_background",
            Role::Surface => "surface",
            Role::SurfaceDim => "surface_dim",
            Role::SurfaceBright => "surface_bright",
            Role::SurfaceContainerLowest => "surface_container_lowest",
            Role::SurfaceContainerLow => "surface_container_low",
            Role::SurfaceContainer => "surface_container",
            Role::SurfaceContainerHigh => "surface_container_high",
            Role::SurfaceContainerHighest => "surface_container_highest",
            Role::OnSurface => "on_surface",
            Role::SurfaceVariant => "surface_variant",
            Role::OnSurfaceVariant => "on_surface_variant",
            Role::InverseSurface => "inverse_surface",
            Role::InverseOnSurface => "inverse_on_surface",
            Role::Outline => "outline",
            Role::OutlineVariant => "outline_variant",
            Role::Shadow => "shadow",
            Role::Scrim => "scrim",
            Role::SurfaceTint => "surface_tint",
            Role::Primary => "primary",
            Role::PrimaryDim => "primary_dim",
            Role::OnPrimary => "on_primary",
            Role::PrimaryContainer => "primary_container",
            Role::OnPrimaryContainer => "on_primary_container",
            Role::InversePrimary => "inverse_primary",
            Role::Secondary => "secondary",
            Role::SecondaryDim => "secondary_dim",
            Role::OnSecondary => "on_secondary",
            Role::SecondaryContainer => "secondary_container",
            Role::OnSecondaryContainer => "on_secondary_container",
            Role::Tertiary => "tertiary",
            Role::TertiaryDim => "tertiary_dim",
            Role::OnTertiary => "on_tertiary",
            Role::TertiaryContainer => "tertiary_container",
            Role::OnTertiaryContainer => "on_tertiary_container",
            Role::Error => "error",
            Role::ErrorDim => "error_dim",
            Role::OnError => "on_error",
            Role::ErrorContainer => "error_container",
            Role::OnErrorContainer => "on_error_container",
            Role::PrimaryFixed => "primary_fixed",
            Role::PrimaryFixedDim => "primary_fixed_dim",
            Role::OnPrimaryFixed => "on_primary_fixed",
            Role::OnPrimaryFixedVariant => "on_primary_fixed_variant",
            Role::SecondaryFixed => "secondary_fixed",
            Role::SecondaryFixedDim => "secondary_fixed_dim",
            Role::OnSecondaryFixed => "on_secondary_fixed",
            Role::OnSecondaryFixedVariant => "on_secondary_fixed_variant",
            Role::TertiaryFixed => "tertiary_fixed",
            Role::TertiaryFixedDim => "tertiary_fixed_dim",
            Role::OnTertiaryFixed => "on_tertiary_fixed",
            Role::OnTertiaryFixedVariant => "on_tertiary_fixed_variant",
        }
    }

    /// The QML shell's name of the role (lower camel case: `primaryContainer`).
    pub fn camel_name(self) -> String {
        let mut out = String::new();
        let mut upper = false;
        for c in self.name().chars() {
            if c == '_' {
                upper = true;
            } else if upper {
                out.push(c.to_ascii_uppercase());
                upper = false;
            } else {
                out.push(c);
            }
        }
        out
    }

    /// Parses [`Role::name`] or [`Role::camel_name`].
    pub fn from_name(name: &str) -> Option<Role> {
        Role::ALL
            .into_iter()
            .find(|role| role.name() == name || role.camel_name() == name)
    }
}

/// Upstream `MaterialDynamicColors`: the roles through the 2026 spec, whose
/// colours dispatch on each scheme's spec version.
#[derive(Clone, Copy, Debug, Default)]
pub struct MaterialDynamicColors;

impl MaterialDynamicColors {
    /// Upstream `contentAccentToneDelta`.
    pub const CONTENT_ACCENT_TONE_DELTA: f64 = 15.0;

    /// The accessor.
    pub fn new() -> MaterialDynamicColors {
        MaterialDynamicColors
    }
    /// The dynamic colour of a role.
    pub fn role(&self, role: Role) -> Option<DynamicColor> {
        ColorSpec2026.role(role)
    }
    /// Upstream `highestSurface`.
    pub fn highest_surface(&self, scheme: &DynamicScheme) -> DynamicColor {
        ColorSpec2026.highest_surface(scheme)
    }
    /// Upstream `allColors`: the roles that exist, in upstream's order.
    pub fn all_colors(&self) -> Vec<DynamicColor> {
        const ORDER: [Role; 49] = [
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
            Role::OnSurfaceVariant,
            Role::Outline,
            Role::OutlineVariant,
            Role::InverseSurface,
            Role::InverseOnSurface,
            Role::Primary,
            Role::PrimaryDim,
            Role::OnPrimary,
            Role::PrimaryContainer,
            Role::OnPrimaryContainer,
            Role::PrimaryFixed,
            Role::PrimaryFixedDim,
            Role::OnPrimaryFixed,
            Role::OnPrimaryFixedVariant,
            Role::InversePrimary,
            Role::Secondary,
            Role::SecondaryDim,
            Role::OnSecondary,
            Role::SecondaryContainer,
            Role::OnSecondaryContainer,
            Role::SecondaryFixed,
            Role::SecondaryFixedDim,
            Role::OnSecondaryFixed,
            Role::OnSecondaryFixedVariant,
            Role::Tertiary,
            Role::TertiaryDim,
            Role::OnTertiary,
            Role::TertiaryContainer,
            Role::OnTertiaryContainer,
            Role::TertiaryFixed,
            Role::TertiaryFixedDim,
            Role::OnTertiaryFixed,
            Role::OnTertiaryFixedVariant,
            Role::Error,
            Role::ErrorDim,
            Role::OnError,
            Role::ErrorContainer,
            Role::OnErrorContainer,
        ];
        ORDER
            .into_iter()
            .filter_map(|role| self.role(role))
            .collect()
    }
}

/// Upstream `ColorCalculationDelegateImpl2021`.
mod calc2021 {
    use super::*;

    pub(super) fn get_hct(scheme: &DynamicScheme, color: &DynamicColor) -> Hct {
        let tone = color.get_tone(scheme);
        let palette = (color.palette)(scheme);
        palette.get_hct(tone)
    }

    pub(super) fn get_tone(scheme: &DynamicScheme, color: &DynamicColor) -> f64 {
        let decreasing_contrast = scheme.contrast_level < 0.0;
        let tone_delta_pair = color.tone_delta_pair.as_ref().and_then(|f| f(scheme));

        // Case 1: dual foreground, pair of colors with delta constraint.
        if let Some(tone_delta_pair) = tone_delta_pair {
            let role_a = &tone_delta_pair.role_a;
            let role_b = &tone_delta_pair.role_b;
            let delta = tone_delta_pair.delta;
            let polarity = tone_delta_pair.polarity;
            let stay_together = tone_delta_pair.stay_together;

            let a_is_nearer = polarity == TonePolarity::Nearer
                || (polarity == TonePolarity::Lighter && !scheme.is_dark)
                || (polarity == TonePolarity::Darker && scheme.is_dark);
            let nearer = if a_is_nearer { role_a } else { role_b };
            let farther = if a_is_nearer { role_b } else { role_a };
            let am_nearer = color.name == nearer.name;
            let expansion_dir = if scheme.is_dark { 1.0 } else { -1.0 };

            // 1st round: solve to min for each, if background and contrast
            // curve are defined.
            let mut n_tone = (nearer.tone)(scheme);
            let mut f_tone = (farther.tone)(scheme);

            if let (Some(color_background), Some(n_curve), Some(f_curve)) = (
                color.background.as_ref(),
                nearer.contrast_curve.as_ref(),
                farther.contrast_curve.as_ref(),
            ) {
                let bg = color_background(scheme);
                let n_contrast_curve = n_curve(scheme);
                let f_contrast_curve = f_curve(scheme);
                if let (Some(bg), Some(n_contrast_curve), Some(f_contrast_curve)) =
                    (bg, n_contrast_curve, f_contrast_curve)
                {
                    let bg_tone = bg.get_tone(scheme);

                    let n_contrast = n_contrast_curve.get(scheme.contrast_level);
                    let f_contrast = f_contrast_curve.get(scheme.contrast_level);

                    // If a color is good enough, it is not adjusted.
                    // Initial and adjusted tones for `nearer`.
                    if contrast::ratio_of_tones(bg_tone, n_tone) < n_contrast {
                        n_tone = DynamicColor::foreground_tone(bg_tone, n_contrast);
                    }

                    // Initial and adjusted tones for `farther`.
                    if contrast::ratio_of_tones(bg_tone, f_tone) < f_contrast {
                        f_tone = DynamicColor::foreground_tone(bg_tone, f_contrast);
                    }

                    if decreasing_contrast {
                        // If decreasing contrast, adjust color to the "bare
                        // minimum" that satisfies contrast.
                        n_tone = DynamicColor::foreground_tone(bg_tone, n_contrast);
                        f_tone = DynamicColor::foreground_tone(bg_tone, f_contrast);
                    }
                }
            }

            if (f_tone - n_tone) * expansion_dir < delta {
                // 2nd round: expand farther to match delta, if contrast is not
                // satisfied.
                f_tone = clamp_double(0.0, 100.0, n_tone + delta * expansion_dir);
                if (f_tone - n_tone) * expansion_dir >= delta {
                    // Good! Tones now satisfy the constraint; no change
                    // needed.
                } else {
                    // 3rd round: contract nearer to match delta.
                    n_tone = clamp_double(0.0, 100.0, f_tone - delta * expansion_dir);
                }
            }

            // Avoids the 50-59 awkward zone.
            if (50.0..60.0).contains(&n_tone) {
                // If `nearer` is in the awkward zone, move it away, together
                // with `farther`.
                if expansion_dir > 0.0 {
                    n_tone = 60.0;
                    f_tone = f_tone.max(n_tone + delta * expansion_dir);
                } else {
                    n_tone = 49.0;
                    f_tone = f_tone.min(n_tone + delta * expansion_dir);
                }
            } else if (50.0..60.0).contains(&f_tone) {
                if stay_together {
                    // Fixes both, to avoid two colors on opposite sides of the
                    // "awkward zone".
                    if expansion_dir > 0.0 {
                        n_tone = 60.0;
                        f_tone = f_tone.max(n_tone + delta * expansion_dir);
                    } else {
                        n_tone = 49.0;
                        f_tone = f_tone.min(n_tone + delta * expansion_dir);
                    }
                } else {
                    // Not required to stay together; fixes just one.
                    if expansion_dir > 0.0 {
                        f_tone = 60.0;
                    } else {
                        f_tone = 49.0;
                    }
                }
            }

            // Returns `n_tone` if this color is `nearer`, otherwise `f_tone`.
            return if am_nearer { n_tone } else { f_tone };
        }

        // Case 2: No contrast pair; just solve for itself.
        let mut answer = (color.tone)(scheme);

        let (Some(background), Some(contrast_curve)) =
            (color.background.as_ref(), color.contrast_curve.as_ref())
        else {
            return answer; // No adjustment for colors with no background.
        };
        let (Some(background_color), Some(contrast_curve)) =
            (background(scheme), contrast_curve(scheme))
        else {
            return answer;
        };

        let bg_tone = background_color.get_tone(scheme);
        let desired_ratio = contrast_curve.get(scheme.contrast_level);

        if contrast::ratio_of_tones(bg_tone, answer) >= desired_ratio {
            // Don't "improve" what's good enough.
        } else {
            // Rough improvement.
            answer = DynamicColor::foreground_tone(bg_tone, desired_ratio);
        }

        if decreasing_contrast {
            answer = DynamicColor::foreground_tone(bg_tone, desired_ratio);
        }

        if color.is_background && (50.0..60.0).contains(&answer) {
            // Must adjust.
            if contrast::ratio_of_tones(49.0, bg_tone) >= desired_ratio {
                answer = 49.0;
            } else {
                answer = 60.0;
            }
        }

        let Some(second_background) = color.second_background.as_ref() else {
            return answer;
        };
        let Some(second_background_color) = second_background(scheme) else {
            return answer;
        };

        // Case 3: Adjust for dual backgrounds.
        let bg_tone1 = background_color.get_tone(scheme);
        let bg_tone2 = second_background_color.get_tone(scheme);

        let upper = bg_tone1.max(bg_tone2);
        let lower = bg_tone1.min(bg_tone2);

        if contrast::ratio_of_tones(upper, answer) >= desired_ratio
            && contrast::ratio_of_tones(lower, answer) >= desired_ratio
        {
            return answer;
        }

        dual_background_tone(bg_tone1, bg_tone2, upper, lower, desired_ratio)
    }
}

/// The part of both calculation delegates that adjusts for two backgrounds.
fn dual_background_tone(
    bg_tone1: f64,
    bg_tone2: f64,
    upper: f64,
    lower: f64,
    desired_ratio: f64,
) -> f64 {
    // The darkest light tone that satisfies the desired ratio, or -1 if such
    // ratio cannot be reached.
    let light_option = contrast::lighter(upper, desired_ratio);

    // The lightest dark tone that satisfies the desired ratio, or -1 if such
    // ratio cannot be reached.
    let dark_option = contrast::darker(lower, desired_ratio);

    // Tones suitable for the foreground.
    let mut availables = Vec::new();
    if light_option != -1.0 {
        availables.push(light_option);
    }
    if dark_option != -1.0 {
        availables.push(dark_option);
    }

    let prefers_light = DynamicColor::tone_prefers_light_foreground(bg_tone1)
        || DynamicColor::tone_prefers_light_foreground(bg_tone2);
    if prefers_light {
        return if light_option < 0.0 {
            100.0
        } else {
            light_option
        };
    }
    if availables.len() == 1 {
        return availables[0];
    }
    if dark_option < 0.0 { 0.0 } else { dark_option }
}

/// Upstream `ColorCalculationDelegateImpl2025`.
mod calc2025 {
    use super::*;

    pub(super) fn get_hct(scheme: &DynamicScheme, color: &DynamicColor) -> Hct {
        let palette = (color.palette)(scheme);
        let tone = color.get_tone(scheme);
        let multiplier = color.chroma_multiplier.as_ref().map_or(1.0, |f| f(scheme));
        if multiplier == 1.0 {
            return palette.get_hct(tone);
        }
        let chroma = palette.chroma * multiplier;
        if tone == 99.0 && Hct::is_yellow(palette.hue) {
            return TonalPalette::from_hue_and_chroma(palette.hue, chroma).get_hct(tone);
        }
        Hct::from(palette.hue, chroma, tone)
    }

    pub(super) fn get_tone(scheme: &DynamicScheme, color: &DynamicColor) -> f64 {
        let tone_delta_pair = color.tone_delta_pair.as_ref().and_then(|f| f(scheme));

        // Case 0: tone delta constraint.
        if let Some(tone_delta_pair) = tone_delta_pair {
            let role_a = &tone_delta_pair.role_a;
            let role_b = &tone_delta_pair.role_b;
            let polarity = tone_delta_pair.polarity;
            let constraint = tone_delta_pair.constraint.unwrap_or(DeltaConstraint::Exact);
            let absolute_delta = if polarity == TonePolarity::Darker
                || (polarity == TonePolarity::RelativeLighter && scheme.is_dark)
                || (polarity == TonePolarity::RelativeDarker && !scheme.is_dark)
            {
                -tone_delta_pair.delta
            } else {
                tone_delta_pair.delta
            };

            let am_role_a = color.name == role_a.name;
            let self_role = if am_role_a { role_a } else { role_b };
            let ref_role = if am_role_a { role_b } else { role_a };
            let mut self_tone = (self_role.tone)(scheme);
            let ref_tone = ref_role.get_tone(scheme);
            let relative_delta = absolute_delta * if am_role_a { 1.0 } else { -1.0 };

            match constraint {
                DeltaConstraint::Exact => {
                    self_tone = clamp_double(0.0, 100.0, ref_tone + relative_delta);
                }
                DeltaConstraint::Nearer => {
                    if relative_delta > 0.0 {
                        self_tone = clamp_double(
                            0.0,
                            100.0,
                            clamp_double(ref_tone, ref_tone + relative_delta, self_tone),
                        );
                    } else {
                        self_tone = clamp_double(
                            0.0,
                            100.0,
                            clamp_double(ref_tone + relative_delta, ref_tone, self_tone),
                        );
                    }
                }
                DeltaConstraint::Farther => {
                    if relative_delta > 0.0 {
                        self_tone = clamp_double(ref_tone + relative_delta, 100.0, self_tone);
                    } else {
                        self_tone = clamp_double(0.0, ref_tone + relative_delta, self_tone);
                    }
                }
            }

            // Adjust the tones for contrast, if background and contrast curve
            // are defined.
            if let (Some(background), Some(contrast_curve)) =
                (color.background.as_ref(), color.contrast_curve.as_ref())
                && let (Some(background), Some(contrast_curve)) =
                    (background(scheme), contrast_curve(scheme))
            {
                let bg_tone = background.get_tone(scheme);
                let self_contrast = contrast_curve.get(scheme.contrast_level);
                self_tone = if contrast::ratio_of_tones(bg_tone, self_tone) >= self_contrast
                    && scheme.contrast_level >= 0.0
                {
                    self_tone
                } else {
                    DynamicColor::foreground_tone(bg_tone, self_contrast)
                };
            }

            // This can avoid the awkward tones for background colors including
            // the access fixed colors. Accent fixed dim colors should not be
            // adjusted.
            if scheme.platform == Platform::Phone
                && color.is_background
                && !color.name.ends_with("_fixed_dim")
            {
                if self_tone >= 57.0 {
                    self_tone = clamp_double(65.0, 100.0, self_tone);
                } else {
                    self_tone = clamp_double(0.0, 49.0, self_tone);
                }
            }

            return self_tone;
        }

        // Case 1: No tone delta pair; just solve for itself.
        let mut answer = (color.tone)(scheme);

        let (Some(background), Some(contrast_curve)) =
            (color.background.as_ref(), color.contrast_curve.as_ref())
        else {
            return answer; // No adjustment for colors with no background.
        };
        let (Some(background_color), Some(contrast_curve)) =
            (background(scheme), contrast_curve(scheme))
        else {
            return answer;
        };

        let bg_tone = background_color.get_tone(scheme);
        let desired_ratio = contrast_curve.get(scheme.contrast_level);

        // Recalculate the tone from desired contrast ratio if the current
        // contrast ratio is not enough or desired contrast level is
        // decreasing (<0).
        answer = if contrast::ratio_of_tones(bg_tone, answer) >= desired_ratio
            && scheme.contrast_level >= 0.0
        {
            answer
        } else {
            DynamicColor::foreground_tone(bg_tone, desired_ratio)
        };

        // This can avoid the awkward tones for background colors including the
        // access fixed colors. Accent fixed dim colors should not be adjusted.
        if scheme.platform == Platform::Phone
            && color.is_background
            && !color.name.ends_with("_fixed_dim")
        {
            if answer >= 57.0 {
                answer = clamp_double(65.0, 100.0, answer);
            } else {
                answer = clamp_double(0.0, 49.0, answer);
            }
        } else if scheme.platform == Platform::Watch
            && color.is_background
            && (50.0..60.0).contains(&answer)
        {
            if contrast::ratio_of_tones(49.0, bg_tone) >= desired_ratio {
                answer = 49.0;
            } else {
                answer = 60.0;
            }
        }

        let Some(second_background) = color.second_background.as_ref() else {
            return answer;
        };
        let Some(second_background_color) = second_background(scheme) else {
            return answer;
        };

        // Case 2: Adjust for dual backgrounds.
        let bg_tone1 = background_color.get_tone(scheme);
        let bg_tone2 = second_background_color.get_tone(scheme);

        let upper = bg_tone1.max(bg_tone2);
        let lower = bg_tone1.min(bg_tone2);

        if contrast::ratio_of_tones(upper, answer) >= desired_ratio
            && contrast::ratio_of_tones(lower, answer) >= desired_ratio
        {
            return answer;
        }

        dual_background_tone(bg_tone1, bg_tone2, upper, lower, desired_ratio)
    }
}
