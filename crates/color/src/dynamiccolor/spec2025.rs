//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/dynamiccolor/color_spec_2025.ts and the 2025 palette
//!   delegate of typescript/dynamiccolor/dynamic_scheme.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.
//!
//! PORT: upstream's methods are functions taking `this`, the spec instance
//! the closures call back into (see `helpers.rs`); `super.x()` is the
//! function of `spec2021`. An override is `extend_spec_version(super.x(),
//! 2025, color2025)`, exactly as upstream's.

use super::helpers::{Sp, cc, curve, dc, t_max_c, t_min_c, tdp, tone_max_chroma, tone_min_chroma};
use super::{
    DeltaConstraint, DynamicColor, DynamicScheme, Platform, SpecVersion, TonePolarity, Variant,
    extend_spec_version, spec2021,
};
use crate::hct::Hct;
use crate::palettes::TonalPalette;
use crate::utils::math::clamp_double;

const V2025: SpecVersion = SpecVersion::Spec2025;

fn is_phone(s: &DynamicScheme) -> bool {
    s.platform == Platform::Phone
}

fn is_watch(s: &DynamicScheme) -> bool {
    s.platform == Platform::Watch
}

/// `Object.assign({}, s, {isDark: false, contrastLevel: 0})`.
fn fixed_scheme(s: &DynamicScheme) -> DynamicScheme {
    let mut scheme = s.clone();
    scheme.is_dark = false;
    scheme.contrast_level = 0.0;
    scheme
}

fn is_close_to_chroma(hct: &Hct, chroma: f64) -> bool {
    (hct.chroma() - chroma).abs() < 0.4
}

/// Upstream `findDesiredChromaByTone` of `color_spec_2025.ts`.
fn find_desired_chroma_by_tone(hue: f64, chroma: f64, starting_tone: f64, ending_tone: f64) -> f64 {
    if ending_tone == starting_tone {
        return starting_tone;
    }

    let mut answer = starting_tone;
    let mut potential_answer = answer;
    let increment = if ending_tone < starting_tone {
        -1.0
    } else {
        1.0
    };

    let mut closest_to_chroma = Hct::from(hue, chroma, starting_tone);
    while closest_to_chroma.chroma() < chroma && !is_close_to_chroma(&closest_to_chroma, chroma) {
        potential_answer += increment;

        if (potential_answer < ending_tone && ending_tone < starting_tone)
            || (potential_answer > ending_tone && ending_tone > starting_tone)
        {
            return answer;
        }

        let potential_solution = Hct::from(hue, chroma, potential_answer);
        if is_close_to_chroma(&potential_solution, chroma) {
            return potential_answer;
        }

        let potential_delta = (potential_solution.chroma() - chroma).abs();
        let current_delta = (closest_to_chroma.chroma() - chroma).abs();
        if potential_delta < current_delta {
            closest_to_chroma = potential_solution;
            answer = potential_answer;
        }
    }

    answer
}

fn main_tone(tonal_palette: &TonalPalette, max_tone: f64) -> f64 {
    let ending_tone = DynamicColor::foreground_tone(25.0, 7.0);
    find_desired_chroma_by_tone(
        tonal_palette.hue,
        tonal_palette.chroma,
        max_tone,
        ending_tone,
    )
}

fn dim_tone(tonal_palette: &TonalPalette, max_tone: f64) -> f64 {
    let initial_tone = (main_tone(tonal_palette, max_tone) - 5.0).min(max_tone);
    let ending_tone = DynamicColor::foreground_tone(25.0, 4.5);
    find_desired_chroma_by_tone(
        tonal_palette.hue,
        tonal_palette.chroma,
        initial_tone,
        ending_tone,
    )
}

fn container_tone(tonal_palette: &TonalPalette, max_tone: f64) -> f64 {
    let initial_tone = (dim_tone(tonal_palette, max_tone) - 5.0).min(max_tone);
    let ending_tone = DynamicColor::foreground_tone(0.0, 7.0);
    find_desired_chroma_by_tone(
        tonal_palette.hue,
        tonal_palette.chroma,
        initial_tone,
        ending_tone,
    )
}

/// The `chromaMultiplier` of the neutral-palette roles on phones.
fn accent_neutral_multiplier(s: &DynamicScheme) -> f64 {
    if is_phone(s) {
        if s.variant == Variant::Neutral {
            return 2.2;
        } else if s.variant == Variant::TonalSpot {
            return 1.7;
        } else if s.variant == Variant::Expressive {
            return if Hct::is_yellow(s.neutral_palette.hue) {
                if s.is_dark { 3.0 } else { 2.3 }
            } else {
                1.6
            };
        }
    }
    1.0
}

// Surfaces [S].

pub(super) fn surface(this: Sp) -> DynamicColor {
    let color2025 = dc("surface", |s| s.neutral_palette)
        .tone(|s| {
            if is_phone(s) {
                if s.is_dark {
                    4.0
                } else if Hct::is_yellow(s.neutral_palette.hue) {
                    99.0
                } else if s.variant == Variant::Vibrant {
                    97.0
                } else {
                    98.0
                }
            } else {
                0.0
            }
        })
        .marked_background()
        .build();
    extend_spec_version(spec2021::surface(this), V2025, color2025)
}

pub(super) fn surface_dim(this: Sp) -> DynamicColor {
    let color2025 = dc("surface_dim", |s| s.neutral_palette)
        .tone(|s| {
            if s.is_dark || is_watch(s) {
                4.0
            } else if Hct::is_yellow(s.neutral_palette.hue) {
                90.0
            } else if s.variant == Variant::Vibrant {
                85.0
            } else {
                87.0
            }
        })
        .marked_background()
        .chroma_multiplier(|s| {
            if !s.is_dark && is_phone(s) {
                if s.variant == Variant::Neutral {
                    return 2.5;
                } else if s.variant == Variant::TonalSpot {
                    return 1.7;
                } else if s.variant == Variant::Expressive {
                    return if Hct::is_yellow(s.neutral_palette.hue) {
                        2.7
                    } else {
                        1.75
                    };
                } else if s.variant == Variant::Vibrant {
                    return 1.36;
                }
            }
            1.0
        })
        .build();
    extend_spec_version(spec2021::surface_dim(this), V2025, color2025)
}

pub(super) fn surface_bright(this: Sp) -> DynamicColor {
    let color2025 = dc("surface_bright", |s| s.neutral_palette)
        .tone(|s| {
            if s.is_dark || is_watch(s) {
                18.0
            } else if Hct::is_yellow(s.neutral_palette.hue) {
                99.0
            } else if s.variant == Variant::Vibrant {
                97.0
            } else {
                98.0
            }
        })
        .marked_background()
        .chroma_multiplier(|s| {
            if s.is_dark || is_watch(s) {
                if s.variant == Variant::Neutral {
                    return 2.5;
                } else if s.variant == Variant::TonalSpot {
                    return 1.7;
                } else if s.variant == Variant::Expressive {
                    return if Hct::is_yellow(s.neutral_palette.hue) {
                        2.7
                    } else {
                        1.75
                    };
                } else if s.variant == Variant::Vibrant {
                    return 1.36;
                }
            }
            1.0
        })
        .build();
    extend_spec_version(spec2021::surface_bright(this), V2025, color2025)
}

pub(super) fn surface_container_lowest(this: Sp) -> DynamicColor {
    let color2025 = dc("surface_container_lowest", |s| s.neutral_palette)
        .tone(|s| if s.is_dark || is_watch(s) { 0.0 } else { 100.0 })
        .marked_background()
        .build();
    extend_spec_version(spec2021::surface_container_lowest(this), V2025, color2025)
}

pub(super) fn surface_container_low(this: Sp) -> DynamicColor {
    let color2025 = dc("surface_container_low", |s| s.neutral_palette)
        .tone(|s| {
            if is_phone(s) {
                if s.is_dark {
                    6.0
                } else if Hct::is_yellow(s.neutral_palette.hue) {
                    98.0
                } else if s.variant == Variant::Vibrant {
                    95.0
                } else {
                    96.0
                }
            } else {
                15.0
            }
        })
        .marked_background()
        .chroma_multiplier(|s| {
            if is_phone(s) {
                if s.variant == Variant::Neutral {
                    return 1.3;
                } else if s.variant == Variant::TonalSpot {
                    return 1.25;
                } else if s.variant == Variant::Expressive {
                    return if Hct::is_yellow(s.neutral_palette.hue) {
                        1.3
                    } else {
                        1.15
                    };
                } else if s.variant == Variant::Vibrant {
                    return 1.08;
                }
            }
            1.0
        })
        .build();
    extend_spec_version(spec2021::surface_container_low(this), V2025, color2025)
}

pub(super) fn surface_container(this: Sp) -> DynamicColor {
    let color2025 = dc("surface_container", |s| s.neutral_palette)
        .tone(|s| {
            if is_phone(s) {
                if s.is_dark {
                    9.0
                } else if Hct::is_yellow(s.neutral_palette.hue) {
                    96.0
                } else if s.variant == Variant::Vibrant {
                    92.0
                } else {
                    94.0
                }
            } else {
                20.0
            }
        })
        .marked_background()
        .chroma_multiplier(|s| {
            if is_phone(s) {
                if s.variant == Variant::Neutral {
                    return 1.6;
                } else if s.variant == Variant::TonalSpot {
                    return 1.4;
                } else if s.variant == Variant::Expressive {
                    return if Hct::is_yellow(s.neutral_palette.hue) {
                        1.6
                    } else {
                        1.3
                    };
                } else if s.variant == Variant::Vibrant {
                    return 1.15;
                }
            }
            1.0
        })
        .build();
    extend_spec_version(spec2021::surface_container(this), V2025, color2025)
}

pub(super) fn surface_container_high(this: Sp) -> DynamicColor {
    let color2025 = dc("surface_container_high", |s| s.neutral_palette)
        .tone(|s| {
            if is_phone(s) {
                if s.is_dark {
                    12.0
                } else if Hct::is_yellow(s.neutral_palette.hue) {
                    94.0
                } else if s.variant == Variant::Vibrant {
                    90.0
                } else {
                    92.0
                }
            } else {
                25.0
            }
        })
        .marked_background()
        .chroma_multiplier(|s| {
            if is_phone(s) {
                if s.variant == Variant::Neutral {
                    return 1.9;
                } else if s.variant == Variant::TonalSpot {
                    return 1.5;
                } else if s.variant == Variant::Expressive {
                    return if Hct::is_yellow(s.neutral_palette.hue) {
                        1.95
                    } else {
                        1.45
                    };
                } else if s.variant == Variant::Vibrant {
                    return 1.22;
                }
            }
            1.0
        })
        .build();
    extend_spec_version(spec2021::surface_container_high(this), V2025, color2025)
}

pub(super) fn surface_container_highest(this: Sp) -> DynamicColor {
    let color2025 = dc("surface_container_highest", |s| s.neutral_palette)
        .tone(|s| {
            if s.is_dark || is_watch(s) {
                15.0
            } else if Hct::is_yellow(s.neutral_palette.hue) {
                92.0
            } else if s.variant == Variant::Vibrant {
                88.0
            } else {
                90.0
            }
        })
        .marked_background()
        .chroma_multiplier(|s| {
            if s.variant == Variant::Neutral {
                2.2
            } else if s.variant == Variant::TonalSpot {
                1.7
            } else if s.variant == Variant::Expressive {
                if Hct::is_yellow(s.neutral_palette.hue) {
                    2.3
                } else {
                    1.6
                }
            } else if s.variant == Variant::Vibrant {
                1.29
            } else {
                1.0
            }
        })
        .build();
    extend_spec_version(spec2021::surface_container_highest(this), V2025, color2025)
}

pub(super) fn on_surface(this: Sp) -> DynamicColor {
    let color2025 = dc("on_surface", |s| s.neutral_palette)
        .tone(move |s| {
            if is_phone(s) && s.variant == Variant::Vibrant {
                tone_max_chroma(&s.neutral_palette, 0.0, 100.0, 1.1)
            } else {
                // For all other variants, the initial tone should be the
                // default tone, which is the same as the background color.
                let background = if is_phone(s) {
                    this.highest_surface(s)
                } else {
                    this.surface_container_high()
                };
                background.get_tone(s)
            }
        })
        .chroma_multiplier(|s| {
            if is_phone(s) {
                if s.variant == Variant::Neutral {
                    return 2.2;
                } else if s.variant == Variant::TonalSpot {
                    return 1.7;
                } else if s.variant == Variant::Expressive {
                    return if Hct::is_yellow(s.neutral_palette.hue) {
                        if s.is_dark { 3.0 } else { 2.3 }
                    } else {
                        1.6
                    };
                }
            }
            1.0
        })
        .background(move |s| {
            if is_phone(s) {
                this.highest_surface(s)
            } else {
                this.surface_container_high()
            }
        })
        .contrast_curve(|s| {
            if is_phone(s) {
                if s.is_dark { curve(11.0) } else { curve(9.0) }
            } else {
                cc(4.5, 9.0, 11.0, 21.0)
            }
        })
        .build();
    extend_spec_version(spec2021::on_surface(this), V2025, color2025)
}

pub(super) fn on_surface_variant(this: Sp) -> DynamicColor {
    let color2025 = dc("on_surface_variant", |s| {
        if is_watch(s) {
            s.neutral_variant_palette
        } else {
            s.neutral_palette
        }
    })
    .chroma_multiplier(accent_neutral_multiplier)
    .background(move |s| {
        if is_phone(s) {
            this.highest_surface(s)
        } else {
            this.surface_container_high()
        }
    })
    .contrast_curve(|s| {
        if is_phone(s) {
            if s.is_dark { curve(6.0) } else { curve(4.5) }
        } else {
            cc(3.0, 7.0, 7.0, 11.0)
        }
    })
    .build();
    extend_spec_version(spec2021::on_surface_variant(this), V2025, color2025)
}

pub(super) fn outline(this: Sp) -> DynamicColor {
    let color2025 = dc("outline", |s| {
        if is_watch(s) {
            s.neutral_variant_palette
        } else {
            s.neutral_palette
        }
    })
    .chroma_multiplier(accent_neutral_multiplier)
    .background(move |s| {
        if is_phone(s) {
            this.highest_surface(s)
        } else {
            this.surface_container_high()
        }
    })
    .contrast_curve(|s| {
        if is_phone(s) {
            curve(3.0)
        } else {
            cc(1.5, 4.5, 4.5, 7.0)
        }
    })
    .build();
    extend_spec_version(spec2021::outline(this), V2025, color2025)
}

pub(super) fn outline_variant(this: Sp) -> DynamicColor {
    let color2025 = dc("outline_variant", |s| {
        if is_watch(s) {
            s.neutral_variant_palette
        } else {
            s.neutral_palette
        }
    })
    .chroma_multiplier(accent_neutral_multiplier)
    .background(move |s| {
        if is_phone(s) {
            this.highest_surface(s)
        } else {
            this.surface_container_high()
        }
    })
    .contrast_curve(|s| {
        if is_phone(s) {
            curve(1.5)
        } else {
            cc(1.0, 3.0, 3.0, 4.5)
        }
    })
    .build();
    extend_spec_version(spec2021::outline_variant(this), V2025, color2025)
}

pub(super) fn inverse_surface(this: Sp) -> DynamicColor {
    let color2025 = dc("inverse_surface", |s| s.neutral_palette)
        .tone(|s| if s.is_dark || is_watch(s) { 98.0 } else { 4.0 })
        .marked_background()
        .build();
    extend_spec_version(spec2021::inverse_surface(this), V2025, color2025)
}

pub(super) fn inverse_on_surface(this: Sp) -> DynamicColor {
    let color2025 = dc("inverse_on_surface", |s| s.neutral_palette)
        .background(move |_| this.inverse_surface())
        .contrast_curve(|_| curve(7.0))
        .build();
    extend_spec_version(spec2021::inverse_on_surface(this), V2025, color2025)
}

// Primaries [P].

pub(super) fn primary(this: Sp) -> DynamicColor {
    let color2025 = dc("primary", |s| s.primary_palette)
        .tone(|s| {
            if is_watch(s) {
                if s.variant == Variant::Neutral {
                    90.0
                } else {
                    main_tone(
                        &s.primary_palette,
                        if s.variant == Variant::TonalSpot {
                            90.0
                        } else {
                            100.0
                        },
                    )
                }
            } else if s.variant == Variant::Neutral {
                if s.is_dark { 80.0 } else { 40.0 }
            } else if s.variant == Variant::TonalSpot {
                if s.is_dark {
                    80.0
                } else {
                    t_max_c(&s.primary_palette)
                }
            } else if s.variant == Variant::Expressive {
                tone_max_chroma(
                    &s.primary_palette,
                    0.0,
                    if s.is_dark {
                        if Hct::is_cyan(s.primary_palette.hue) {
                            88.0
                        } else {
                            98.0
                        }
                    } else if Hct::is_yellow(s.primary_palette.hue) {
                        25.0
                    } else {
                        98.0
                    },
                    1.0,
                )
            } else {
                // Vibrant.
                tone_max_chroma(
                    &s.primary_palette,
                    0.0,
                    if Hct::is_cyan(s.primary_palette.hue) {
                        88.0
                    } else {
                        98.0
                    },
                    1.0,
                )
            }
        })
        .marked_background()
        .background(move |s| {
            if is_phone(s) {
                this.highest_surface(s)
            } else {
                this.surface_container_high()
            }
        })
        .contrast_curve(|s| if is_phone(s) { curve(4.5) } else { curve(7.0) })
        .tone_delta_pair_opt(move |s| {
            if is_phone(s) {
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
    extend_spec_version(spec2021::primary(this), V2025, color2025)
}

pub(super) fn primary_dim(this: Sp) -> DynamicColor {
    dc("primary_dim", |s| s.primary_palette)
        .tone(|s| {
            if is_watch(s) {
                if s.variant == Variant::Neutral {
                    85.0
                } else {
                    dim_tone(
                        &s.primary_palette,
                        if s.variant == Variant::TonalSpot {
                            90.0
                        } else {
                            100.0
                        },
                    )
                }
            } else if s.variant == Variant::Neutral {
                85.0
            } else if s.variant == Variant::TonalSpot {
                tone_max_chroma(&s.primary_palette, 0.0, 90.0, 1.0)
            } else {
                t_max_c(&s.primary_palette)
            }
        })
        .marked_background()
        .background(move |_| this.surface_container_high())
        .contrast_curve(|s| {
            if is_watch(s) {
                cc(4.5, 4.5, 4.5, 4.5)
            } else {
                curve(4.5)
            }
        })
        .tone_delta_pair_opt(move |s| {
            if is_watch(s) {
                None
            } else {
                Some(tdp(
                    this.primary_dim().expect("primary_dim of a 2025 spec"),
                    this.primary(),
                    5.0,
                    TonePolarity::Darker,
                    true,
                    Some(DeltaConstraint::Farther),
                ))
            }
        })
        .build()
}

pub(super) fn on_primary(this: Sp) -> DynamicColor {
    let color2025 = dc("on_primary", |s| s.primary_palette)
        .background(move |s| {
            if is_phone(s) {
                this.primary()
            } else {
                this.primary_dim().expect("primary_dim of a 2025 spec")
            }
        })
        .contrast_curve(|s| if is_phone(s) { curve(6.0) } else { curve(7.0) })
        .build();
    extend_spec_version(spec2021::on_primary(this), V2025, color2025)
}

pub(super) fn primary_container(this: Sp) -> DynamicColor {
    let color2025 = dc("primary_container", |s| s.primary_palette)
        .tone(|s| {
            if is_watch(s) {
                30.0
            } else if s.variant == Variant::Neutral {
                if s.is_dark { 30.0 } else { 90.0 }
            } else if s.variant == Variant::TonalSpot {
                if s.is_dark {
                    tone_min_chroma(&s.primary_palette, 35.0, 93.0)
                } else {
                    tone_max_chroma(&s.primary_palette, 0.0, 90.0, 1.0)
                }
            } else if s.variant == Variant::Expressive {
                if s.is_dark {
                    tone_min_chroma(&s.primary_palette, 30.0, 93.0)
                } else {
                    tone_max_chroma(
                        &s.primary_palette,
                        78.0,
                        if Hct::is_cyan(s.primary_palette.hue) {
                            88.0
                        } else {
                            90.0
                        },
                        1.0,
                    )
                }
            } else {
                // Vibrant.
                if s.is_dark {
                    tone_min_chroma(&s.primary_palette, 66.0, 93.0)
                } else {
                    tone_max_chroma(
                        &s.primary_palette,
                        66.0,
                        if Hct::is_cyan(s.primary_palette.hue) {
                            88.0
                        } else {
                            93.0
                        },
                        1.0,
                    )
                }
            }
        })
        .marked_background()
        .background(move |s| {
            if is_phone(s) {
                this.highest_surface(s)
            } else {
                this.surface_container_high()
            }
        })
        .tone_delta_pair_opt(move |s| {
            if is_phone(s) {
                None
            } else {
                Some(tdp(
                    this.primary_container(),
                    this.primary_dim().expect("primary_dim of a 2025 spec"),
                    10.0,
                    TonePolarity::Darker,
                    true,
                    Some(DeltaConstraint::Farther),
                ))
            }
        })
        .contrast_curve_opt(|s| {
            if is_phone(s) {
                if s.contrast_level > 0.0 {
                    Some(curve(1.5))
                } else {
                    None
                }
            } else {
                Some(cc(1.0, 1.0, 3.0, 4.5))
            }
        })
        .build();
    extend_spec_version(spec2021::primary_container(this), V2025, color2025)
}

pub(super) fn on_primary_container(this: Sp) -> DynamicColor {
    let color2025 = dc("on_primary_container", |s| s.primary_palette)
        .background(move |_| this.primary_container())
        .contrast_curve(|s| {
            if is_phone(s) {
                curve(6.0)
            } else {
                cc(3.0, 7.0, 7.0, 11.0)
            }
        })
        .build();
    extend_spec_version(spec2021::on_primary_container(this), V2025, color2025)
}

pub(super) fn primary_fixed(this: Sp) -> DynamicColor {
    let color2025 = dc("primary_fixed", |s| s.primary_palette)
        .tone(move |s| {
            if is_watch(s) {
                return if s.variant == Variant::Neutral {
                    90.0
                } else {
                    main_tone(
                        &s.primary_palette,
                        if s.variant == Variant::TonalSpot {
                            90.0
                        } else {
                            100.0
                        },
                    )
                };
            }
            this.primary_container().get_tone(&fixed_scheme(s))
        })
        .marked_background()
        .background(move |s| {
            if is_phone(s) {
                this.highest_surface(s)
            } else {
                this.surface_container_high()
            }
        })
        .contrast_curve_opt(|s| {
            if is_phone(s) {
                if s.contrast_level > 0.0 {
                    Some(curve(1.5))
                } else {
                    None
                }
            } else {
                Some(cc(7.0, 7.0, 7.0, 7.0))
            }
        })
        .build();
    extend_spec_version(spec2021::primary_fixed(this), V2025, color2025)
}

pub(super) fn primary_fixed_dim(this: Sp) -> DynamicColor {
    let color2025 = dc("primary_fixed_dim", |s| s.primary_palette)
        .tone(move |s| {
            if is_watch(s) {
                if s.variant == Variant::Neutral {
                    85.0
                } else {
                    dim_tone(
                        &s.primary_palette,
                        if s.variant == Variant::TonalSpot {
                            90.0
                        } else {
                            100.0
                        },
                    )
                }
            } else {
                this.primary_fixed().get_tone(s)
            }
        })
        .marked_background()
        .background_opt(move |s| {
            if is_watch(s) {
                Some(this.surface_container_high())
            } else {
                None
            }
        })
        .contrast_curve_opt(|s| {
            if is_watch(s) {
                Some(cc(4.5, 4.5, 4.5, 4.5))
            } else {
                None
            }
        })
        .tone_delta_pair_opt(move |s| {
            if is_watch(s) {
                None
            } else {
                Some(tdp(
                    this.primary_fixed_dim(),
                    this.primary_fixed(),
                    5.0,
                    TonePolarity::Darker,
                    true,
                    Some(DeltaConstraint::Exact),
                ))
            }
        })
        .build();
    extend_spec_version(spec2021::primary_fixed_dim(this), V2025, color2025)
}

pub(super) fn on_primary_fixed(this: Sp) -> DynamicColor {
    let color2025 = dc("on_primary_fixed", |s| s.primary_palette)
        .background(move |_| this.primary_fixed_dim())
        .second_background_opt(move |s| {
            if is_watch(s) {
                Some(this.primary_fixed())
            } else {
                None
            }
        })
        .contrast_curve(|s| {
            if is_watch(s) {
                cc(4.5, 7.0, 11.0, 21.0)
            } else {
                curve(7.0)
            }
        })
        .build();
    extend_spec_version(spec2021::on_primary_fixed(this), V2025, color2025)
}

pub(super) fn on_primary_fixed_variant(this: Sp) -> DynamicColor {
    let color2025 = dc("on_primary_fixed_variant", |s| s.primary_palette)
        .tone(move |s| {
            if is_watch(s) {
                30.0
            } else {
                this.primary_fixed_dim().get_tone(s)
            }
        })
        .background(move |_| this.primary_fixed_dim())
        .second_background_opt(move |s| {
            if is_watch(s) {
                Some(this.primary_fixed())
            } else {
                None
            }
        })
        .contrast_curve(|s| {
            if is_watch(s) {
                cc(3.0, 4.5, 7.0, 11.0)
            } else {
                curve(4.5)
            }
        })
        .build();
    extend_spec_version(spec2021::on_primary_fixed_variant(this), V2025, color2025)
}

pub(super) fn inverse_primary(this: Sp) -> DynamicColor {
    let color2025 = dc("inverse_primary", |s| s.primary_palette)
        .tone(|s| t_max_c(&s.primary_palette))
        .background(move |_| this.inverse_surface())
        .contrast_curve(|s| if is_phone(s) { curve(6.0) } else { curve(7.0) })
        .build();
    extend_spec_version(spec2021::inverse_primary(this), V2025, color2025)
}

// Secondaries [Q].

pub(super) fn secondary(this: Sp) -> DynamicColor {
    let color2025 = dc("secondary", |s| s.secondary_palette)
        .tone(|s| {
            if is_watch(s) {
                if s.variant == Variant::Neutral {
                    90.0
                } else {
                    main_tone(&s.secondary_palette, 90.0)
                }
            } else if s.variant == Variant::Neutral {
                if s.is_dark {
                    tone_min_chroma(&s.secondary_palette, 0.0, 98.0)
                } else {
                    t_max_c(&s.secondary_palette)
                }
            } else if s.variant == Variant::Vibrant {
                tone_max_chroma(
                    &s.secondary_palette,
                    0.0,
                    if s.is_dark { 90.0 } else { 98.0 },
                    1.0,
                )
            } else {
                // Expressive and tonal spot.
                if s.is_dark {
                    80.0
                } else {
                    t_max_c(&s.secondary_palette)
                }
            }
        })
        .marked_background()
        .background(move |s| {
            if is_phone(s) {
                this.highest_surface(s)
            } else {
                this.surface_container_high()
            }
        })
        .contrast_curve(|s| if is_phone(s) { curve(4.5) } else { curve(7.0) })
        .tone_delta_pair_opt(move |s| {
            if is_phone(s) {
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
    extend_spec_version(spec2021::secondary(this), V2025, color2025)
}

pub(super) fn secondary_dim(this: Sp) -> DynamicColor {
    dc("secondary_dim", |s| s.secondary_palette)
        .tone(|s| {
            if is_watch(s) {
                if s.variant == Variant::Neutral {
                    85.0
                } else {
                    dim_tone(&s.secondary_palette, 90.0)
                }
            } else if s.variant == Variant::Neutral {
                85.0
            } else {
                tone_max_chroma(&s.secondary_palette, 0.0, 90.0, 1.0)
            }
        })
        .marked_background()
        .background(move |_| this.surface_container_high())
        .contrast_curve(|s| {
            if is_watch(s) {
                cc(4.5, 4.5, 4.5, 4.5)
            } else {
                curve(4.5)
            }
        })
        .tone_delta_pair_opt(move |s| {
            if is_watch(s) {
                None
            } else {
                Some(tdp(
                    this.secondary_dim().expect("secondary_dim of a 2025 spec"),
                    this.secondary(),
                    5.0,
                    TonePolarity::Darker,
                    true,
                    Some(DeltaConstraint::Farther),
                ))
            }
        })
        .build()
}

pub(super) fn on_secondary(this: Sp) -> DynamicColor {
    let color2025 = dc("on_secondary", |s| s.secondary_palette)
        .background(move |s| {
            if is_phone(s) {
                this.secondary()
            } else {
                this.secondary_dim().expect("secondary_dim of a 2025 spec")
            }
        })
        .contrast_curve(|s| if is_phone(s) { curve(6.0) } else { curve(7.0) })
        .build();
    extend_spec_version(spec2021::on_secondary(this), V2025, color2025)
}

pub(super) fn secondary_container(this: Sp) -> DynamicColor {
    let color2025 = dc("secondary_container", |s| s.secondary_palette)
        .tone(|s| {
            if is_watch(s) {
                30.0
            } else if s.variant == Variant::Vibrant {
                if s.is_dark {
                    tone_min_chroma(&s.secondary_palette, 30.0, 40.0)
                } else {
                    tone_max_chroma(&s.secondary_palette, 84.0, 90.0, 1.0)
                }
            } else if s.variant == Variant::Expressive {
                if s.is_dark {
                    15.0
                } else {
                    tone_max_chroma(&s.secondary_palette, 90.0, 95.0, 1.0)
                }
            } else if s.is_dark {
                25.0
            } else {
                90.0
            }
        })
        .marked_background()
        .background(move |s| {
            if is_phone(s) {
                this.highest_surface(s)
            } else {
                this.surface_container_high()
            }
        })
        .tone_delta_pair_opt(move |s| {
            if is_watch(s) {
                Some(tdp(
                    this.secondary_container(),
                    this.secondary_dim().expect("secondary_dim of a 2025 spec"),
                    10.0,
                    TonePolarity::Darker,
                    true,
                    Some(DeltaConstraint::Farther),
                ))
            } else {
                None
            }
        })
        .contrast_curve_opt(|s| {
            if is_phone(s) {
                if s.contrast_level > 0.0 {
                    Some(curve(1.5))
                } else {
                    None
                }
            } else {
                Some(cc(1.0, 1.0, 3.0, 4.5))
            }
        })
        .build();
    extend_spec_version(spec2021::secondary_container(this), V2025, color2025)
}

pub(super) fn on_secondary_container(this: Sp) -> DynamicColor {
    let color2025 = dc("on_secondary_container", |s| s.secondary_palette)
        .background(move |_| this.secondary_container())
        .contrast_curve(|s| {
            if is_phone(s) {
                curve(6.0)
            } else {
                cc(3.0, 7.0, 7.0, 11.0)
            }
        })
        .build();
    extend_spec_version(spec2021::on_secondary_container(this), V2025, color2025)
}

pub(super) fn secondary_fixed(this: Sp) -> DynamicColor {
    let color2025 = dc("secondary_fixed", |s| s.secondary_palette)
        .tone(move |s| {
            if is_watch(s) {
                return if s.variant == Variant::Neutral {
                    90.0
                } else {
                    main_tone(&s.secondary_palette, 90.0)
                };
            }
            this.secondary_container().get_tone(&fixed_scheme(s))
        })
        .marked_background()
        .background(move |s| {
            if is_phone(s) {
                this.highest_surface(s)
            } else {
                this.surface_container_high()
            }
        })
        .contrast_curve_opt(|s| {
            if is_phone(s) {
                if s.contrast_level > 0.0 {
                    Some(curve(1.5))
                } else {
                    None
                }
            } else {
                Some(cc(7.0, 7.0, 7.0, 7.0))
            }
        })
        .build();
    extend_spec_version(spec2021::secondary_fixed(this), V2025, color2025)
}

pub(super) fn secondary_fixed_dim(this: Sp) -> DynamicColor {
    let color2025 = dc("secondary_fixed_dim", |s| s.secondary_palette)
        .tone(move |s| {
            if is_watch(s) {
                if s.variant == Variant::Neutral {
                    85.0
                } else {
                    dim_tone(&s.secondary_palette, 90.0)
                }
            } else {
                this.secondary_fixed().get_tone(s)
            }
        })
        .marked_background()
        .background_opt(move |s| {
            if is_watch(s) {
                Some(this.surface_container_high())
            } else {
                None
            }
        })
        .contrast_curve_opt(|s| {
            if is_watch(s) {
                Some(cc(4.5, 4.5, 4.5, 4.5))
            } else {
                None
            }
        })
        .tone_delta_pair_opt(move |s| {
            if is_watch(s) {
                None
            } else {
                Some(tdp(
                    this.secondary_fixed_dim(),
                    this.secondary_fixed(),
                    5.0,
                    TonePolarity::Darker,
                    true,
                    Some(DeltaConstraint::Exact),
                ))
            }
        })
        .build();
    extend_spec_version(spec2021::secondary_fixed_dim(this), V2025, color2025)
}

pub(super) fn on_secondary_fixed(this: Sp) -> DynamicColor {
    let color2025 = dc("on_secondary_fixed", |s| s.secondary_palette)
        .background(move |_| this.secondary_fixed_dim())
        .second_background_opt(move |s| {
            if is_watch(s) {
                Some(this.secondary_fixed())
            } else {
                None
            }
        })
        .contrast_curve(|s| {
            if is_watch(s) {
                cc(4.5, 7.0, 11.0, 21.0)
            } else {
                curve(7.0)
            }
        })
        .build();
    extend_spec_version(spec2021::on_secondary_fixed(this), V2025, color2025)
}

pub(super) fn on_secondary_fixed_variant(this: Sp) -> DynamicColor {
    let color2025 = dc("on_secondary_fixed_variant", |s| s.secondary_palette)
        .tone(move |s| {
            if is_watch(s) {
                30.0
            } else {
                this.secondary_fixed_dim().get_tone(s)
            }
        })
        .background(move |_| this.secondary_fixed_dim())
        .second_background_opt(move |s| {
            if is_watch(s) {
                Some(this.secondary_fixed())
            } else {
                None
            }
        })
        .contrast_curve(|s| {
            if is_watch(s) {
                cc(3.0, 4.5, 7.0, 11.0)
            } else {
                curve(4.5)
            }
        })
        .build();
    extend_spec_version(spec2021::on_secondary_fixed_variant(this), V2025, color2025)
}

// Tertiaries [T].

pub(super) fn tertiary(this: Sp) -> DynamicColor {
    let color2025 = dc("tertiary", |s| s.tertiary_palette)
        .tone(|s| {
            if is_watch(s) {
                main_tone(
                    &s.tertiary_palette,
                    if s.variant == Variant::TonalSpot {
                        90.0
                    } else {
                        100.0
                    },
                )
            } else if s.variant == Variant::Expressive || s.variant == Variant::Vibrant {
                tone_max_chroma(
                    &s.tertiary_palette,
                    0.0,
                    if Hct::is_cyan(s.tertiary_palette.hue) {
                        88.0
                    } else if s.is_dark {
                        98.0
                    } else {
                        100.0
                    },
                    1.0,
                )
            } else {
                // Neutral and tonal spot.
                if s.is_dark {
                    tone_max_chroma(&s.tertiary_palette, 0.0, 98.0, 1.0)
                } else {
                    t_max_c(&s.tertiary_palette)
                }
            }
        })
        .marked_background()
        .background(move |s| {
            if is_phone(s) {
                this.highest_surface(s)
            } else {
                this.surface_container_high()
            }
        })
        .contrast_curve(|s| if is_phone(s) { curve(4.5) } else { curve(7.0) })
        .tone_delta_pair_opt(move |s| {
            if is_phone(s) {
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
    extend_spec_version(spec2021::tertiary(this), V2025, color2025)
}

pub(super) fn tertiary_dim(this: Sp) -> DynamicColor {
    dc("tertiary_dim", |s| s.tertiary_palette)
        .tone(|s| {
            if is_watch(s) {
                dim_tone(
                    &s.tertiary_palette,
                    if s.variant == Variant::TonalSpot {
                        90.0
                    } else {
                        100.0
                    },
                )
            } else if s.variant == Variant::TonalSpot {
                tone_max_chroma(&s.tertiary_palette, 0.0, 90.0, 1.0)
            } else {
                t_max_c(&s.tertiary_palette)
            }
        })
        .marked_background()
        .background(move |_| this.surface_container_high())
        .contrast_curve(|s| {
            if is_watch(s) {
                cc(4.5, 4.5, 4.5, 4.5)
            } else {
                curve(4.5)
            }
        })
        .tone_delta_pair_opt(move |s| {
            if is_watch(s) {
                None
            } else {
                Some(tdp(
                    this.tertiary_dim().expect("tertiary_dim of a 2025 spec"),
                    this.tertiary(),
                    5.0,
                    TonePolarity::Darker,
                    true,
                    Some(DeltaConstraint::Farther),
                ))
            }
        })
        .build()
}

pub(super) fn on_tertiary(this: Sp) -> DynamicColor {
    let color2025 = dc("on_tertiary", |s| s.tertiary_palette)
        .background(move |s| {
            if is_phone(s) {
                this.tertiary()
            } else {
                this.tertiary_dim().expect("tertiary_dim of a 2025 spec")
            }
        })
        .contrast_curve(|s| if is_phone(s) { curve(6.0) } else { curve(7.0) })
        .build();
    extend_spec_version(spec2021::on_tertiary(this), V2025, color2025)
}

pub(super) fn tertiary_container(this: Sp) -> DynamicColor {
    let color2025 = dc("tertiary_container", |s| s.tertiary_palette)
        .tone(|s| {
            if is_watch(s) {
                container_tone(
                    &s.tertiary_palette,
                    if s.variant == Variant::TonalSpot {
                        90.0
                    } else {
                        100.0
                    },
                )
            } else if s.variant == Variant::Neutral {
                if s.is_dark {
                    tone_max_chroma(&s.tertiary_palette, 0.0, 93.0, 1.0)
                } else {
                    tone_max_chroma(&s.tertiary_palette, 0.0, 96.0, 1.0)
                }
            } else if s.variant == Variant::TonalSpot {
                tone_max_chroma(
                    &s.tertiary_palette,
                    0.0,
                    if s.is_dark { 93.0 } else { 100.0 },
                    1.0,
                )
            } else if s.variant == Variant::Expressive {
                tone_max_chroma(
                    &s.tertiary_palette,
                    75.0,
                    if Hct::is_cyan(s.tertiary_palette.hue) {
                        88.0
                    } else if s.is_dark {
                        93.0
                    } else {
                        100.0
                    },
                    1.0,
                )
            } else {
                // Vibrant.
                if s.is_dark {
                    tone_max_chroma(&s.tertiary_palette, 0.0, 93.0, 1.0)
                } else {
                    tone_max_chroma(&s.tertiary_palette, 72.0, 100.0, 1.0)
                }
            }
        })
        .marked_background()
        .background(move |s| {
            if is_phone(s) {
                this.highest_surface(s)
            } else {
                this.surface_container_high()
            }
        })
        .contrast_curve_opt(|s| {
            if is_phone(s) {
                if s.contrast_level > 0.0 {
                    Some(curve(1.5))
                } else {
                    None
                }
            } else {
                Some(cc(1.0, 1.0, 3.0, 4.5))
            }
        })
        .build();
    extend_spec_version(spec2021::tertiary_container(this), V2025, color2025)
}

pub(super) fn on_tertiary_container(this: Sp) -> DynamicColor {
    let color2025 = dc("on_tertiary_container", |s| s.tertiary_palette)
        .background(move |_| this.tertiary_container())
        .contrast_curve(|s| {
            if is_phone(s) {
                curve(6.0)
            } else {
                cc(3.0, 7.0, 7.0, 11.0)
            }
        })
        .build();
    extend_spec_version(spec2021::on_tertiary_container(this), V2025, color2025)
}

pub(super) fn tertiary_fixed(this: Sp) -> DynamicColor {
    let color2025 = dc("tertiary_fixed", |s| s.tertiary_palette)
        .tone(move |s| {
            if is_watch(s) {
                return main_tone(
                    &s.tertiary_palette,
                    if s.variant == Variant::TonalSpot {
                        90.0
                    } else {
                        100.0
                    },
                );
            }
            this.tertiary_container().get_tone(&fixed_scheme(s))
        })
        .marked_background()
        .background(move |s| {
            if is_phone(s) {
                this.highest_surface(s)
            } else {
                this.surface_container_high()
            }
        })
        .contrast_curve_opt(|s| {
            if is_phone(s) {
                if s.contrast_level > 0.0 {
                    Some(curve(1.5))
                } else {
                    None
                }
            } else {
                Some(cc(7.0, 7.0, 7.0, 7.0))
            }
        })
        .build();
    extend_spec_version(spec2021::tertiary_fixed(this), V2025, color2025)
}

pub(super) fn tertiary_fixed_dim(this: Sp) -> DynamicColor {
    let color2025 = dc("tertiary_fixed_dim", |s| s.tertiary_palette)
        .tone(move |s| {
            if is_watch(s) {
                dim_tone(
                    &s.tertiary_palette,
                    if s.variant == Variant::TonalSpot {
                        90.0
                    } else {
                        100.0
                    },
                )
            } else {
                this.tertiary_fixed().get_tone(s)
            }
        })
        .marked_background()
        .background_opt(move |s| {
            if is_watch(s) {
                Some(this.surface_container_high())
            } else {
                None
            }
        })
        .contrast_curve_opt(|s| {
            if is_watch(s) {
                Some(cc(4.5, 4.5, 4.5, 4.5))
            } else {
                None
            }
        })
        .tone_delta_pair_opt(move |s| {
            if is_watch(s) {
                None
            } else {
                Some(tdp(
                    this.tertiary_fixed_dim(),
                    this.tertiary_fixed(),
                    5.0,
                    TonePolarity::Darker,
                    true,
                    Some(DeltaConstraint::Exact),
                ))
            }
        })
        .build();
    extend_spec_version(spec2021::tertiary_fixed_dim(this), V2025, color2025)
}

pub(super) fn on_tertiary_fixed(this: Sp) -> DynamicColor {
    let color2025 = dc("on_tertiary_fixed", |s| s.tertiary_palette)
        .background(move |_| this.tertiary_fixed_dim())
        .second_background_opt(move |s| {
            if is_watch(s) {
                Some(this.tertiary_fixed())
            } else {
                None
            }
        })
        .contrast_curve(|s| {
            if is_watch(s) {
                cc(4.5, 7.0, 11.0, 21.0)
            } else {
                curve(7.0)
            }
        })
        .build();
    extend_spec_version(spec2021::on_tertiary_fixed(this), V2025, color2025)
}

pub(super) fn on_tertiary_fixed_variant(this: Sp) -> DynamicColor {
    let color2025 = dc("on_tertiary_fixed_variant", |s| s.tertiary_palette)
        .tone(move |s| {
            if is_watch(s) {
                30.0
            } else {
                this.tertiary_fixed_dim().get_tone(s)
            }
        })
        .background(move |_| this.tertiary_fixed_dim())
        .second_background_opt(move |s| {
            if is_watch(s) {
                Some(this.tertiary_fixed())
            } else {
                None
            }
        })
        .contrast_curve(|s| {
            if is_watch(s) {
                cc(3.0, 4.5, 7.0, 11.0)
            } else {
                curve(4.5)
            }
        })
        .build();
    extend_spec_version(spec2021::on_tertiary_fixed_variant(this), V2025, color2025)
}

// Errors [E].

pub(super) fn error(this: Sp) -> DynamicColor {
    let color2025 = dc("error", |s| s.error_palette)
        .tone(|s| {
            if is_phone(s) {
                if s.is_dark {
                    tone_min_chroma(&s.error_palette, 0.0, 98.0)
                } else {
                    t_max_c(&s.error_palette)
                }
            } else {
                let starting_tone = DynamicColor::foreground_tone(25.0, 7.0);
                find_desired_chroma_by_tone(
                    s.error_palette.hue,
                    s.error_palette.chroma,
                    starting_tone,
                    100.0,
                )
            }
        })
        .marked_background()
        .background(move |s| {
            if is_phone(s) {
                this.highest_surface(s)
            } else {
                this.surface_container_high()
            }
        })
        .contrast_curve(|s| {
            if is_phone(s) {
                curve(4.5)
            } else {
                cc(3.0, 7.0, 7.0, 7.0)
            }
        })
        .tone_delta_pair_opt(move |s| {
            if is_phone(s) {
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
    extend_spec_version(spec2021::error(this), V2025, color2025)
}

pub(super) fn error_dim(this: Sp) -> DynamicColor {
    dc("error_dim", |s| s.error_palette)
        .tone(|s| t_min_c(&s.error_palette))
        .marked_background()
        .background(move |_| this.surface_container_high())
        .contrast_curve(|_| curve(4.5))
        .tone_delta_pair(move |_| {
            tdp(
                this.error_dim().expect("error_dim of a 2025 spec"),
                this.error(),
                5.0,
                TonePolarity::Darker,
                true,
                Some(DeltaConstraint::Farther),
            )
        })
        .build()
}

pub(super) fn on_error(this: Sp) -> DynamicColor {
    let color2025 = dc("on_error", |s| s.error_palette)
        .background(move |s| {
            if is_phone(s) {
                this.error()
            } else {
                this.error_dim().expect("error_dim of a 2025 spec")
            }
        })
        .contrast_curve(|s| {
            if is_phone(s) {
                curve(6.0)
            } else {
                cc(4.5, 7.0, 11.0, 21.0)
            }
        })
        .build();
    extend_spec_version(spec2021::on_error(this), V2025, color2025)
}

pub(super) fn error_container(this: Sp) -> DynamicColor {
    let color2025 = dc("error_container", |s| s.error_palette)
        .tone(|s| {
            if is_watch(s) {
                30.0
            } else if s.is_dark {
                tone_min_chroma(&s.error_palette, 30.0, 93.0)
            } else {
                tone_max_chroma(&s.error_palette, 0.0, 90.0, 1.0)
            }
        })
        .marked_background()
        .background(move |s| {
            if is_phone(s) {
                this.highest_surface(s)
            } else {
                this.surface_container_high()
            }
        })
        .tone_delta_pair_opt(move |s| {
            if is_watch(s) {
                Some(tdp(
                    this.error_container(),
                    this.error_dim().expect("error_dim of a 2025 spec"),
                    10.0,
                    TonePolarity::Darker,
                    true,
                    Some(DeltaConstraint::Farther),
                ))
            } else {
                None
            }
        })
        .contrast_curve_opt(|s| {
            if is_phone(s) {
                if s.contrast_level > 0.0 {
                    Some(curve(1.5))
                } else {
                    None
                }
            } else {
                Some(cc(1.0, 1.0, 3.0, 4.5))
            }
        })
        .build();
    extend_spec_version(spec2021::error_container(this), V2025, color2025)
}

pub(super) fn on_error_container(this: Sp) -> DynamicColor {
    let color2025 = dc("on_error_container", |s| s.error_palette)
        .background(move |_| this.error_container())
        .contrast_curve(|s| {
            if is_phone(s) {
                curve(4.5)
            } else {
                cc(3.0, 7.0, 7.0, 11.0)
            }
        })
        .build();
    extend_spec_version(spec2021::on_error_container(this), V2025, color2025)
}

// Remapped colours.

pub(super) fn surface_variant(this: Sp) -> DynamicColor {
    let mut color2025 = this.surface_container_highest();
    color2025.name = "surface_variant".to_string();
    extend_spec_version(spec2021::surface_variant(this), V2025, color2025)
}

pub(super) fn surface_tint(this: Sp) -> DynamicColor {
    let mut color2025 = this.primary();
    color2025.name = "surface_tint".to_string();
    extend_spec_version(spec2021::surface_tint(this), V2025, color2025)
}

pub(super) fn background(this: Sp) -> DynamicColor {
    let mut color2025 = this.surface();
    color2025.name = "background".to_string();
    extend_spec_version(spec2021::background(this), V2025, color2025)
}

pub(super) fn on_background(this: Sp) -> DynamicColor {
    let mut color2025 = this.on_surface();
    color2025.name = "on_background".to_string();
    color2025.tone = std::sync::Arc::new(move |s: &DynamicScheme| {
        if is_watch(s) {
            100.0
        } else {
            this.on_surface().get_tone(s)
        }
    });
    extend_spec_version(spec2021::on_background(this), V2025, color2025)
}

// The 2025 palette delegate (`DynamicSchemePalettesDelegateImpl2025`).

fn is_watch_blue_hue(source: &Hct) -> bool {
    250.0 <= source.hue() && source.hue() <= 270.0
}

fn expressive_neutral_hue(source: &Hct, platform: Platform) -> f64 {
    if platform == Platform::Watch {
        return DynamicScheme::get_rotated_hue(
            source,
            &[0.0, 21.0, 51.0, 121.0, 151.0, 191.0, 271.0, 321.0, 360.0],
            &[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 10.0, 0.0, 0.0],
        );
    }
    DynamicScheme::get_rotated_hue(
        source,
        &[0.0, 71.0, 124.0, 253.0, 278.0, 300.0, 360.0],
        &[10.0, 0.0, 10.0, 0.0, 10.0, 0.0],
    )
}

fn expressive_neutral_chroma(source: &Hct, is_dark: bool, platform: Platform) -> f64 {
    let neutral_hue = expressive_neutral_hue(source, platform);
    if platform == Platform::Phone {
        if is_dark {
            if Hct::is_yellow(neutral_hue) {
                6.0
            } else {
                14.0
            }
        } else {
            18.0
        }
    } else {
        12.0
    }
}

fn vibrant_neutral_hue(source: &Hct, platform: Platform) -> f64 {
    if platform == Platform::Watch {
        return DynamicScheme::get_rotated_hue(
            source,
            &[0.0, 41.0, 61.0, 101.0, 131.0, 181.0, 251.0, 301.0, 360.0],
            &[-14.0, 0.0, 355.0, 357.0, 0.0, 3.0, 10.0, 331.0, 331.0],
        );
    }
    DynamicScheme::get_rotated_hue(
        source,
        &[0.0, 38.0, 105.0, 140.0, 333.0, 360.0],
        &[-14.0, 10.0, -14.0, 10.0, -14.0],
    )
}

fn vibrant_neutral_chroma(source: &Hct, platform: Platform) -> f64 {
    if platform == Platform::Phone || is_watch_blue_hue(source) {
        28.0
    } else {
        20.0
    }
}

pub(super) fn get_primary_palette(
    variant: Variant,
    source: &Hct,
    is_dark: bool,
    platform: Platform,
    contrast_level: f64,
) -> TonalPalette {
    match variant {
        Variant::Neutral => TonalPalette::from_hue_and_chroma(
            source.hue(),
            if platform == Platform::Phone {
                if Hct::is_blue(source.hue()) {
                    12.0
                } else {
                    8.0
                }
            } else if is_watch_blue_hue(source) {
                16.0
            } else {
                12.0
            },
        ),
        Variant::TonalSpot => TonalPalette::from_hue_and_chroma(
            source.hue(),
            if platform == Platform::Phone && is_dark {
                26.0
            } else {
                32.0
            },
        ),
        Variant::Expressive => TonalPalette::from_hue_and_chroma(
            source.hue(),
            if platform == Platform::Phone {
                if is_dark { 36.0 } else { 48.0 }
            } else {
                40.0
            },
        ),
        Variant::Vibrant => TonalPalette::from_hue_and_chroma(
            source.hue(),
            if platform == Platform::Phone {
                74.0
            } else {
                48.0
            },
        ),
        Variant::Content if platform == Platform::Watch => {
            TonalPalette::from_hue_and_chroma(source.hue(), source.chroma())
        }
        _ => spec2021::get_primary_palette(variant, source, is_dark, platform, contrast_level),
    }
}

pub(super) fn get_secondary_palette(
    variant: Variant,
    source: &Hct,
    is_dark: bool,
    platform: Platform,
    contrast_level: f64,
) -> TonalPalette {
    match variant {
        Variant::Neutral => TonalPalette::from_hue_and_chroma(
            source.hue(),
            if platform == Platform::Phone {
                if Hct::is_blue(source.hue()) { 6.0 } else { 4.0 }
            } else if is_watch_blue_hue(source) {
                10.0
            } else {
                6.0
            },
        ),
        Variant::TonalSpot => TonalPalette::from_hue_and_chroma(source.hue(), 16.0),
        Variant::Expressive => TonalPalette::from_hue_and_chroma(
            if platform == Platform::Watch {
                DynamicScheme::get_rotated_hue(
                    source,
                    &[0.0, 21.0, 51.0, 121.0, 151.0, 191.0, 271.0, 321.0, 360.0],
                    &[
                        204.0, 175.0, 155.0, 150.0, 204.0, 260.0, 204.0, 204.0, 204.0,
                    ],
                )
            } else {
                DynamicScheme::get_rotated_hue(
                    source,
                    &[0.0, 105.0, 140.0, 204.0, 253.0, 278.0, 300.0, 333.0, 360.0],
                    &[-160.0, 155.0, -100.0, 96.0, -96.0, -156.0, -165.0, -160.0],
                )
            },
            if platform == Platform::Phone {
                if is_dark { 16.0 } else { 24.0 }
            } else {
                24.0
            },
        ),
        Variant::Vibrant => TonalPalette::from_hue_and_chroma(
            if platform == Platform::Watch {
                DynamicScheme::get_rotated_hue(
                    source,
                    &[0.0, 41.0, 61.0, 101.0, 131.0, 181.0, 251.0, 301.0, 360.0],
                    &[-14.0, 0.0, 355.0, 357.0, 0.0, 3.0, 10.0, 331.0, 331.0],
                )
            } else {
                DynamicScheme::get_rotated_hue(
                    source,
                    &[0.0, 38.0, 105.0, 140.0, 333.0, 360.0],
                    &[-14.0, 10.0, -14.0, 10.0, -14.0],
                )
            },
            if platform == Platform::Phone {
                56.0
            } else {
                36.0
            },
        ),
        Variant::Content if platform == Platform::Watch => TonalPalette::from_hue_and_chroma(
            source.hue(),
            clamp_double(16.0, 36.0, source.chroma() * 0.5),
        ),
        _ => spec2021::get_secondary_palette(variant, source, is_dark, platform, contrast_level),
    }
}

pub(super) fn get_tertiary_palette(
    variant: Variant,
    source: &Hct,
    is_dark: bool,
    platform: Platform,
    contrast_level: f64,
) -> TonalPalette {
    match variant {
        Variant::Neutral => TonalPalette::from_hue_and_chroma(
            if platform == Platform::Watch {
                DynamicScheme::get_rotated_hue(
                    source,
                    &[0.0, 41.0, 61.0, 101.0, 131.0, 181.0, 250.0, 270.0, 360.0],
                    &[25.0, 25.0, 26.0, 25.0, -39.0, 25.0, 28.0, 25.0, 25.0],
                )
            } else {
                DynamicScheme::get_rotated_hue(
                    source,
                    &[0.0, 38.0, 105.0, 161.0, 204.0, 278.0, 333.0, 360.0],
                    &[-32.0, 26.0, 10.0, -39.0, 24.0, -15.0, -32.0],
                )
            },
            if platform == Platform::Phone {
                20.0
            } else {
                36.0
            },
        ),
        Variant::TonalSpot => TonalPalette::from_hue_and_chroma(
            if platform == Platform::Watch {
                DynamicScheme::get_rotated_hue(
                    source,
                    &[0.0, 40.0, 101.0, 210.0, 301.0, 360.0],
                    &[-32.0, 32.0, -32.0, 32.0, -32.0, -32.0],
                )
            } else {
                DynamicScheme::get_rotated_hue(
                    source,
                    &[0.0, 20.0, 71.0, 161.0, 333.0, 360.0],
                    &[-40.0, 48.0, -32.0, 40.0, -32.0],
                )
            },
            if platform == Platform::Phone {
                28.0
            } else {
                32.0
            },
        ),
        Variant::Expressive => TonalPalette::from_hue_and_chroma(
            if platform == Platform::Watch {
                DynamicScheme::get_rotated_hue(
                    source,
                    &[0.0, 21.0, 51.0, 121.0, 151.0, 191.0, 271.0, 321.0, 360.0],
                    &[
                        200.0, 200.0, 160.0, 169.0, 200.0, 220.0, 200.0, 200.0, 200.0,
                    ],
                )
            } else {
                DynamicScheme::get_rotated_hue(
                    source,
                    &[0.0, 105.0, 140.0, 204.0, 253.0, 278.0, 300.0, 333.0, 360.0],
                    &[-165.0, 160.0, -105.0, 101.0, -101.0, -160.0, -170.0, -165.0],
                )
            },
            48.0,
        ),
        Variant::Vibrant => TonalPalette::from_hue_and_chroma(
            if platform == Platform::Watch {
                DynamicScheme::get_rotated_hue(
                    source,
                    &[0.0, 41.0, 61.0, 101.0, 131.0, 181.0, 251.0, 301.0, 360.0],
                    &[-72.0, 55.0, 45.0, 50.0, 55.0, 50.0, 62.0, 303.0, 303.0],
                )
            } else {
                DynamicScheme::get_rotated_hue(
                    source,
                    &[0.0, 38.0, 71.0, 105.0, 140.0, 161.0, 253.0, 333.0, 360.0],
                    &[-72.0, 35.0, 24.0, -24.0, 62.0, 50.0, 62.0, -72.0],
                )
            },
            if platform == Platform::Phone {
                56.0
            } else {
                48.0
            },
        ),
        Variant::Content if platform == Platform::Watch => TonalPalette::from_hue_and_chroma(
            DynamicScheme::get_rotated_hue(
                source,
                &[0.0, 40.0, 101.0, 210.0, 301.0, 360.0],
                &[-32.0, 32.0, -32.0, 32.0, -32.0, -32.0],
            ),
            source.chroma(),
        ),
        _ => spec2021::get_tertiary_palette(variant, source, is_dark, platform, contrast_level),
    }
}

pub(super) fn get_neutral_palette(
    variant: Variant,
    source: &Hct,
    is_dark: bool,
    platform: Platform,
    contrast_level: f64,
) -> TonalPalette {
    match variant {
        Variant::Neutral => TonalPalette::from_hue_and_chroma(
            source.hue(),
            if platform == Platform::Phone {
                1.4
            } else {
                6.0
            },
        ),
        Variant::TonalSpot => TonalPalette::from_hue_and_chroma(
            source.hue(),
            if platform == Platform::Phone {
                5.0
            } else {
                10.0
            },
        ),
        Variant::Expressive => TonalPalette::from_hue_and_chroma(
            expressive_neutral_hue(source, platform),
            expressive_neutral_chroma(source, is_dark, platform),
        ),
        Variant::Vibrant => TonalPalette::from_hue_and_chroma(
            vibrant_neutral_hue(source, platform),
            vibrant_neutral_chroma(source, platform),
        ),
        Variant::Content if platform == Platform::Watch => TonalPalette::from_hue_and_chroma(
            source.hue(),
            clamp_double(6.0, 20.0, source.chroma() * 0.333),
        ),
        _ => spec2021::get_neutral_palette(variant, source, is_dark, platform, contrast_level),
    }
}

pub(super) fn get_neutral_variant_palette(
    variant: Variant,
    source: &Hct,
    is_dark: bool,
    platform: Platform,
    contrast_level: f64,
) -> TonalPalette {
    if platform == Platform::Watch {
        return match variant {
            Variant::Neutral
            | Variant::TonalSpot
            | Variant::Expressive
            | Variant::Vibrant
            | Variant::Content => {
                get_neutral_palette(variant, source, is_dark, platform, contrast_level)
            }
            _ => spec2021::get_neutral_variant_palette(
                variant,
                source,
                is_dark,
                platform,
                contrast_level,
            ),
        };
    }
    match variant {
        Variant::Neutral => TonalPalette::from_hue_and_chroma(
            source.hue(),
            (if platform == Platform::Phone {
                1.4
            } else {
                6.0
            }) * 2.2,
        ),
        Variant::TonalSpot => TonalPalette::from_hue_and_chroma(
            source.hue(),
            (if platform == Platform::Phone {
                5.0
            } else {
                10.0
            }) * 1.7,
        ),
        Variant::Expressive => {
            let neutral_hue = expressive_neutral_hue(source, platform);
            let neutral_chroma = expressive_neutral_chroma(source, is_dark, platform);
            TonalPalette::from_hue_and_chroma(
                neutral_hue,
                neutral_chroma
                    * (if (105.0..125.0).contains(&neutral_hue) {
                        1.6
                    } else {
                        2.3
                    }),
            )
        }
        Variant::Vibrant => {
            let neutral_hue = vibrant_neutral_hue(source, platform);
            let neutral_chroma = vibrant_neutral_chroma(source, platform);
            TonalPalette::from_hue_and_chroma(neutral_hue, neutral_chroma * 1.29)
        }
        _ => spec2021::get_neutral_variant_palette(
            variant,
            source,
            is_dark,
            platform,
            contrast_level,
        ),
    }
}

pub(super) fn get_error_palette(
    variant: Variant,
    source: &Hct,
    is_dark: bool,
    platform: Platform,
    contrast_level: f64,
) -> Option<TonalPalette> {
    let error_hue = DynamicScheme::get_piecewise_hue(
        source,
        &[0.0, 3.0, 13.0, 23.0, 33.0, 43.0, 153.0, 273.0, 360.0],
        &[12.0, 22.0, 32.0, 12.0, 22.0, 32.0, 22.0, 12.0],
    );
    match variant {
        Variant::Neutral => Some(TonalPalette::from_hue_and_chroma(
            error_hue,
            if platform == Platform::Phone {
                50.0
            } else {
                40.0
            },
        )),
        Variant::TonalSpot => Some(TonalPalette::from_hue_and_chroma(
            error_hue,
            if platform == Platform::Phone {
                60.0
            } else {
                48.0
            },
        )),
        Variant::Expressive => Some(TonalPalette::from_hue_and_chroma(
            error_hue,
            if platform == Platform::Phone {
                64.0
            } else {
                48.0
            },
        )),
        Variant::Vibrant => Some(TonalPalette::from_hue_and_chroma(
            error_hue,
            if platform == Platform::Phone {
                80.0
            } else {
                48.0
            },
        )),
        Variant::Content if platform == Platform::Watch => Some(TonalPalette::from_hue_and_chroma(
            error_hue,
            source.chroma().max(40.0),
        )),
        _ => spec2021::get_error_palette(variant, source, is_dark, platform, contrast_level),
    }
}
