//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/palettes/tonal_palette.ts, core_palette.ts, core_palettes.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.
//!
//! PORT: `TonalPalette` keeps no tone cache (the values are the same);
//! upstream's `KeyColor` class is [`KeyColor`].

use crate::hct::Hct;
use crate::utils::math::js_round;

/// The tones of one hue and chroma.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TonalPalette {
    pub hue: f64,
    pub chroma: f64,
    pub key_color: Hct,
}

impl TonalPalette {
    /// The palette of a colour's hue and chroma.
    pub fn from_int(argb: u32) -> TonalPalette {
        TonalPalette::from_hct(Hct::from_int(argb))
    }
    /// The palette of an HCT's hue and chroma, with it as the key colour.
    pub fn from_hct(hct: Hct) -> TonalPalette {
        TonalPalette {
            hue: hct.hue(),
            chroma: hct.chroma(),
            key_color: hct,
        }
    }
    /// The palette of a hue and chroma (key colour by [`KeyColor`]).
    pub fn from_hue_and_chroma(hue: f64, chroma: f64) -> TonalPalette {
        let key_color = KeyColor::new(hue, chroma).create();
        TonalPalette {
            hue,
            chroma,
            key_color,
        }
    }
    /// ARGB at that tone.
    pub fn tone(&self, tone: f64) -> u32 {
        if tone == 99.0 && Hct::is_yellow(self.hue) {
            average_argb(self.tone(98.0), self.tone(100.0))
        } else {
            Hct::from(self.hue, self.chroma, tone).to_int()
        }
    }
    /// HCT at that tone.
    pub fn get_hct(&self, tone: f64) -> Hct {
        Hct::from_int(self.tone(tone))
    }
}

fn average_argb(argb1: u32, argb2: u32) -> u32 {
    let red1 = (argb1 >> 16) & 0xff;
    let green1 = (argb1 >> 8) & 0xff;
    let blue1 = argb1 & 0xff;
    let red2 = (argb2 >> 16) & 0xff;
    let green2 = (argb2 >> 8) & 0xff;
    let blue2 = argb2 & 0xff;
    let red = js_round(f64::from(red1 + red2) / 2.0) as u32;
    let green = js_round(f64::from(green1 + green2) / 2.0) as u32;
    let blue = js_round(f64::from(blue1 + blue2) / 2.0) as u32;
    0xff00_0000 | ((red & 255) << 16) | ((green & 255) << 8) | (blue & 255)
}

/// Upstream `KeyColor`: the key colour of a hue and requested chroma.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyColor {
    pub hue: f64,
    pub requested_chroma: f64,
}

impl KeyColor {
    const MAX_CHROMA_VALUE: f64 = 200.0;

    /// A key colour finder.
    pub fn new(hue: f64, requested_chroma: f64) -> KeyColor {
        KeyColor {
            hue,
            requested_chroma,
        }
    }
    /// The colour closest to tone 50 with the requested chroma (or the most
    /// chroma the hue allows), by upstream's binary search.
    pub fn create(&self) -> Hct {
        // Pivot around T50 because T50 has the most chroma available, on
        // average. Thus it is most likely to have a direct answer.
        const PIVOT_TONE: i32 = 50;
        const TONE_STEP_SIZE: i32 = 1;
        // Epsilon to accept values slightly higher than the requested chroma.
        const EPSILON: f64 = 0.01;

        // Cache that maps tone to max chroma to avoid duplicated HCT
        // calculation (it does not change any result).
        let mut chroma_cache: [Option<f64>; 102] = [None; 102];
        let mut max_chroma = |tone: i32| -> f64 {
            let slot = &mut chroma_cache[tone as usize];
            *slot.get_or_insert_with(|| {
                Hct::from(self.hue, Self::MAX_CHROMA_VALUE, f64::from(tone)).chroma()
            })
        };

        // Binary search to find the tone that can provide a chroma that is
        // closest to the requested chroma.
        let mut lower_tone = 0;
        let mut upper_tone = 100;
        while lower_tone < upper_tone {
            let mid_tone = (lower_tone + upper_tone) / 2;
            let is_ascending = max_chroma(mid_tone) < max_chroma(mid_tone + TONE_STEP_SIZE);
            let sufficient_chroma = max_chroma(mid_tone) >= self.requested_chroma - EPSILON;

            if sufficient_chroma {
                // Either range [lower_tone, mid_tone] or [mid_tone, upper_tone]
                // has the answer, so search in the range that is closer to the
                // pivot tone.
                if (lower_tone - PIVOT_TONE).abs() < (upper_tone - PIVOT_TONE).abs() {
                    upper_tone = mid_tone;
                } else {
                    if lower_tone == mid_tone {
                        return Hct::from(self.hue, self.requested_chroma, f64::from(lower_tone));
                    }
                    lower_tone = mid_tone;
                }
            } else {
                // As there is no sufficient chroma in the mid_tone, follow the
                // direction to the chroma peak.
                if is_ascending {
                    lower_tone = mid_tone + TONE_STEP_SIZE;
                } else {
                    // Keep mid_tone for potential chroma peak.
                    upper_tone = mid_tone;
                }
            }
        }

        Hct::from(self.hue, self.requested_chroma, f64::from(lower_tone))
    }
}

/// Upstream `CorePaletteColors`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CorePaletteColors {
    pub primary: u32,
    pub secondary: Option<u32>,
    pub tertiary: Option<u32>,
    pub neutral: Option<u32>,
    pub neutral_variant: Option<u32>,
    pub error: Option<u32>,
}

/// Upstream `CorePalette` (deprecated there, kept for its tests).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CorePalette {
    pub a1: TonalPalette,
    pub a2: TonalPalette,
    pub a3: TonalPalette,
    pub n1: TonalPalette,
    pub n2: TonalPalette,
    pub error: TonalPalette,
}

impl CorePalette {
    /// Upstream `CorePalette.of`.
    pub fn of(argb: u32) -> CorePalette {
        CorePalette::new(argb, false)
    }
    /// Upstream `CorePalette.contentOf`.
    pub fn content_of(argb: u32) -> CorePalette {
        CorePalette::new(argb, true)
    }
    /// Upstream `CorePalette.fromColors`.
    pub fn from_colors(colors: CorePaletteColors) -> CorePalette {
        CorePalette::create_palette_from_colors(false, colors)
    }
    /// Upstream `CorePalette.contentFromColors`.
    pub fn content_from_colors(colors: CorePaletteColors) -> CorePalette {
        CorePalette::create_palette_from_colors(true, colors)
    }

    // PORT: upstream tests the optional colours for truthiness, so a
    // `Some(0)` counts as absent.
    fn create_palette_from_colors(content: bool, colors: CorePaletteColors) -> CorePalette {
        let present = |color: Option<u32>| color.filter(|c| *c != 0);
        let mut palette = CorePalette::new(colors.primary, content);
        if let Some(secondary) = present(colors.secondary) {
            palette.a2 = CorePalette::new(secondary, content).a1;
        }
        if let Some(tertiary) = present(colors.tertiary) {
            palette.a3 = CorePalette::new(tertiary, content).a1;
        }
        if let Some(error) = present(colors.error) {
            palette.error = CorePalette::new(error, content).a1;
        }
        if let Some(neutral) = present(colors.neutral) {
            palette.n1 = CorePalette::new(neutral, content).n1;
        }
        if let Some(neutral_variant) = present(colors.neutral_variant) {
            palette.n2 = CorePalette::new(neutral_variant, content).n2;
        }
        palette
    }

    fn new(argb: u32, is_content: bool) -> CorePalette {
        let hct = Hct::from_int(argb);
        let hue = hct.hue();
        let chroma = hct.chroma();
        if is_content {
            CorePalette {
                a1: TonalPalette::from_hue_and_chroma(hue, chroma),
                a2: TonalPalette::from_hue_and_chroma(hue, chroma / 3.0),
                a3: TonalPalette::from_hue_and_chroma(hue + 60.0, chroma / 2.0),
                n1: TonalPalette::from_hue_and_chroma(hue, (chroma / 12.0).min(4.0)),
                n2: TonalPalette::from_hue_and_chroma(hue, (chroma / 6.0).min(8.0)),
                error: TonalPalette::from_hue_and_chroma(25.0, 84.0),
            }
        } else {
            CorePalette {
                a1: TonalPalette::from_hue_and_chroma(hue, chroma.max(48.0)),
                a2: TonalPalette::from_hue_and_chroma(hue, 16.0),
                a3: TonalPalette::from_hue_and_chroma(hue + 60.0, 24.0),
                n1: TonalPalette::from_hue_and_chroma(hue, 4.0),
                n2: TonalPalette::from_hue_and_chroma(hue, 8.0),
                error: TonalPalette::from_hue_and_chroma(25.0, 84.0),
            }
        }
    }
}

/// Upstream `CorePalettes`: the five palettes of a scheme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CorePalettes {
    pub primary: TonalPalette,
    pub secondary: TonalPalette,
    pub tertiary: TonalPalette,
    pub neutral: TonalPalette,
    pub neutral_variant: TonalPalette,
}
