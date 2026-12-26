//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/quantize/quantizer_equivalence_test.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.
//!
//! Checks that the optimized quantizers return exactly what the frozen
//! copies of the previous code (`reference_quantizers.ts`, ported below as
//! test-only code, Copyright 2026 Google LLC) return: the same colours, with
//! the same counts, in the same order.
//!
//! PORT: left out because Rust has no such inputs or its quantizers do not
//! throw: the images with `NaN`, `undefined` and signed pixels, the exhaustive
//! comparison of `labFromArgbInto` (a private function here), and the
//! `maxColors` values `-1`, `NaN` and fractions (`max_colors` is a `usize`; 0
//! gives an empty result where upstream throws).

use hypertk_color::quantize::{
    ColorCounts, LabPointProvider, PointProvider, QuantizerCelebi, QuantizerMap, QuantizerWsmeans,
    QuantizerWu, WsmeansOptions,
};
use hypertk_color::utils::color::{argb_from_rgb, blue_from_argb, green_from_argb, red_from_argb};

// ---------------------------------------------------------------------------
// Reference quantizers (`reference_quantizers.ts`).

const INDEX_BITS: u32 = 5;
const SIDE_LENGTH: i32 = 33;
const TOTAL_SIZE: usize = 35937;

#[derive(Clone, Copy, PartialEq)]
enum Direction {
    Red,
    Green,
    Blue,
}

#[derive(Clone, Copy, Default)]
struct ReferenceBox {
    r0: i32,
    r1: i32,
    g0: i32,
    g1: i32,
    b0: i32,
    b1: i32,
    vol: i32,
}

struct ReferenceMaximizeResult {
    cut_location: i32,
    maximum: f64,
}

#[derive(Default)]
struct ReferenceQuantizerWu {
    weights: Vec<f64>,
    moments_r: Vec<f64>,
    moments_g: Vec<f64>,
    moments_b: Vec<f64>,
    moments: Vec<f64>,
    cubes: Vec<ReferenceBox>,
}

fn get_index(r: i32, g: i32, b: i32) -> usize {
    ((r << (INDEX_BITS * 2)) + (r << (INDEX_BITS + 1)) + r + (g << INDEX_BITS) + g + b) as usize
}

impl ReferenceQuantizerWu {
    fn quantize(&mut self, pixels: &[u32], max_colors: usize) -> Vec<u32> {
        self.construct_histogram(pixels);
        self.compute_moments();
        let result_count = self.create_boxes(max_colors);
        self.create_result(result_count)
    }

    fn construct_histogram(&mut self, pixels: &[u32]) {
        self.weights = vec![0.0; TOTAL_SIZE];
        self.moments_r = vec![0.0; TOTAL_SIZE];
        self.moments_g = vec![0.0; TOTAL_SIZE];
        self.moments_b = vec![0.0; TOTAL_SIZE];
        self.moments = vec![0.0; TOTAL_SIZE];

        let count_by_color = QuantizerMap::quantize(pixels);

        for (pixel, count) in count_by_color {
            let count = f64::from(count);
            let red = red_from_argb(pixel);
            let green = green_from_argb(pixel);
            let blue = blue_from_argb(pixel);

            let bits_to_remove = 8 - INDEX_BITS;
            let i_r = i32::from(red >> bits_to_remove) + 1;
            let i_g = i32::from(green >> bits_to_remove) + 1;
            let i_b = i32::from(blue >> bits_to_remove) + 1;
            let index = get_index(i_r, i_g, i_b);

            let (red, green, blue) = (f64::from(red), f64::from(green), f64::from(blue));
            self.weights[index] += count;
            self.moments_r[index] += count * red;
            self.moments_g[index] += count * green;
            self.moments_b[index] += count * blue;
            self.moments[index] += count * (red * red + green * green + blue * blue);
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

    fn create_boxes(&mut self, max_colors: usize) -> usize {
        self.cubes = vec![ReferenceBox::default(); max_colors];
        let mut volume_variance = vec![0.0f64; max_colors];
        self.cubes[0].r1 = SIDE_LENGTH - 1;
        self.cubes[0].g1 = SIDE_LENGTH - 1;
        self.cubes[0].b1 = SIDE_LENGTH - 1;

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
        for i in 0..color_count {
            let cube = &self.cubes[i];
            let weight = self.volume(cube, &self.weights);
            if weight > 0.0 {
                // Integer division, as in the Java library.
                let r = (self.volume(cube, &self.moments_r) / weight).trunc() as i64;
                let g = (self.volume(cube, &self.moments_g) / weight).trunc() as i64;
                let b = (self.volume(cube, &self.moments_b) / weight).trunc() as i64;
                colors.push(argb_from_rgb(
                    (r & 0xff) as u8,
                    (g & 0xff) as u8,
                    (b & 0xff) as u8,
                ));
            }
        }
        colors
    }

    fn variance(&self, cube: &ReferenceBox) -> f64 {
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

    fn cut(&self, one: &mut ReferenceBox, two: &mut ReferenceBox) -> bool {
        let whole_r = self.volume(one, &self.moments_r);
        let whole_g = self.volume(one, &self.moments_g);
        let whole_b = self.volume(one, &self.moments_b);
        let whole_w = self.volume(one, &self.weights);
        let whole = [whole_r, whole_g, whole_b, whole_w];

        let max_r_result = self.maximize(one, Direction::Red, one.r0 + 1, one.r1, whole);
        let max_g_result = self.maximize(one, Direction::Green, one.g0 + 1, one.g1, whole);
        let max_b_result = self.maximize(one, Direction::Blue, one.b0 + 1, one.b1, whole);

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

    fn maximize(
        &self,
        cube: &ReferenceBox,
        direction: Direction,
        first: i32,
        last: i32,
        whole: [f64; 4],
    ) -> ReferenceMaximizeResult {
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
        ReferenceMaximizeResult {
            cut_location: cut,
            maximum: max,
        }
    }

    fn volume(&self, cube: &ReferenceBox, moment: &[f64]) -> f64 {
        moment[get_index(cube.r1, cube.g1, cube.b1)]
            - moment[get_index(cube.r1, cube.g1, cube.b0)]
            - moment[get_index(cube.r1, cube.g0, cube.b1)]
            + moment[get_index(cube.r1, cube.g0, cube.b0)]
            - moment[get_index(cube.r0, cube.g1, cube.b1)]
            + moment[get_index(cube.r0, cube.g1, cube.b0)]
            + moment[get_index(cube.r0, cube.g0, cube.b1)]
            - moment[get_index(cube.r0, cube.g0, cube.b0)]
    }

    fn bottom(&self, cube: &ReferenceBox, direction: Direction, moment: &[f64]) -> f64 {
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

    fn top(&self, cube: &ReferenceBox, direction: Direction, position: i32, moment: &[f64]) -> f64 {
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

/// `ReferenceSeededRandom` (`java.util.Random(0x42688)`).
struct ReferenceSeededRandom {
    lo: u64,
    hi: u64,
}

impl ReferenceSeededRandom {
    fn new(seed: u64) -> ReferenceSeededRandom {
        ReferenceSeededRandom {
            lo: (seed & 0xffffff) ^ 0xece66d,
            hi: ((seed >> 24) & 0xffffff) ^ 0x5de,
        }
    }

    fn next_bits(&mut self, bits: u32) -> u64 {
        let lo_product = self.lo * 0xece66d + 0xb;
        let carry = lo_product / 0x1000000;
        let next_lo = lo_product % 0x1000000;
        let hi_product = self.hi * 0xece66d + self.lo * 0x5de + carry;
        self.lo = next_lo;
        self.hi = hi_product & 0xffffff;
        let shift = 48 - bits;
        (self.hi << (24 - shift)) | (self.lo >> shift)
    }

    fn next_int(&mut self, bound: u64) -> u64 {
        if bound == 0 {
            return 0;
        }
        if bound.is_power_of_two() {
            return (bound * self.next_bits(31)) / 0x80000000;
        }
        loop {
            let bits = self.next_bits(31);
            let val = bits % bound;
            if bits - val + (bound - 1) < 0x80000000 {
                return val;
            }
        }
    }

    fn next_double(&mut self) -> f64 {
        let high = self.next_bits(26);
        let low = self.next_bits(27);
        (high * 0x8000000 + low) as f64 / 9007199254740992.0
    }
}

#[derive(Clone, Copy)]
struct ReferenceDistanceAndIndex {
    distance: f64,
    index: i64,
}

fn reference_wsmeans(
    input_pixels: &[u32],
    starting_clusters: &[u32],
    max_colors: usize,
) -> ColorCounts {
    const MAX_ITERATIONS: usize = 10;
    const MIN_MOVEMENT_DISTANCE: f64 = 3.0;

    // Uses a seeded random number generator to ensure consistent results,
    // matching java.util.Random(0x42688) in the Java/Kotlin ports.
    let mut random = ReferenceSeededRandom::new(0x42688);

    // The pixels with their counts, in order of first appearance.
    let mut pixel_to_count: ColorCounts = Vec::new();
    let mut points: Vec<[f64; 3]> = Vec::new();
    let point_provider = LabPointProvider;
    // The lookup of a pixel's entry is a map of positions (a `Map` upstream).
    let mut position_of: std::collections::HashMap<u32, usize> = std::collections::HashMap::new();
    for &input_pixel in input_pixels {
        match position_of.get(&input_pixel) {
            None => {
                position_of.insert(input_pixel, pixel_to_count.len());
                points.push(point_provider.point_from_argb(input_pixel));
                pixel_to_count.push((input_pixel, 1));
            }
            Some(&position) => pixel_to_count[position].1 += 1,
        }
    }
    let point_count = pixel_to_count.len();
    let counts: Vec<f64> = pixel_to_count.iter().map(|(_, n)| f64::from(*n)).collect();

    let mut cluster_count = max_colors.min(point_count);
    if !starting_clusters.is_empty() {
        cluster_count = cluster_count.min(starting_clusters.len());
    }

    let mut clusters: Vec<[f64; 3]> = starting_clusters
        .iter()
        .map(|&argb| point_provider.point_from_argb(argb))
        .collect();

    let additional_clusters_needed = cluster_count as i64 - clusters.len() as i64;
    if starting_clusters.is_empty() && additional_clusters_needed > 0 {
        for _ in 0..additional_clusters_needed {
            let l = random.next_double() * 100.0;
            let a = random.next_double() * (100.0 - (-100.0) + 1.0) + -100.0;
            let b = random.next_double() * (100.0 - (-100.0) + 1.0) + -100.0;
            clusters.push([l, a, b]);
        }
    }

    let mut cluster_indices: Vec<usize> = Vec::new();
    for _ in 0..point_count {
        cluster_indices.push(random.next_int(cluster_count as u64) as usize);
    }

    let mut distance_to_index_matrix: Vec<Vec<ReferenceDistanceAndIndex>> = (0..cluster_count)
        .map(|_| {
            vec![
                ReferenceDistanceAndIndex {
                    distance: -1.0,
                    index: -1
                };
                cluster_count
            ]
        })
        .collect();

    let mut pixel_count_sums = vec![0.0f64; cluster_count];

    for iteration in 0..MAX_ITERATIONS {
        for i in 0..cluster_count {
            for j in (i + 1)..cluster_count {
                let distance = point_provider.distance(clusters[i], clusters[j]);
                distance_to_index_matrix[j][i].distance = distance;
                distance_to_index_matrix[j][i].index = i as i64;
                distance_to_index_matrix[i][j].distance = distance;
                distance_to_index_matrix[i][j].index = j as i64;
            }
            // Sorts by distance, as Java does. A stable sort, like Java's
            // `Arrays.sort` for objects, so equal distances keep their order.
            distance_to_index_matrix[i].sort_by(|a, b| a.distance.total_cmp(&b.distance));
        }

        let mut points_moved = 0;
        for i in 0..point_count {
            let point = points[i];
            let previous_cluster_index = cluster_indices[i];
            let previous_cluster = clusters[previous_cluster_index];
            let previous_distance = point_provider.distance(point, previous_cluster);

            let mut minimum_distance = previous_distance;
            let mut new_cluster_index: Option<usize> = None;
            for j in 0..cluster_count {
                if distance_to_index_matrix[previous_cluster_index][j].distance
                    >= 4.0 * previous_distance
                {
                    continue;
                }
                let distance = point_provider.distance(point, clusters[j]);
                if distance < minimum_distance {
                    minimum_distance = distance;
                    new_cluster_index = Some(j);
                }
            }
            if let Some(new_cluster_index) = new_cluster_index {
                let distance_change = (minimum_distance.sqrt() - previous_distance.sqrt()).abs();
                if distance_change > MIN_MOVEMENT_DISTANCE {
                    points_moved += 1;
                    cluster_indices[i] = new_cluster_index;
                }
            }
        }

        if points_moved == 0 && iteration != 0 {
            break;
        }

        let mut component_a_sums = vec![0.0f64; cluster_count];
        let mut component_b_sums = vec![0.0f64; cluster_count];
        let mut component_c_sums = vec![0.0f64; cluster_count];
        for sum in pixel_count_sums.iter_mut() {
            *sum = 0.0;
        }
        for i in 0..point_count {
            let cluster_index = cluster_indices[i];
            let point = points[i];
            let count = counts[i];
            pixel_count_sums[cluster_index] += count;
            component_a_sums[cluster_index] += point[0] * count;
            component_b_sums[cluster_index] += point[1] * count;
            component_c_sums[cluster_index] += point[2] * count;
        }

        for i in 0..cluster_count {
            let count = pixel_count_sums[i];
            if count == 0.0 {
                clusters[i] = [0.0, 0.0, 0.0];
                continue;
            }
            clusters[i] = [
                component_a_sums[i] / count,
                component_b_sums[i] / count,
                component_c_sums[i] / count,
            ];
        }
    }

    let mut argb_to_population: ColorCounts = Vec::new();
    for i in 0..cluster_count {
        let count = pixel_count_sums[i];
        if count == 0.0 {
            continue;
        }
        let possible_new_cluster = point_provider.argb_from_point(clusters[i]);
        if argb_to_population
            .iter()
            .any(|(argb, _)| *argb == possible_new_cluster)
        {
            continue;
        }
        argb_to_population.push((possible_new_cluster, count as u32));
    }
    argb_to_population
}

fn reference_celebi(pixels: &[u32], max_colors: usize) -> ColorCounts {
    let mut wu = ReferenceQuantizerWu::default();
    // Like the Java library, starts k-means from the distinct Wu colours, in
    // the order in which they first appear.
    let mut wu_result: Vec<u32> = Vec::new();
    for color in wu.quantize(pixels, max_colors) {
        if !wu_result.contains(&color) {
            wu_result.push(color);
        }
    }
    reference_wsmeans(pixels, &wu_result, max_colors)
}

// ---------------------------------------------------------------------------
// The test images.

/// A small deterministic random number generator for test images.
struct TestRandom {
    state: u32,
}

impl TestRandom {
    fn new(seed: u32) -> TestRandom {
        TestRandom { state: seed }
    }

    /// A random integer in [0, bound).
    fn next_int(&mut self, bound: u32) -> u32 {
        self.state = self.state.wrapping_mul(1664525).wrapping_add(1013904223);
        ((f64::from(self.state) / 4294967296.0) * f64::from(bound)).floor() as u32
    }
}

fn opaque(red: u32, green: u32, blue: u32) -> u32 {
    argb_from_rgb(red as u8, green as u8, blue as u8)
}

/// Pixels with random colours, almost all distinct.
fn noise_image(random: &mut TestRandom, size: usize) -> Vec<u32> {
    (0..size)
        .map(|_| {
            opaque(
                random.next_int(256),
                random.next_int(256),
                random.next_int(256),
            )
        })
        .collect()
}

/// Pixels that use a few random colours.
fn palette_image(random: &mut TestRandom, size: usize, color_count: usize) -> Vec<u32> {
    let palette = noise_image(random, color_count);
    (0..size)
        .map(|_| palette[random.next_int(color_count as u32) as usize])
        .collect()
}

/// Smooth gradients with some noise, like a photo.
fn photo_image(random: &mut TestRandom, width: usize, height: usize) -> Vec<u32> {
    let clamp = |value: f64| (value + 0.5).floor().clamp(0.0, 255.0) as u32;
    let mut pixels = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let mut noise = || f64::from(random.next_int(9)) - 4.0;
            let (x, y, w, h) = (x as f64, y as f64, width as f64, height as f64);
            let red = clamp((x * 255.0) / w + noise());
            let green = clamp(128.0 + 100.0 * (y / 9.0).sin() + noise());
            let blue = clamp(((x + y) * 255.0) / (w + h) + noise());
            pixels.push(opaque(red, green, blue));
        }
    }
    pixels
}

/// The same colours, with random alpha values.
fn random_alpha(random: &mut TestRandom, pixels: &[u32]) -> Vec<u32> {
    pixels
        .iter()
        .map(|pixel| (pixel & 0xffffff) | (random.next_int(256) << 24))
        .collect()
}

fn test_images() -> Vec<(&'static str, Vec<u32>)> {
    let mut random = TestRandom::new(0x5eed);
    let photo = photo_image(&mut random, 128, 96);
    let three_colors = palette_image(&mut random, 300, 3);
    let forty_colors = palette_image(&mut random, 4000, 40);
    let four_hundred_colors = palette_image(&mut random, 8000, 400);
    let noise = noise_image(&mut random, 6000);
    let photo_alpha = random_alpha(&mut random, &photo);
    let large_photo = photo_image(&mut random, 256, 256);
    vec![
        ("empty", vec![]),
        ("one pixel", vec![opaque(12, 34, 56)]),
        ("one color", vec![opaque(200, 10, 10); 500]),
        (
            "black and white",
            vec![opaque(0, 0, 0), opaque(255, 255, 255)],
        ),
        ("3 colors", three_colors),
        ("40 colors", forty_colors),
        ("400 colors", four_hundred_colors),
        ("noise", noise),
        ("photo", photo),
        ("photo, random alpha", photo_alpha),
        ("large photo", large_photo),
    ]
}

#[test]
fn quantizer_celebi_returns_the_same_results() {
    for (name, pixels) in test_images() {
        for max_colors in [128, 16, 1, 2, 3, 255, 256] {
            assert_eq!(
                QuantizerCelebi::quantize(&pixels, max_colors),
                reference_celebi(&pixels, max_colors),
                "{name}, max_colors {max_colors}"
            );
        }
    }
}

#[test]
fn quantizer_wu_returns_the_same_results() {
    for (name, pixels) in test_images() {
        for max_colors in [128, 16, 1, 256] {
            assert_eq!(
                QuantizerWu::quantize(&pixels, max_colors),
                ReferenceQuantizerWu::default().quantize(&pixels, max_colors),
                "{name}, max_colors {max_colors}"
            );
        }
    }
}

#[test]
fn quantizer_wsmeans_returns_the_same_results_for_any_starting_clusters() {
    let mut random = TestRandom::new(0xc105);
    for (name, pixels) in test_images() {
        let starting_cluster_lists: Vec<(&str, Vec<u32>)> = vec![
            ("no starting clusters", vec![]),
            ("1 starting cluster", noise_image(&mut random, 1)),
            (
                "duplicate starting clusters",
                palette_image(&mut random, 40, 5),
            ),
            ("too many starting clusters", noise_image(&mut random, 300)),
            (
                "starting clusters from the image",
                pixels.iter().take(20).copied().collect(),
            ),
        ];
        for (clusters_name, starting_clusters) in &starting_cluster_lists {
            for max_colors in [128, 16, 1, 256] {
                assert_eq!(
                    QuantizerWsmeans::quantize(
                        &pixels,
                        starting_clusters,
                        max_colors,
                        WsmeansOptions::default()
                    ),
                    reference_wsmeans(&pixels, starting_clusters, max_colors),
                    "{name}, {clusters_name}, max_colors {max_colors}"
                );
            }
        }
    }
}
