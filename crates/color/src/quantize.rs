//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/quantize/point_provider.ts, lab_point_provider.ts,
//!   quantizer_map.ts, quantizer_wu.ts, quantizer_wsmeans.ts,
//!   quantizer_celebi.ts, lab_conversion.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.
//!
//! PORT: `PointProvider::fromInt`/`toInt` are `point_from_argb`/
//! `argb_from_point`; upstream's `Map<number, number>` results are
//! `Vec<(color, count)>` in the map's insertion order (JS maps iterate in
//! insertion order, and `score` depends on it for ties). Where upstream throws
//! for an unusable `max_colors` (zero with pixels present) the quantizers
//! return an empty result. Wu returns colours as `u32` where upstream has
//! signed 32-bit integers with the same bits.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::LazyLock;

use crate::utils::color;

/// Colours with their pixel counts, in upstream's map order.
pub type ColorCounts = Vec<(u32, u32)>;

/// Upstream `PointProvider`: a colour space for clustering.
pub trait PointProvider {
    /// ARGB to a point (upstream `fromInt`).
    fn point_from_argb(&self, argb: u32) -> [f64; 3];
    /// A point to ARGB (upstream `toInt`).
    fn argb_from_point(&self, point: [f64; 3]) -> u32;
    /// Squared distance.
    fn distance(&self, from: [f64; 3], to: [f64; 3]) -> f64;
}

/// Upstream `LabPointProvider`.
#[derive(Clone, Copy, Debug, Default)]
pub struct LabPointProvider;

impl PointProvider for LabPointProvider {
    fn point_from_argb(&self, argb: u32) -> [f64; 3] {
        color::lab_from_argb(argb)
    }

    fn argb_from_point(&self, point: [f64; 3]) -> u32 {
        color::argb_from_lab(point[0], point[1], point[2])
    }

    fn distance(&self, from: [f64; 3], to: [f64; 3]) -> f64 {
        let d_l = from[0] - to[0];
        let d_a = from[1] - to[1];
        let d_b = from[2] - to[2];
        d_l * d_l + d_a * d_a + d_b * d_b
    }
}

/// Upstream `QuantizerMap`: every distinct colour (pixels that are not
/// opaque are kept) and its count, in order of first appearance.
pub struct QuantizerMap;

impl QuantizerMap {
    /// Counts the pixels.
    pub fn quantize(pixels: &[u32]) -> ColorCounts {
        let mut index_of: HashMap<u32, usize> = HashMap::new();
        let mut counts: ColorCounts = Vec::new();
        for &pixel in pixels {
            match index_of.entry(pixel) {
                Entry::Occupied(slot) => counts[*slot.get()].1 += 1,
                Entry::Vacant(slot) => {
                    slot.insert(counts.len());
                    counts.push((pixel, 1));
                }
            }
        }
        counts
    }
}

const INDEX_BITS: u32 = 5;
const SIDE_LENGTH: i32 = 33; // (1 << INDEX_BITS) + 1
const TOTAL_SIZE: usize = 35937; // SIDE_LENGTH ^ 3

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Red,
    Green,
    Blue,
}

#[derive(Clone, Copy, Default)]
struct Cube {
    r0: i32,
    r1: i32,
    g0: i32,
    g1: i32,
    b0: i32,
    b1: i32,
    vol: i32,
}

struct Maximize {
    cut_location: i32,
    maximum: f64,
}

/// Upstream `QuantizerWu`: the state of one quantization.
struct WuState {
    weights: Vec<f64>,
    moments_r: Vec<f64>,
    moments_g: Vec<f64>,
    moments_b: Vec<f64>,
    moments: Vec<f64>,
    cubes: Vec<Cube>,
}

/// Upstream `QuantizerWu`.
pub struct QuantizerWu;

impl QuantizerWu {
    /// At most `max_colors` cluster colours.
    pub fn quantize(pixels: &[u32], max_colors: usize) -> Vec<u32> {
        if max_colors == 0 {
            return Vec::new();
        }
        let mut state = WuState::new();
        state.construct_histogram(pixels);
        state.compute_moments();
        let result_count = state.create_boxes(max_colors);
        state.create_result(result_count)
    }
}

fn get_index(r: i32, g: i32, b: i32) -> usize {
    ((r << (INDEX_BITS * 2)) + (r << (INDEX_BITS + 1)) + r + (g << INDEX_BITS) + g + b) as usize
}

impl WuState {
    fn new() -> WuState {
        WuState {
            weights: vec![0.0; TOTAL_SIZE],
            moments_r: vec![0.0; TOTAL_SIZE],
            moments_g: vec![0.0; TOTAL_SIZE],
            moments_b: vec![0.0; TOTAL_SIZE],
            moments: vec![0.0; TOTAL_SIZE],
            cubes: Vec::new(),
        }
    }

    fn construct_histogram(&mut self, pixels: &[u32]) {
        // Adds each pixel directly. The sums only add whole numbers, so they
        // are exactly the same as when adding count * value for each distinct
        // colour.
        let bits_to_remove = 8 - INDEX_BITS;
        for &pixel in pixels {
            let red = color::red_from_argb(pixel);
            let green = color::green_from_argb(pixel);
            let blue = color::blue_from_argb(pixel);

            let i_r = i32::from(red >> bits_to_remove) + 1;
            let i_g = i32::from(green >> bits_to_remove) + 1;
            let i_b = i32::from(blue >> bits_to_remove) + 1;
            let index = get_index(i_r, i_g, i_b);

            let (red, green, blue) = (f64::from(red), f64::from(green), f64::from(blue));
            self.weights[index] += 1.0;
            self.moments_r[index] += red;
            self.moments_g[index] += green;
            self.moments_b[index] += blue;
            self.moments[index] += red * red + green * green + blue * blue;
        }
    }

    fn compute_moments(&mut self) {
        let side = SIDE_LENGTH as usize;
        for r in 1..SIDE_LENGTH {
            let mut area = vec![0.0; side];
            let mut area_r = vec![0.0; side];
            let mut area_g = vec![0.0; side];
            let mut area_b = vec![0.0; side];
            let mut area2 = vec![0.0; side];
            for g in 1..SIDE_LENGTH {
                let mut line = 0.0;
                let mut line_r = 0.0;
                let mut line_g = 0.0;
                let mut line_b = 0.0;
                let mut line2 = 0.0;
                for b in 1..SIDE_LENGTH {
                    let index = get_index(r, g, b);
                    line += self.weights[index];
                    line_r += self.moments_r[index];
                    line_g += self.moments_g[index];
                    line_b += self.moments_b[index];
                    line2 += self.moments[index];

                    let bu = b as usize;
                    area[bu] += line;
                    area_r[bu] += line_r;
                    area_g[bu] += line_g;
                    area_b[bu] += line_b;
                    area2[bu] += line2;

                    let previous_index = get_index(r - 1, g, b);
                    self.weights[index] = self.weights[previous_index] + area[bu];
                    self.moments_r[index] = self.moments_r[previous_index] + area_r[bu];
                    self.moments_g[index] = self.moments_g[previous_index] + area_g[bu];
                    self.moments_b[index] = self.moments_b[previous_index] + area_b[bu];
                    self.moments[index] = self.moments[previous_index] + area2[bu];
                }
            }
        }
    }

    /// Returns the number of colours generated.
    fn create_boxes(&mut self, max_colors: usize) -> usize {
        self.cubes = vec![Cube::default(); max_colors];
        let mut volume_variance = vec![0.0f64; max_colors];
        self.cubes[0] = Cube {
            r1: SIDE_LENGTH - 1,
            g1: SIDE_LENGTH - 1,
            b1: SIDE_LENGTH - 1,
            ..Cube::default()
        };

        let mut generated_color_count = max_colors;
        let mut next = 0usize;
        let mut i = 1usize;
        while i < max_colors {
            let mut one = self.cubes[next];
            let mut two = self.cubes[i];
            let cut = self.cut(&mut one, &mut two);
            self.cubes[next] = one;
            self.cubes[i] = two;
            if cut {
                volume_variance[next] = if self.cubes[next].vol > 1 {
                    self.variance(&self.cubes[next])
                } else {
                    0.0
                };
                volume_variance[i] = if self.cubes[i].vol > 1 {
                    self.variance(&self.cubes[i])
                } else {
                    0.0
                };
            } else {
                volume_variance[next] = 0.0;
                // Upstream decrements the loop counter to retry.
                i -= 1;
            }

            next = 0;
            let mut temp = volume_variance[0];
            for (j, &variance) in volume_variance.iter().enumerate().take(i + 1).skip(1) {
                if variance > temp {
                    temp = variance;
                    next = j;
                }
            }
            if temp <= 0.0 {
                generated_color_count = i + 1;
                break;
            }
            i += 1;
        }
        generated_color_count
    }

    fn create_result(&self, color_count: usize) -> Vec<u32> {
        let mut colors = Vec::new();
        for cube in self.cubes.iter().take(color_count) {
            let weight = self.volume(cube, &self.weights);
            if weight > 0.0 {
                // Integer division, as in the Java library.
                let r = (self.volume(cube, &self.moments_r) / weight).trunc();
                let g = (self.volume(cube, &self.moments_g) / weight).trunc();
                let b = (self.volume(cube, &self.moments_b) / weight).trunc();
                // `r & 0x0ff` on an integer-valued double.
                let channel = |v: f64| (v as i64 & 0xff) as u8;
                colors.push(color::argb_from_rgb(channel(r), channel(g), channel(b)));
            }
        }
        colors
    }

    fn variance(&self, cube: &Cube) -> f64 {
        let dr = self.volume(cube, &self.moments_r);
        let dg = self.volume(cube, &self.moments_g);
        let db = self.volume(cube, &self.moments_b);
        let xx = self.moments[get_index(cube.r1, cube.g1, cube.b1)]
            - self.moments[get_index(cube.r1, cube.g1, cube.b0)]
            - self.moments[get_index(cube.r1, cube.g0, cube.b1)]
            + self.moments[get_index(cube.r1, cube.g0, cube.b0)]
            - self.moments[get_index(cube.r0, cube.g1, cube.b1)]
            + self.moments[get_index(cube.r0, cube.g1, cube.b0)]
            + self.moments[get_index(cube.r0, cube.g0, cube.b1)]
            - self.moments[get_index(cube.r0, cube.g0, cube.b0)];

        let hypotenuse = dr * dr + dg * dg + db * db;
        let volume = self.volume(cube, &self.weights);
        xx - hypotenuse / volume
    }

    fn cut(&self, one: &mut Cube, two: &mut Cube) -> bool {
        let whole_r = self.volume(one, &self.moments_r);
        let whole_g = self.volume(one, &self.moments_g);
        let whole_b = self.volume(one, &self.moments_b);
        let whole_w = self.volume(one, &self.weights);

        let max_r_result = self.maximize(
            one,
            Direction::Red,
            one.r0 + 1,
            one.r1,
            [whole_r, whole_g, whole_b, whole_w],
        );
        let max_g_result = self.maximize(
            one,
            Direction::Green,
            one.g0 + 1,
            one.g1,
            [whole_r, whole_g, whole_b, whole_w],
        );
        let max_b_result = self.maximize(
            one,
            Direction::Blue,
            one.b0 + 1,
            one.b1,
            [whole_r, whole_g, whole_b, whole_w],
        );

        let max_r = max_r_result.maximum;
        let max_g = max_g_result.maximum;
        let max_b = max_b_result.maximum;

        let direction = if max_r >= max_g && max_r >= max_b {
            if max_r_result.cut_location < 0 {
                return false;
            }
            Direction::Red
        } else if max_g >= max_r && max_g >= max_b {
            Direction::Green
        } else {
            Direction::Blue
        };

        two.r1 = one.r1;
        two.g1 = one.g1;
        two.b1 = one.b1;

        match direction {
            Direction::Red => {
                one.r1 = max_r_result.cut_location;
                two.r0 = one.r1;
                two.g0 = one.g0;
                two.b0 = one.b0;
            }
            Direction::Green => {
                one.g1 = max_g_result.cut_location;
                two.r0 = one.r0;
                two.g0 = one.g1;
                two.b0 = one.b0;
            }
            Direction::Blue => {
                one.b1 = max_b_result.cut_location;
                two.r0 = one.r0;
                two.g0 = one.g0;
                two.b0 = one.b1;
            }
        }

        one.vol = (one.r1 - one.r0) * (one.g1 - one.g0) * (one.b1 - one.b0);
        two.vol = (two.r1 - two.r0) * (two.g1 - two.g0) * (two.b1 - two.b0);

        true
    }

    /// `whole` is `[whole_r, whole_g, whole_b, whole_w]`.
    fn maximize(
        &self,
        cube: &Cube,
        direction: Direction,
        first: i32,
        last: i32,
        whole: [f64; 4],
    ) -> Maximize {
        let [whole_r, whole_g, whole_b, whole_w] = whole;
        let bottom_r = self.bottom(cube, direction, &self.moments_r);
        let bottom_g = self.bottom(cube, direction, &self.moments_g);
        let bottom_b = self.bottom(cube, direction, &self.moments_b);
        let bottom_w = self.bottom(cube, direction, &self.weights);

        let mut max = 0.0;
        let mut cut = -1;

        for i in first..last {
            let mut half_r = bottom_r + self.top(cube, direction, i, &self.moments_r);
            let mut half_g = bottom_g + self.top(cube, direction, i, &self.moments_g);
            let mut half_b = bottom_b + self.top(cube, direction, i, &self.moments_b);
            let mut half_w = bottom_w + self.top(cube, direction, i, &self.weights);

            // Now half_x is the sum over the lower half of the box; if the
            // half is empty, continue.
            if half_w == 0.0 {
                continue;
            }

            let mut temp_numerator = (half_r * half_r + half_g * half_g + half_b * half_b) * 1.0;
            let mut temp_denominator = half_w * 1.0;
            let mut temp = temp_numerator / temp_denominator;

            half_r = whole_r - half_r;
            half_g = whole_g - half_g;
            half_b = whole_b - half_b;
            half_w = whole_w - half_w;
            if half_w == 0.0 {
                continue;
            }

            temp_numerator = (half_r * half_r + half_g * half_g + half_b * half_b) * 1.0;
            temp_denominator = half_w * 1.0;
            temp += temp_numerator / temp_denominator;

            if temp > max {
                max = temp;
                cut = i;
            }
        }
        Maximize {
            cut_location: cut,
            maximum: max,
        }
    }

    fn volume(&self, cube: &Cube, moment: &[f64]) -> f64 {
        moment[get_index(cube.r1, cube.g1, cube.b1)]
            - moment[get_index(cube.r1, cube.g1, cube.b0)]
            - moment[get_index(cube.r1, cube.g0, cube.b1)]
            + moment[get_index(cube.r1, cube.g0, cube.b0)]
            - moment[get_index(cube.r0, cube.g1, cube.b1)]
            + moment[get_index(cube.r0, cube.g1, cube.b0)]
            + moment[get_index(cube.r0, cube.g0, cube.b1)]
            - moment[get_index(cube.r0, cube.g0, cube.b0)]
    }

    fn bottom(&self, cube: &Cube, direction: Direction, moment: &[f64]) -> f64 {
        match direction {
            Direction::Red => {
                -moment[get_index(cube.r0, cube.g1, cube.b1)]
                    + moment[get_index(cube.r0, cube.g1, cube.b0)]
                    + moment[get_index(cube.r0, cube.g0, cube.b1)]
                    - moment[get_index(cube.r0, cube.g0, cube.b0)]
            }
            Direction::Green => {
                -moment[get_index(cube.r1, cube.g0, cube.b1)]
                    + moment[get_index(cube.r1, cube.g0, cube.b0)]
                    + moment[get_index(cube.r0, cube.g0, cube.b1)]
                    - moment[get_index(cube.r0, cube.g0, cube.b0)]
            }
            Direction::Blue => {
                -moment[get_index(cube.r1, cube.g1, cube.b0)]
                    + moment[get_index(cube.r1, cube.g0, cube.b0)]
                    + moment[get_index(cube.r0, cube.g1, cube.b0)]
                    - moment[get_index(cube.r0, cube.g0, cube.b0)]
            }
        }
    }

    fn top(&self, cube: &Cube, direction: Direction, position: i32, moment: &[f64]) -> f64 {
        match direction {
            Direction::Red => {
                moment[get_index(position, cube.g1, cube.b1)]
                    - moment[get_index(position, cube.g1, cube.b0)]
                    - moment[get_index(position, cube.g0, cube.b1)]
                    + moment[get_index(position, cube.g0, cube.b0)]
            }
            Direction::Green => {
                moment[get_index(cube.r1, position, cube.b1)]
                    - moment[get_index(cube.r1, position, cube.b0)]
                    - moment[get_index(cube.r0, position, cube.b1)]
                    + moment[get_index(cube.r0, position, cube.b0)]
            }
            Direction::Blue => {
                moment[get_index(cube.r1, cube.g1, position)]
                    - moment[get_index(cube.r1, cube.g0, position)]
                    - moment[get_index(cube.r0, cube.g1, position)]
                    + moment[get_index(cube.r0, cube.g0, position)]
            }
        }
    }
}

/// Upstream `QuantizerWsmeans` (weighted square means, K-means in L*a*b*).
pub struct QuantizerWsmeans;

/// Upstream `QuantizerWsmeans` options.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WsmeansOptions {
    pub max_iterations: usize,
    pub min_movement_distance: f64,
}

impl Default for WsmeansOptions {
    fn default() -> WsmeansOptions {
        WsmeansOptions {
            max_iterations: 10,
            min_movement_distance: 3.0,
        }
    }
}

/// Upstream `LINEARIZED` of `lab_conversion.ts`.
static LINEARIZED: LazyLock<[f64; 256]> = LazyLock::new(|| {
    let mut table = [0.0; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        *slot = color::linearized(i as u8);
    }
    table
});

fn lab_f(t: f64) -> f64 {
    let e = 216.0 / 24389.0;
    let kappa = 24389.0 / 27.0;
    if t > e {
        // Not cbrt(t): upstream notes it can differ from pow(t, 1 / 3) in the
        // last bit.
        t.powf(1.0 / 3.0)
    } else {
        (kappa * t + 16.0) / 116.0
    }
}

/// Upstream `labFromArgbInto`.
fn lab_from_argb_into(argb: u32, out: &mut [f64]) {
    let linear_r = LINEARIZED[(argb >> 16 & 255) as usize];
    let linear_g = LINEARIZED[(argb >> 8 & 255) as usize];
    let linear_b = LINEARIZED[(argb & 255) as usize];
    let x = 0.41233895 * linear_r + 0.35762064 * linear_g + 0.18051042 * linear_b;
    let y = 0.2126 * linear_r + 0.7152 * linear_g + 0.0722 * linear_b;
    let z = 0.01932141 * linear_r + 0.11916382 * linear_g + 0.95034478 * linear_b;
    let fx = lab_f(x / 95.047);
    let fy = lab_f(y / 100.0);
    let fz = lab_f(z / 108.883);
    out[0] = 116.0 * fy - 16.0;
    out[1] = 500.0 * (fx - fy);
    out[2] = 200.0 * (fy - fz);
}

/// Upstream `SeededRandom`: `java.util.Random` with the seed 0x42688, on two
/// 24-bit halves of the 48-bit state.
struct SeededRandom {
    lo: u64,
    hi: u64,
}

impl SeededRandom {
    fn new(seed: u64) -> SeededRandom {
        SeededRandom {
            lo: (seed & 0xff_ffff) ^ 0xece66d,
            hi: ((seed >> 24) & 0xff_ffff) ^ 0x5de,
        }
    }

    fn next_bits(&mut self, bits: u32) -> u64 {
        let lo_product = self.lo * 0xece66d + 0xb;
        let carry = lo_product / 0x100_0000;
        let next_lo = lo_product % 0x100_0000;
        let hi_product = self.hi * 0xece66d + self.lo * 0x5de + carry;
        self.lo = next_lo;
        self.hi = hi_product & 0xff_ffff;
        let shift = 48 - bits;
        (self.hi << (24 - shift)) | (self.lo >> shift)
    }

    fn next_int(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        let bound = bound as u64;
        if bound.is_power_of_two() {
            return ((bound * self.next_bits(31)) / 0x8000_0000) as usize;
        }
        loop {
            let bits = self.next_bits(31);
            let val = bits % bound;
            if bits - val + (bound - 1) < 0x8000_0000 {
                return val as usize;
            }
        }
    }

    fn next_double(&mut self) -> f64 {
        let high = self.next_bits(26);
        let low = self.next_bits(27);
        (high * 0x800_0000 + low) as f64 / 9_007_199_254_740_992.0
    }
}

impl QuantizerWsmeans {
    /// Clusters `input_pixels` starting from `starting_clusters`.
    pub fn quantize(
        input_pixels: &[u32],
        starting_clusters: &[u32],
        max_colors: usize,
        options: WsmeansOptions,
    ) -> ColorCounts {
        // Uses a seeded random number generator to ensure consistent results,
        // matching java.util.Random(0x42688) in the Java/Kotlin ports.
        let mut random = SeededRandom::new(0x42688);

        // Counts the distinct pixels in order of first appearance.
        let mut index_of: HashMap<u32, usize> = HashMap::new();
        let mut pixels: Vec<u32> = Vec::new();
        let mut counts: Vec<f64> = Vec::new();
        for &pixel in input_pixels {
            match index_of.entry(pixel) {
                Entry::Occupied(slot) => counts[*slot.get()] += 1.0,
                Entry::Vacant(slot) => {
                    slot.insert(pixels.len());
                    pixels.push(pixel);
                    counts.push(1.0);
                }
            }
        }
        let point_count = pixels.len();

        let mut points = vec![0.0f64; point_count * 3];
        for (i, &pixel) in pixels.iter().enumerate() {
            lab_from_argb_into(pixel, &mut points[i * 3..i * 3 + 3]);
        }

        let mut cluster_count = max_colors.min(point_count);
        if !starting_clusters.is_empty() {
            cluster_count = cluster_count.min(starting_clusters.len());
        }
        if cluster_count == 0 {
            // Upstream throws when pixels exist but no cluster can be made.
            return Vec::new();
        }

        let mut clusters = vec![0.0f64; cluster_count * 3];
        for (i, &starting) in starting_clusters.iter().take(cluster_count).enumerate() {
            lab_from_argb_into(starting, &mut clusters[i * 3..i * 3 + 3]);
        }

        if starting_clusters.is_empty() {
            for i in 0..cluster_count {
                let l = random.next_double() * 100.0;
                let a = random.next_double() * (100.0 - (-100.0) + 1.0) + -100.0;
                let b = random.next_double() * (100.0 - (-100.0) + 1.0) + -100.0;
                clusters[i * 3] = l;
                clusters[i * 3 + 1] = a;
                clusters[i * 3 + 2] = b;
            }
        }

        let mut cluster_indices: Vec<usize> = Vec::with_capacity(point_count);
        for _ in 0..point_count {
            cluster_indices.push(random.next_int(cluster_count));
        }

        // Row i holds the distances from cluster i to all clusters, sorted.
        // The entry at position i is not rewritten in each iteration (it keeps
        // its previous sorted value), as upstream.
        let mut distances = vec![-1.0f64; cluster_count * cluster_count];

        let mut pixel_count_sums = vec![0.0f64; cluster_count];
        let mut component_a_sums = vec![0.0f64; cluster_count];
        let mut component_b_sums = vec![0.0f64; cluster_count];
        let mut component_c_sums = vec![0.0f64; cluster_count];

        for iteration in 0..options.max_iterations {
            for i in 0..cluster_count {
                let i_l = clusters[i * 3];
                let i_a = clusters[i * 3 + 1];
                let i_b = clusters[i * 3 + 2];
                for j in (i + 1)..cluster_count {
                    let d_l = i_l - clusters[j * 3];
                    let d_a = i_a - clusters[j * 3 + 1];
                    let d_b = i_b - clusters[j * 3 + 2];
                    let distance = d_l * d_l + d_a * d_a + d_b * d_b;
                    distances[j * cluster_count + i] = distance;
                    distances[i * cluster_count + j] = distance;
                }
                distances[i * cluster_count..(i + 1) * cluster_count].sort_by(f64::total_cmp);
            }

            let mut points_moved = 0;
            for i in 0..point_count {
                let p_l = points[i * 3];
                let p_a = points[i * 3 + 1];
                let p_b = points[i * 3 + 2];

                let previous_cluster_index = cluster_indices[i];
                let d_l0 = p_l - clusters[previous_cluster_index * 3];
                let d_a0 = p_a - clusters[previous_cluster_index * 3 + 1];
                let d_b0 = p_b - clusters[previous_cluster_index * 3 + 2];
                let previous_distance = d_l0 * d_l0 + d_a0 * d_a0 + d_b0 * d_b0;

                let limit = 4.0 * previous_distance;
                let row = previous_cluster_index * cluster_count;
                let mut minimum_distance = previous_distance;
                let mut new_cluster_index: Option<usize> = None;
                for j in 0..cluster_count {
                    // The row is sorted, so all later entries are too far as
                    // well.
                    if distances[row + j] >= limit {
                        break;
                    }
                    let d_l = p_l - clusters[j * 3];
                    let d_a = p_a - clusters[j * 3 + 1];
                    let d_b = p_b - clusters[j * 3 + 2];
                    let distance = d_l * d_l + d_a * d_a + d_b * d_b;
                    if distance < minimum_distance {
                        minimum_distance = distance;
                        new_cluster_index = Some(j);
                    }
                }
                if let Some(new_cluster_index) = new_cluster_index {
                    let distance_change =
                        (minimum_distance.sqrt() - previous_distance.sqrt()).abs();
                    if distance_change > options.min_movement_distance {
                        points_moved += 1;
                        cluster_indices[i] = new_cluster_index;
                    }
                }
            }

            if points_moved == 0 && iteration != 0 {
                break;
            }

            pixel_count_sums.fill(0.0);
            component_a_sums.fill(0.0);
            component_b_sums.fill(0.0);
            component_c_sums.fill(0.0);
            for i in 0..point_count {
                let cluster_index = cluster_indices[i];
                let count = counts[i];
                pixel_count_sums[cluster_index] += count;
                component_a_sums[cluster_index] += points[i * 3] * count;
                component_b_sums[cluster_index] += points[i * 3 + 1] * count;
                component_c_sums[cluster_index] += points[i * 3 + 2] * count;
            }

            for i in 0..cluster_count {
                let count = pixel_count_sums[i];
                if count == 0.0 {
                    clusters[i * 3] = 0.0;
                    clusters[i * 3 + 1] = 0.0;
                    clusters[i * 3 + 2] = 0.0;
                    continue;
                }
                clusters[i * 3] = component_a_sums[i] / count;
                clusters[i * 3 + 1] = component_b_sums[i] / count;
                clusters[i * 3 + 2] = component_c_sums[i] / count;
            }
        }

        let mut argb_to_population: ColorCounts = Vec::new();
        for i in 0..cluster_count {
            let count = pixel_count_sums[i];
            if count == 0.0 {
                continue;
            }
            let possible_new_cluster =
                color::argb_from_lab(clusters[i * 3], clusters[i * 3 + 1], clusters[i * 3 + 2]);
            if argb_to_population
                .iter()
                .any(|&(argb, _)| argb == possible_new_cluster)
            {
                continue;
            }
            argb_to_population.push((possible_new_cluster, count as u32));
        }

        argb_to_population
    }
}

/// Upstream `QuantizerCelebi`: Wu, then WSMeans seeded with Wu's colours.
pub struct QuantizerCelebi;

impl QuantizerCelebi {
    /// At most `max_colors` colours with their counts.
    pub fn quantize(pixels: &[u32], max_colors: usize) -> ColorCounts {
        let wu_colors = QuantizerWu::quantize(pixels, max_colors);

        // Like the Java library, starts k-means from the distinct Wu colours,
        // in the order in which they first appear.
        let mut wu_result: Vec<u32> = Vec::with_capacity(wu_colors.len());
        for argb in wu_colors {
            if !wu_result.contains(&argb) {
                wu_result.push(argb);
            }
        }

        QuantizerWsmeans::quantize(pixels, &wu_result, max_colors, WsmeansOptions::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ported from `dart/test/java_random_test.dart`: the values are those of
    /// `new java.util.Random(0x42688).nextInt(bound)` in Java, called in this
    /// order. 16, 128 and 0x40000000 use the power-of-2 path, and the first
    /// value for 0x50000001 is rejected.
    #[test]
    fn seeded_random_gives_the_same_values_as_java_util_random() {
        let mut random = SeededRandom::new(0x42688);
        let bounds = [
            128usize, 7, 1, 1000, 16, 3, 0x40000000, 0x50000001, 0x7fffffff, 100,
        ];
        let values: Vec<usize> = bounds.iter().map(|&bound| random.next_int(bound)).collect();
        assert_eq!(
            values,
            [49, 1, 0, 565, 1, 0, 768225435, 160720855, 211423838, 61]
        );
    }
}
