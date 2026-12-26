//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/temperature/temperature_cache.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.
//!
//! PORT: the lazily computed lists are `OnceCell`s, so the cache is `!Sync`.
//! Upstream keys its temperature map by object identity; temperatures are
//! kept beside the colours in `temps_by_hct` (the 361 hues, then the input)
//! and looked up by colour, which gives the same value since a colour's
//! temperature is a function of the colour.

use std::cell::OnceCell;

use crate::hct::Hct;
use crate::utils::color as colors;
use crate::utils::math;

/// Colour temperature relations of one input colour.
#[derive(Debug)]
pub struct TemperatureCache {
    pub input: Hct,
    hcts_by_temp: OnceCell<Vec<Hct>>,
    hcts_by_hue: OnceCell<Vec<Hct>>,
    temps_by_hct: OnceCell<Vec<(Hct, f64)>>,
    input_relative_temperature: OnceCell<f64>,
    complement: OnceCell<Hct>,
}

impl TemperatureCache {
    /// A cache for `input`.
    pub fn new(input: Hct) -> TemperatureCache {
        TemperatureCache {
            input,
            hcts_by_temp: OnceCell::new(),
            hcts_by_hue: OnceCell::new(),
            temps_by_hct: OnceCell::new(),
            input_relative_temperature: OnceCell::new(),
            complement: OnceCell::new(),
        }
    }
    /// The 361 hues 0 to 360 at the input's chroma and tone (upstream
    /// `hctsByHue`).
    fn hcts_by_hue(&self) -> &[Hct] {
        self.hcts_by_hue.get_or_init(|| {
            (0..=360)
                .map(|hue| Hct::from(f64::from(hue), self.input.chroma(), self.input.tone()))
                .collect()
        })
    }

    /// Every colour of `hcts_by_hue` and then the input, with its raw
    /// temperature (upstream `tempsByHct`).
    fn temps_by_hct(&self) -> &[(Hct, f64)] {
        self.temps_by_hct.get_or_init(|| {
            let mut all_hcts = self.hcts_by_hue().to_vec();
            all_hcts.push(self.input);
            all_hcts
                .into_iter()
                .map(|hct| (hct, TemperatureCache::raw_temperature(&hct)))
                .collect()
        })
    }

    /// The raw temperature of a colour of this cache.
    fn temp_of(&self, hct: &Hct) -> f64 {
        let temps = self.temps_by_hct();
        temps
            .iter()
            .find(|(candidate, _)| candidate == hct)
            .map_or_else(|| TemperatureCache::raw_temperature(hct), |(_, temp)| *temp)
    }

    /// The 361 hues 0 to 360 at the input's chroma and tone and the input, coldest first.
    pub fn hcts_by_temp(&self) -> &[Hct] {
        self.hcts_by_temp.get_or_init(|| {
            let temps = self.temps_by_hct();
            let mut entries: Vec<(Hct, f64)> = temps.to_vec();
            entries.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            entries.into_iter().map(|(hct, _)| hct).collect()
        })
    }
    /// The warmest of them.
    pub fn warmest(&self) -> Hct {
        let by_temp = self.hcts_by_temp();
        by_temp[by_temp.len() - 1]
    }
    /// The coldest of them.
    pub fn coldest(&self) -> Hct {
        self.hcts_by_temp()[0]
    }
    /// Upstream `analogous(count = 5, divisions = 12)`.
    pub fn analogous(&self, count: usize, divisions: usize) -> Vec<Hct> {
        let hcts_by_hue = self.hcts_by_hue();
        let count = count as i64;
        let start_hue = math::js_round(self.input.hue()) as i32;
        let start_hct = hcts_by_hue[start_hue as usize];
        let mut last_temp = self.relative_temperature(&start_hct);
        let mut all_colors = vec![start_hct];

        let mut absolute_total_temp_delta = 0.0;
        for i in 0..360 {
            let hue = math::sanitize_degrees_int(start_hue + i);
            let hct = hcts_by_hue[hue as usize];
            let temp = self.relative_temperature(&hct);
            let temp_delta = (temp - last_temp).abs();
            last_temp = temp;
            absolute_total_temp_delta += temp_delta;
        }

        let mut hue_addend = 1;
        let temp_step = absolute_total_temp_delta / divisions as f64;
        let mut total_temp_delta = 0.0;
        last_temp = self.relative_temperature(&start_hct);
        while all_colors.len() < divisions {
            let hue = math::sanitize_degrees_int(start_hue + hue_addend);
            let hct = hcts_by_hue[hue as usize];
            let temp = self.relative_temperature(&hct);
            let temp_delta = (temp - last_temp).abs();
            total_temp_delta += temp_delta;

            let desired_total_temp_delta_for_index = all_colors.len() as f64 * temp_step;
            let mut index_satisfied = total_temp_delta >= desired_total_temp_delta_for_index;
            let mut index_addend = 1;
            // Keep adding this hue to the answers until its temperature is
            // insufficient. This ensures consistent behavior when there
            // aren't `divisions` discrete steps between 0 and 360 in hue
            // with `temp_step` delta in temperature between them.
            //
            // For example, white and black have no analogues: there are no
            // other colors at T100/T0. Therefore, they should just be added
            // to the array as answers.
            while index_satisfied && all_colors.len() < divisions {
                all_colors.push(hct);
                let desired_total_temp_delta_for_index =
                    (all_colors.len() + index_addend) as f64 * temp_step;
                index_satisfied = total_temp_delta >= desired_total_temp_delta_for_index;
                index_addend += 1;
            }
            last_temp = temp;
            hue_addend += 1;

            if hue_addend > 360 {
                while all_colors.len() < divisions {
                    all_colors.push(hct);
                }
                break;
            }
        }

        let mut answers = std::collections::VecDeque::from([self.input]);

        // First, generate analogues from rotating counter-clockwise.
        let increase_hue_count = (count - 1).div_euclid(2);
        let len = all_colors.len() as i64;
        for i in 1..(increase_hue_count + 1) {
            let mut index = 0 - i;
            while index < 0 {
                index += len;
            }
            if index >= len {
                index %= len;
            }
            answers.push_front(all_colors[index as usize]);
        }

        // Second, generate analogues from rotating clockwise.
        let decrease_hue_count = count - increase_hue_count - 1;
        for i in 1..(decrease_hue_count + 1) {
            let mut index = i;
            while index < 0 {
                index += len;
            }
            if index >= len {
                index %= len;
            }
            answers.push_back(all_colors[index as usize]);
        }

        answers.into()
    }
    /// The complement by temperature.
    pub fn complement(&self) -> Hct {
        *self.complement.get_or_init(|| {
            let hcts_by_hue = self.hcts_by_hue();
            let coldest = self.coldest();
            let warmest = self.warmest();
            let coldest_hue = coldest.hue();
            let coldest_temp = self.temp_of(&coldest);
            let warmest_hue = warmest.hue();
            let warmest_temp = self.temp_of(&warmest);
            let range = warmest_temp - coldest_temp;
            let start_hue_is_coldest_to_warmest =
                TemperatureCache::is_between(self.input.hue(), coldest_hue, warmest_hue);
            let start_hue = if start_hue_is_coldest_to_warmest {
                warmest_hue
            } else {
                coldest_hue
            };
            let end_hue = if start_hue_is_coldest_to_warmest {
                coldest_hue
            } else {
                warmest_hue
            };
            let direction_of_rotation = 1.0;
            let mut smallest_error = 1000.0;
            let mut answer = hcts_by_hue[math::js_round(self.input.hue()) as usize];

            let complement_relative_temp = 1.0 - self.input_relative_temperature();
            // Find the color in the other section, closest to the inverse
            // percentile of the input color. This is the complement.
            let mut hue_addend = 0.0;
            while hue_addend <= 360.0 {
                let hue =
                    math::sanitize_degrees_double(start_hue + direction_of_rotation * hue_addend);
                hue_addend += 1.0;
                if !TemperatureCache::is_between(hue, start_hue, end_hue) {
                    continue;
                }
                let possible_answer = hcts_by_hue[math::js_round(hue) as usize];
                let relative_temp = (self.temp_of(&possible_answer) - coldest_temp) / range;
                let error = (complement_relative_temp - relative_temp).abs();
                if error < smallest_error {
                    smallest_error = error;
                    answer = possible_answer;
                }
            }
            answer
        })
    }
    /// 0..1 between the coldest and the warmest.
    pub fn relative_temperature(&self, hct: &Hct) -> f64 {
        let range = self.temp_of(&self.warmest()) - self.temp_of(&self.coldest());
        let difference_from_coldest = self.temp_of(hct) - self.temp_of(&self.coldest());
        // Handle when there's no difference in temperature between warmest
        // and coldest: for example, at T100, only one color is available,
        // white.
        if range == 0.0 {
            return 0.5;
        }
        difference_from_coldest / range
    }
    /// The input's relative temperature.
    pub fn input_relative_temperature(&self) -> f64 {
        *self
            .input_relative_temperature
            .get_or_init(|| self.relative_temperature(&self.input))
    }
    /// Whether `angle` is between `a` and `b` going clockwise.
    pub fn is_between(angle: f64, a: f64, b: f64) -> bool {
        if a < b {
            return a <= angle && angle <= b;
        }
        a <= angle || angle <= b
    }
    /// Upstream `rawTemperature` (Ou, Woodcock and Wright).
    pub fn raw_temperature(color: &Hct) -> f64 {
        let lab = colors::lab_from_argb(color.to_int());
        let hue =
            math::sanitize_degrees_double(lab[2].atan2(lab[1]) * 180.0 / std::f64::consts::PI);
        let chroma = ((lab[1] * lab[1]) + (lab[2] * lab[2])).sqrt();
        -0.5 + 0.02
            * chroma.powf(1.07)
            * (math::sanitize_degrees_double(hue - 50.0) * std::f64::consts::PI / 180.0).cos()
    }
}
