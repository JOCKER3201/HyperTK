//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/score/score.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.

use crate::hct::Hct;
use crate::utils::math;

const TARGET_CHROMA: f64 = 48.0; // A1 Chroma
const WEIGHT_PROPORTION: f64 = 0.7;
const WEIGHT_CHROMA_ABOVE: f64 = 0.3;
const WEIGHT_CHROMA_BELOW: f64 = 0.1;
const CUTOFF_CHROMA: f64 = 5.0;
const CUTOFF_EXCITED_PROPORTION: f64 = 0.01;

/// Upstream `ScoreOptions` with its defaults (`SCORE_OPTION_DEFAULTS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScoreOptions {
    /// The most colours returned (default 4).
    pub desired: usize,
    /// Returned when no colour is suitable (default `0xff4285f4`).
    pub fallback_color_argb: u32,
    /// Leave out colours with too little chroma or use (default true).
    pub filter: bool,
}

impl Default for ScoreOptions {
    fn default() -> ScoreOptions {
        ScoreOptions {
            desired: 4,
            fallback_color_argb: 0xff42_85f4,
            filter: true,
        }
    }
}

/// Colours ranked by suitability as a theme's source, best first; never
/// empty (the fallback colour when nothing qualifies).
pub fn score(colors_to_population: &[(u32, u32)], options: ScoreOptions) -> Vec<u32> {
    let ScoreOptions {
        desired,
        fallback_color_argb,
        filter,
    } = options;

    // Get the HCT color for each ARGB value, while finding the per hue count
    // and total count.
    let mut colors_hct: Vec<Hct> = Vec::new();
    let mut hue_population = [0.0f64; 360];
    let mut population_sum = 0.0f64;
    for &(argb, population) in colors_to_population {
        let hct = Hct::from_int(argb);
        colors_hct.push(hct);
        let hue = hct.hue().floor() as usize;
        hue_population[hue] += f64::from(population);
        population_sum += f64::from(population);
    }

    // Hues with more usage in neighboring 30 degree slice get a larger number.
    let mut hue_excited_proportions = [0.0f64; 360];
    for hue in 0..360i32 {
        let proportion = hue_population[hue as usize] / population_sum;
        for i in (hue - 14)..(hue + 16) {
            let neighbor_hue = math::sanitize_degrees_int(i);
            hue_excited_proportions[neighbor_hue as usize] += proportion;
        }
    }

    // Scores each HCT color based on usage and chroma, while optionally
    // filtering out values that do not have enough chroma or usage.
    let mut scored_hct: Vec<(Hct, f64)> = Vec::new();
    for hct in colors_hct {
        let hue = math::sanitize_degrees_int(math::js_round(hct.hue()) as i32);
        let proportion = hue_excited_proportions[hue as usize];

        if filter && (hct.chroma() < CUTOFF_CHROMA || proportion <= CUTOFF_EXCITED_PROPORTION) {
            continue;
        }

        let proportion_score = proportion * 100.0 * WEIGHT_PROPORTION;
        let chroma_weight = if hct.chroma() < TARGET_CHROMA {
            WEIGHT_CHROMA_BELOW
        } else {
            WEIGHT_CHROMA_ABOVE
        };
        let chroma_score = (hct.chroma() - TARGET_CHROMA) * chroma_weight;
        let score = proportion_score + chroma_score;
        scored_hct.push((hct, score));
    }

    // Sorted so that colors with higher scores come first (a stable sort).
    scored_hct.sort_by(|a, b| {
        if a.1 > b.1 {
            std::cmp::Ordering::Less
        } else if a.1 < b.1 {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    });

    // Iterates through potential hue differences in degrees in order to
    // select the colors with the largest distribution of hues possible.
    // Starting at 90 degrees (maximum difference for 4 colors) then
    // decreasing down to a 15 degree minimum.
    let mut chosen_colors: Vec<Hct> = Vec::new();
    for difference_degrees in (15..=90).rev() {
        let difference_degrees = f64::from(difference_degrees);
        chosen_colors.clear();
        for &(hct, _) in &scored_hct {
            let duplicate_hue = chosen_colors.iter().any(|chosen| {
                math::difference_degrees(hct.hue(), chosen.hue()) < difference_degrees
            });
            if !duplicate_hue {
                chosen_colors.push(hct);
            }
            if chosen_colors.len() >= desired {
                break;
            }
        }
        if chosen_colors.len() >= desired {
            break;
        }
    }

    let mut colors: Vec<u32> = Vec::new();
    if chosen_colors.is_empty() {
        colors.push(fallback_color_argb);
    }
    for chosen_hct in chosen_colors {
        colors.push(chosen_hct.to_int());
    }
    colors
}
