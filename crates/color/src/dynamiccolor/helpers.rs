//! HyperTK, no upstream counterpart: builders shared by the colour specs.
//!
//! The upstream colour specs are classes whose closures call `this.primary()`
//! and so on, resolved dynamically in the (sub)class instance. Here every
//! colour of a spec layer is a function taking the spec instance (`Sp`) the
//! closures call back into, so that a colour inherited from an earlier layer
//! still reaches the later layer's overrides, as in upstream.
//!
//! `tone_max_chroma`, `tone_min_chroma`, `find_best_tone_for_chroma` and
//! `curve` are the helpers that `color_spec_2025.ts` and `color_spec_2026.ts`
//! each define alike.

use std::sync::Arc;

use super::{
    ColorSpec, ContrastCurve, DeltaConstraint, DynamicColor, DynamicScheme, FromPaletteOptions,
    ToneDeltaPair, TonePolarity,
};
use crate::hct::Hct;
use crate::palettes::TonalPalette;
use crate::utils::math::clamp_double;

/// The spec instance a layer's closures call back into (upstream's `this`).
pub(super) type Sp = &'static dyn ColorSpec;

/// A `DynamicColor` under construction (upstream's `fromPalette` arguments).
pub(super) struct Dc(FromPaletteOptions);

/// Starts a colour of that name and palette.
pub(super) fn dc(
    name: &str,
    palette: impl Fn(&DynamicScheme) -> TonalPalette + Send + Sync + 'static,
) -> Dc {
    Dc(FromPaletteOptions {
        name: Some(name.to_string()),
        palette: Some(Arc::new(palette)),
        ..FromPaletteOptions::default()
    })
}

impl Dc {
    pub(super) fn tone(mut self, f: impl Fn(&DynamicScheme) -> f64 + Send + Sync + 'static) -> Dc {
        self.0.tone = Some(Arc::new(f));
        self
    }

    pub(super) fn marked_background(mut self) -> Dc {
        self.0.is_background = Some(true);
        self
    }

    pub(super) fn chroma_multiplier(
        mut self,
        f: impl Fn(&DynamicScheme) -> f64 + Send + Sync + 'static,
    ) -> Dc {
        self.0.chroma_multiplier = Some(Arc::new(f));
        self
    }

    pub(super) fn background(
        self,
        f: impl Fn(&DynamicScheme) -> DynamicColor + Send + Sync + 'static,
    ) -> Dc {
        self.background_opt(move |s| Some(f(s)))
    }

    pub(super) fn background_opt(
        mut self,
        f: impl Fn(&DynamicScheme) -> Option<DynamicColor> + Send + Sync + 'static,
    ) -> Dc {
        self.0.background = Some(Arc::new(f));
        self
    }

    pub(super) fn second_background(
        self,
        f: impl Fn(&DynamicScheme) -> DynamicColor + Send + Sync + 'static,
    ) -> Dc {
        self.second_background_opt(move |s| Some(f(s)))
    }

    pub(super) fn second_background_opt(
        mut self,
        f: impl Fn(&DynamicScheme) -> Option<DynamicColor> + Send + Sync + 'static,
    ) -> Dc {
        self.0.second_background = Some(Arc::new(f));
        self
    }

    pub(super) fn contrast_curve(
        self,
        f: impl Fn(&DynamicScheme) -> ContrastCurve + Send + Sync + 'static,
    ) -> Dc {
        self.contrast_curve_opt(move |s| Some(f(s)))
    }

    pub(super) fn contrast_curve_opt(
        mut self,
        f: impl Fn(&DynamicScheme) -> Option<ContrastCurve> + Send + Sync + 'static,
    ) -> Dc {
        self.0.contrast_curve = Some(Arc::new(f));
        self
    }

    pub(super) fn tone_delta_pair(
        self,
        f: impl Fn(&DynamicScheme) -> ToneDeltaPair + Send + Sync + 'static,
    ) -> Dc {
        self.tone_delta_pair_opt(move |s| Some(f(s)))
    }

    pub(super) fn tone_delta_pair_opt(
        mut self,
        f: impl Fn(&DynamicScheme) -> Option<ToneDeltaPair> + Send + Sync + 'static,
    ) -> Dc {
        self.0.tone_delta_pair = Some(Arc::new(f));
        self
    }

    pub(super) fn build(self) -> DynamicColor {
        DynamicColor::from_palette(self.0)
    }
}

/// Upstream `new ToneDeltaPair(a, b, delta, polarity, stayTogether, constraint)`.
pub(super) fn tdp(
    role_a: DynamicColor,
    role_b: DynamicColor,
    delta: f64,
    polarity: TonePolarity,
    stay_together: bool,
    constraint: Option<DeltaConstraint>,
) -> ToneDeltaPair {
    ToneDeltaPair {
        role_a,
        role_b,
        delta,
        polarity,
        stay_together,
        constraint,
    }
}

/// Upstream `new ContrastCurve(low, normal, medium, high)`.
pub(super) fn cc(low: f64, normal: f64, medium: f64, high: f64) -> ContrastCurve {
    ContrastCurve::new(low, normal, medium, high)
}

/// Upstream `getCurve` of the 2025 and 2026 specs.
pub(super) fn curve(default_contrast: f64) -> ContrastCurve {
    if default_contrast == 1.5 {
        cc(1.5, 1.5, 3.0, 5.5)
    } else if default_contrast == 3.0 {
        cc(3.0, 3.0, 4.5, 7.0)
    } else if default_contrast == 4.5 {
        cc(4.5, 4.5, 7.0, 11.0)
    } else if default_contrast == 6.0 {
        cc(6.0, 6.0, 7.0, 11.0)
    } else if default_contrast == 7.0 {
        cc(7.0, 7.0, 11.0, 21.0)
    } else if default_contrast == 9.0 {
        cc(9.0, 9.0, 11.0, 21.0)
    } else if default_contrast == 11.0 {
        cc(11.0, 11.0, 21.0, 21.0)
    } else if default_contrast == 21.0 {
        cc(21.0, 21.0, 21.0, 21.0)
    } else {
        // Shouldn't happen.
        cc(default_contrast, default_contrast, 7.0, 21.0)
    }
}

/// Upstream `tMaxC`.
pub(super) fn tone_max_chroma(
    palette: &TonalPalette,
    lower_bound: f64,
    upper_bound: f64,
    chroma_multiplier: f64,
) -> f64 {
    let answer =
        find_best_tone_for_chroma(palette.hue, palette.chroma * chroma_multiplier, 100.0, true);
    clamp_double(lower_bound, upper_bound, answer)
}

/// Upstream `tMaxC` with its default arguments.
pub(super) fn t_max_c(palette: &TonalPalette) -> f64 {
    tone_max_chroma(palette, 0.0, 100.0, 1.0)
}

/// Upstream `tMinC`.
pub(super) fn tone_min_chroma(palette: &TonalPalette, lower_bound: f64, upper_bound: f64) -> f64 {
    let answer = find_best_tone_for_chroma(palette.hue, palette.chroma, 0.0, false);
    clamp_double(lower_bound, upper_bound, answer)
}

/// Upstream `tMinC` with its default arguments.
pub(super) fn t_min_c(palette: &TonalPalette) -> f64 {
    tone_min_chroma(palette, 0.0, 100.0)
}

/// Upstream `findBestToneForChroma`.
pub(super) fn find_best_tone_for_chroma(
    hue: f64,
    chroma: f64,
    mut tone: f64,
    by_decreasing_tone: bool,
) -> f64 {
    let mut answer = tone;
    let mut best_candidate = Hct::from(hue, chroma, answer);
    while best_candidate.chroma() < chroma {
        if !(0.0..=100.0).contains(&tone) {
            break;
        }
        tone += if by_decreasing_tone { -1.0 } else { 1.0 };
        let new_candidate = Hct::from(hue, chroma, tone);
        if best_candidate.chroma() < new_candidate.chroma() {
            best_candidate = new_candidate;
            answer = tone;
        }
    }
    answer
}
