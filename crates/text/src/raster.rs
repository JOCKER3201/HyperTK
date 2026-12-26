//! HyperTK, no upstream counterpart: glyph outlines and our coverage
//! rasteriser (8-bit coverage, nonzero winding, four subpixel x positions).

use hypertk_core::geom::Point;
use skrifa::instance::{Location, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::TableProvider;
use skrifa::{FontRef, GlyphId, MetadataProvider};

use crate::color::{self, ColorCanvas};
use crate::font_db::{FaceId, FontDb};
use crate::shape::{Font, Variation, location};

/// The cache key of a rasterised glyph.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct GlyphKey {
    /// The face.
    pub face: FaceId,
    /// Glyph id.
    pub glyph: u32,
    /// Size in 1/64 pixel.
    pub size_64: u32,
    /// Hash of the variation values (0: default instance).
    pub variations: u64,
    /// Subpixel x bin, 0..4 (quarter pixels).
    pub subpixel: u8,
}

impl GlyphKey {
    /// The key for a glyph of `font` drawn at pen position `x` (buffer
    /// pixels), and the integer pixel x where its image goes.
    pub fn new(font: &Font, glyph: u32, x: f32) -> (GlyphKey, i32) {
        let quarters = (f64::from(x) * 4.0).round() as i64;
        let pixel = quarters.div_euclid(4);
        let subpixel = quarters.rem_euclid(4) as u8;
        let key = GlyphKey {
            face: font.face,
            glyph,
            size_64: (font.size.max(0.0) * 64.0).round() as u32,
            variations: variation_hash(&font.variations),
            subpixel,
        };
        (key, pixel.clamp(i32::MIN as i64, i32::MAX as i64) as i32)
    }

    /// The size in pixels.
    fn size(&self) -> f32 {
        self.size_64 as f32 / 64.0
    }

    /// The x shift of the subpixel bin in pixels.
    fn shift(&self) -> f32 {
        f32::from(self.subpixel) / 4.0
    }
}

/// Pixel format of a glyph image.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum GlyphFormat {
    /// Coverage, one byte per pixel (outline glyphs).
    Alpha8,
    /// Premultiplied RGBA (COLR and bitmap emoji).
    Rgba8Premultiplied,
}

/// A rasterised glyph.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GlyphImage {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// From the pen position to the image's left edge.
    pub left: i32,
    /// From the baseline to the image's top edge (negative above, y down).
    pub top: i32,
    /// Format.
    pub format: GlyphFormat,
    /// Rows top to bottom, tightly packed.
    pub data: Vec<u8>,
}

/// A path command (y down, pixels).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum PathCommand {
    /// Starts a contour.
    MoveTo(Point),
    /// A line.
    LineTo(Point),
    /// A quadratic Bézier (control, end).
    QuadTo(Point, Point),
    /// A cubic Bézier (control 1, control 2, end).
    CubicTo(Point, Point, Point),
    /// Closes the contour.
    Close,
}

/// FNV-1a over the variation values sorted by tag; 0 only for none.
fn variation_hash(variations: &[Variation]) -> u64 {
    if variations.is_empty() {
        return 0;
    }
    let mut sorted: Vec<(u32, u32)> = variations
        .iter()
        .map(|v| (u32::from_be_bytes(v.tag.0), v.value.to_bits()))
        .collect();
    sorted.sort_unstable();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for (tag, value) in sorted {
        for byte in tag.to_be_bytes().into_iter().chain(value.to_be_bytes()) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    if hash == 0 { 1 } else { hash }
}

/// Collects a skrifa outline as path commands, mapped by an affine
/// transform `[xx, yx, xy, yy, dx, dy]` (font coordinates to pixels).
pub(crate) struct PathPen {
    pub(crate) path: Vec<PathCommand>,
    pub(crate) transform: [f32; 6],
}

impl PathPen {
    pub(crate) fn new(transform: [f32; 6]) -> PathPen {
        PathPen {
            path: Vec::new(),
            transform,
        }
    }

    fn map(&self, x: f32, y: f32) -> Point {
        let [xx, yx, xy, yy, dx, dy] = self.transform;
        Point::new(xx * x + xy * y + dx, yx * x + yy * y + dy)
    }
}

impl OutlinePen for PathPen {
    fn move_to(&mut self, x: f32, y: f32) {
        let p = self.map(x, y);
        self.path.push(PathCommand::MoveTo(p));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.map(x, y);
        self.path.push(PathCommand::LineTo(p));
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        let c = self.map(cx0, cy0);
        let p = self.map(x, y);
        self.path.push(PathCommand::QuadTo(c, p));
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        let c0 = self.map(cx0, cy0);
        let c1 = self.map(cx1, cy1);
        let p = self.map(x, y);
        self.path.push(PathCommand::CubicTo(c0, c1, p));
    }

    fn close(&mut self) {
        self.path.push(PathCommand::Close);
    }
}

/// Draws one glyph outline through `transform` (from font units).
pub(crate) fn glyph_path(
    font: &FontRef<'_>,
    glyph: u32,
    location: &Location,
    transform: [f32; 6],
) -> Option<Vec<PathCommand>> {
    let outline = font.outline_glyphs().get(GlyphId::new(glyph))?;
    let mut pen = PathPen::new(transform);
    let settings = DrawSettings::unhinted(Size::unscaled(), location);
    outline.draw(settings, &mut pen).ok()?;
    let drawn = pen
        .path
        .iter()
        .any(|c| !matches!(c, PathCommand::MoveTo(_) | PathCommand::Close));
    drawn.then_some(pen.path)
}

/// The control box of a path: (min x, min y, max x, max y).
pub(crate) fn path_bounds(path: &[PathCommand]) -> Option<(f32, f32, f32, f32)> {
    let mut b: Option<(f32, f32, f32, f32)> = None;
    let mut add = |p: Point| {
        b = Some(match b {
            None => (p.x, p.y, p.x, p.y),
            Some((x0, y0, x1, y1)) => (x0.min(p.x), y0.min(p.y), x1.max(p.x), y1.max(p.y)),
        });
    };
    for c in path {
        match *c {
            PathCommand::MoveTo(p) | PathCommand::LineTo(p) => add(p),
            PathCommand::QuadTo(c, p) => {
                add(c);
                add(p);
            }
            PathCommand::CubicTo(c0, c1, p) => {
                add(c0);
                add(c1);
                add(p);
            }
            PathCommand::Close => {}
        }
    }
    b.filter(|(x0, y0, x1, y1)| {
        x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()
    })
}

/// Rasterises glyphs; keeps scratch buffers between calls.
pub struct Rasterizer {
    scratch: Vec<f32>,
}

impl Default for Rasterizer {
    fn default() -> Self {
        Rasterizer::new()
    }
}

/// The largest glyph image side in pixels (larger glyphs are not drawn).
const MAX_GLYPH_SIDE: u32 = 4096;

impl Rasterizer {
    /// A rasteriser.
    pub fn new() -> Rasterizer {
        Rasterizer {
            scratch: Vec::new(),
        }
    }

    /// The outline of a glyph at the key's size and variations, shifted by
    /// the subpixel bin (hinting off). `None` for empty glyphs.
    pub fn outline(
        &mut self,
        db: &FontDb,
        key: &GlyphKey,
        variations: &[Variation],
    ) -> Option<Vec<PathCommand>> {
        let data = db.data(key.face)?;
        let font = data.font_ref()?;
        let location = location(&font, variations);
        let scale = key.size() / f32::from(font.head().ok()?.units_per_em().max(1));
        glyph_path(
            &font,
            key.glyph,
            &location,
            [scale, 0.0, 0.0, -scale, key.shift(), 0.0],
        )
    }

    /// Rasterises a glyph: coverage for outlines, RGBA for COLR (v0 layers;
    /// v1 gradients where supported) and CBDT bitmaps (scaled). `None` for
    /// empty glyphs.
    pub fn rasterize(
        &mut self,
        db: &FontDb,
        key: &GlyphKey,
        variations: &[Variation],
    ) -> Option<GlyphImage> {
        if key.size_64 == 0 {
            return None;
        }
        let data = db.data(key.face)?;
        let font = data.font_ref()?;
        let is_color = db.face(key.face).is_some_and(|f| f.color);
        if is_color {
            let location = location(&font, variations);
            if let Some(image) =
                color::paint_colr(&font, key.glyph, &location, key.size(), key.shift())
            {
                return Some(image);
            }
            if let Some(image) = color::bitmap_glyph(&font, key.glyph, key.size(), key.shift()) {
                return Some(image);
            }
        }
        let path = self.outline(db, key, variations)?;
        let (x0, y0, x1, y1) = path_bounds(&path)?;
        let left = x0.floor() as i32;
        let top = y0.floor() as i32;
        let width = (x1.ceil() as i32 - left).max(0) as u32;
        let height = (y1.ceil() as i32 - top).max(0) as u32;
        if width == 0 || height == 0 || width > MAX_GLYPH_SIDE || height > MAX_GLYPH_SIDE {
            return None;
        }
        let offset = Point::new(-(left as f32), -(top as f32));
        fill_coverage(&path, offset, width, height, &mut self.scratch);
        let data = quantize(&self.scratch);
        Some(GlyphImage {
            width,
            height,
            left,
            top,
            format: GlyphFormat::Alpha8,
            data,
        })
    }
}

/// Coverage in 0..=1 to 8 bits, rounded to nearest.
pub(crate) fn quantize(coverage: &[f32]) -> Vec<u8> {
    coverage
        .iter()
        .map(|c| (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
        .collect()
}

/// Fills a path (nonzero winding) into an 8-bit coverage image of
/// `width × height`, with `offset` added to every point.
pub fn fill_path(path: &[PathCommand], offset: Point, width: u32, height: u32) -> Vec<u8> {
    let mut coverage = Vec::new();
    fill_coverage(path, offset, width, height, &mut coverage);
    quantize(&coverage)
}

/// Fills a path into floating-point coverage (0..=1 per pixel).
pub(crate) fn fill_coverage(
    path: &[PathCommand],
    offset: Point,
    width: u32,
    height: u32,
    out: &mut Vec<f32>,
) {
    let mut acc = Accumulator::new(width as usize, height as usize);
    let tr = |p: Point| Point::new(p.x + offset.x, p.y + offset.y);
    let mut start = Point::ZERO;
    let mut current = Point::ZERO;
    let mut open = false;
    for command in path {
        match *command {
            PathCommand::MoveTo(p) => {
                if open {
                    acc.line(current, start);
                }
                start = tr(p);
                current = start;
                open = true;
            }
            PathCommand::LineTo(p) => {
                let p = tr(p);
                acc.line(current, p);
                current = p;
                open = true;
            }
            PathCommand::QuadTo(c, p) => {
                let (c, p) = (tr(c), tr(p));
                flatten_quad(&mut acc, current, c, p);
                current = p;
                open = true;
            }
            PathCommand::CubicTo(c0, c1, p) => {
                let (c0, c1, p) = (tr(c0), tr(c1), tr(p));
                flatten_cubic(&mut acc, current, c0, c1, p);
                current = p;
                open = true;
            }
            PathCommand::Close => {
                if open {
                    acc.line(current, start);
                }
                current = start;
                open = false;
            }
        }
    }
    if open {
        acc.line(current, start);
    }
    acc.finish(out);
}

/// Largest distance in pixels between a curve and its flattened polygon.
const FLATTEN_TOLERANCE: f32 = 0.05;
const MAX_CURVE_SEGMENTS: usize = 256;

fn lerp(a: Point, b: Point, t: f32) -> Point {
    Point::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
}

fn flatten_quad(acc: &mut Accumulator, p0: Point, p1: Point, p2: Point) {
    // Uniform subdivision error of a quadratic: |p0 - 2 p1 + p2| / (8 n²).
    let dd = ((p0.x - 2.0 * p1.x + p2.x).powi(2) + (p0.y - 2.0 * p1.y + p2.y).powi(2)).sqrt();
    let n = ((dd / (8.0 * FLATTEN_TOLERANCE)).sqrt().ceil() as usize).clamp(1, MAX_CURVE_SEGMENTS);
    let mut prev = p0;
    for i in 1..=n {
        let t = i as f32 / n as f32;
        let p = lerp(lerp(p0, p1, t), lerp(p1, p2, t), t);
        acc.line(prev, p);
        prev = p;
    }
}

fn flatten_cubic(acc: &mut Accumulator, p0: Point, p1: Point, p2: Point, p3: Point) {
    // Uniform subdivision error of a cubic is at most 3/4 · max second
    // difference / n².
    let d1 = ((p0.x - 2.0 * p1.x + p2.x).powi(2) + (p0.y - 2.0 * p1.y + p2.y).powi(2)).sqrt();
    let d2 = ((p1.x - 2.0 * p2.x + p3.x).powi(2) + (p1.y - 2.0 * p2.y + p3.y).powi(2)).sqrt();
    let dd = d1.max(d2);
    let n = ((0.75 * dd / FLATTEN_TOLERANCE).sqrt().ceil() as usize).clamp(1, MAX_CURVE_SEGMENTS);
    let mut prev = p0;
    for i in 1..=n {
        let t = i as f32 / n as f32;
        let a = lerp(p0, p1, t);
        let b = lerp(p1, p2, t);
        let c = lerp(p2, p3, t);
        let p = lerp(lerp(a, b, t), lerp(b, c, t), t);
        acc.line(prev, p);
        prev = p;
    }
}

/// Signed area accumulation: every line adds, per pixel it crosses, the
/// part of its vertical extent times the pixel area right of it; the
/// running sum along a row is then the winding-weighted coverage, exact for
/// pixels crossed by one edge.
struct Accumulator {
    width: usize,
    height: usize,
    /// `height` rows of `width + 1` cells (the last one takes what falls
    /// right of the image).
    cells: Vec<f32>,
}

impl Accumulator {
    fn new(width: usize, height: usize) -> Accumulator {
        Accumulator {
            width,
            height,
            cells: vec![0.0; (width + 1) * height],
        }
    }

    fn line(&mut self, p0: Point, p1: Point) {
        if p0.y == p1.y
            || !(p0.x.is_finite() && p0.y.is_finite() && p1.x.is_finite() && p1.y.is_finite())
        {
            return;
        }
        let (dir, a, b) = if p0.y < p1.y {
            (1.0, p0, p1)
        } else {
            (-1.0, p1, p0)
        };
        let dxdy = (b.x - a.x) / (b.y - a.y);
        let y_start = a.y.max(0.0);
        let y_end = b.y.min(self.height as f32);
        if y_start >= y_end {
            return;
        }
        let first = y_start.floor() as usize;
        let last = (y_end.ceil() as usize).min(self.height);
        for row in first..last {
            let ya = y_start.max(row as f32);
            let yb = y_end.min(row as f32 + 1.0);
            if yb <= ya {
                continue;
            }
            let xa = a.x + (ya - a.y) * dxdy;
            let xb = a.x + (yb - a.y) * dxdy;
            self.row_span(row, xa, xb, (yb - ya) * dir);
        }
    }

    /// One row's piece of a line from x `x0` to `x1` with signed height `dy`.
    fn row_span(&mut self, row: usize, x0: f32, x1: f32, dy: f32) {
        let (lo, hi) = if x0 <= x1 { (x0, x1) } else { (x1, x0) };
        let c_lo = lo.floor();
        let c_hi = hi.floor();
        if c_lo == c_hi || hi - lo < 1e-6 {
            self.cell(row, c_lo, lo, hi, dy);
            return;
        }
        let first = c_lo as i64;
        let last = c_hi as i64;
        let span = hi - lo;
        for c in first..=last {
            let s = lo.max(c as f32);
            let e = hi.min(c as f32 + 1.0);
            if e <= s {
                continue;
            }
            self.cell(row, c as f32, s, e, dy * (e - s) / span);
        }
    }

    /// Adds a piece inside pixel column `column` from `xs` to `xe`.
    fn cell(&mut self, row: usize, column: f32, xs: f32, xe: f32, dy: f32) {
        let stride = self.width + 1;
        let base = row * stride;
        if column < 0.0 {
            self.cells[base] += dy;
            return;
        }
        let c = column as usize;
        if c >= self.width {
            return;
        }
        let mid = ((xs + xe) * 0.5 - column).clamp(0.0, 1.0);
        let right = dy * (1.0 - mid);
        self.cells[base + c] += right;
        self.cells[base + c + 1] += dy - right;
    }

    fn finish(&self, out: &mut Vec<f32>) {
        out.clear();
        out.reserve(self.width * self.height);
        let stride = self.width + 1;
        for row in 0..self.height {
            let mut sum = 0.0f32;
            for c in 0..self.width {
                sum += self.cells[row * stride + c];
                out.push(sum.abs().min(1.0));
            }
        }
    }
}

/// A canvas the colour painter draws on: the image size and placement.
pub(crate) fn canvas_for(bounds: (f32, f32, f32, f32)) -> Option<ColorCanvas> {
    let (x0, y0, x1, y1) = bounds;
    let left = x0.floor() as i32;
    let top = y0.floor() as i32;
    let width = (x1.ceil() as i32 - left).max(0) as u32;
    let height = (y1.ceil() as i32 - top).max(0) as u32;
    if width == 0 || height == 0 || width > MAX_GLYPH_SIDE || height > MAX_GLYPH_SIDE {
        return None;
    }
    Some(ColorCanvas::new(left, top, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> Vec<PathCommand> {
        vec![
            PathCommand::MoveTo(Point::new(x0, y0)),
            PathCommand::LineTo(Point::new(x1, y0)),
            PathCommand::LineTo(Point::new(x1, y1)),
            PathCommand::LineTo(Point::new(x0, y1)),
            PathCommand::Close,
        ]
    }

    #[test]
    fn key_bins_quarter_pixels() {
        let font = Font {
            face: FaceId(3),
            size: 14.0,
            variations: Vec::new(),
            features: Vec::new(),
        };
        let (k, x) = GlyphKey::new(&font, 7, 10.30);
        assert_eq!((x, k.subpixel, k.size_64, k.variations), (10, 1, 896, 0));
        let (k, x) = GlyphKey::new(&font, 7, 10.88);
        assert_eq!((x, k.subpixel), (11, 0));
        let (k, x) = GlyphKey::new(&font, 7, -0.3);
        assert_eq!((x, k.subpixel), (-1, 3));
        let var = Font {
            variations: vec![Variation {
                tag: crate::Tag::new(b"wght"),
                value: 500.0,
            }],
            ..font.clone()
        };
        assert_ne!(GlyphKey::new(&var, 7, 0.0).0.variations, 0);
    }

    #[test]
    fn accumulator_overflow_cells() {
        // A shape partly outside the image on every side is clipped.
        let cov = fill_path(&rect(-3.0, -3.0, 2.0, 2.0), Point::ZERO, 4, 4);
        let full: u32 = cov.iter().map(|&c| u32::from(c)).sum();
        assert_eq!(full, 4 * 255);
        assert_eq!(&cov[0..4], &[255, 255, 0, 0]);
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;

    fn polygon(points: &[(f32, f32)]) -> Vec<PathCommand> {
        let mut path = vec![PathCommand::MoveTo(Point::new(points[0].0, points[0].1))];
        for p in &points[1..] {
            path.push(PathCommand::LineTo(Point::new(p.0, p.1)));
        }
        path.push(PathCommand::Close);
        path
    }

    fn sum(cov: &[u8]) -> u32 {
        cov.iter().map(|&c| u32::from(c)).sum()
    }

    #[test]
    fn integer_square() {
        let path = polygon(&[(2.0, 1.0), (6.0, 1.0), (6.0, 5.0), (2.0, 5.0)]);
        let cov = fill_path(&path, Point::ZERO, 8, 8);
        // 4 × 4 fully covered pixels.
        assert_eq!(sum(&cov), 16 * 255);
        assert_eq!(cov[8 + 2], 255);
        assert_eq!(cov[8 + 1], 0);
    }

    #[test]
    fn half_pixel_square() {
        // [0.5, 4.5]²: 9 full pixels, 12 edge pixels at 1/2, 4 corners at
        // 1/4; 8-bit rounding: 127.5 → 128, 63.75 → 64.
        let path = polygon(&[(0.5, 0.5), (4.5, 0.5), (4.5, 4.5), (0.5, 4.5)]);
        let cov = fill_path(&path, Point::ZERO, 5, 5);
        assert_eq!(sum(&cov), 9 * 255 + 12 * 128 + 4 * 64);
        assert_eq!(cov[0], 64);
        assert_eq!(cov[1], 128);
        assert_eq!(cov[6], 255);
    }

    #[test]
    fn offset_is_applied() {
        let path = polygon(&[(0.0, 0.0), (2.0, 0.0), (2.0, 2.0), (0.0, 2.0)]);
        let cov = fill_path(&path, Point::new(1.0, 1.0), 4, 4);
        assert_eq!(cov[5], 255);
        assert_eq!(cov[0], 0);
        assert_eq!(sum(&cov), 4 * 255);
    }

    #[test]
    fn right_triangle() {
        // Legs of 8 on integer coordinates: 28 full pixels below the
        // diagonal and 8 diagonal pixels covered by exactly 1/2.
        let path = polygon(&[(0.0, 0.0), (8.0, 0.0), (0.0, 8.0)]);
        let cov = fill_path(&path, Point::ZERO, 8, 8);
        assert_eq!(sum(&cov), 28 * 255 + 8 * 128);
        assert_eq!(cov[7], 128);
        assert_eq!(cov[6], 255);
        assert_eq!(cov[8 + 7], 0);
    }

    #[test]
    fn circle_polygon_area() {
        // A regular 64-gon of radius 10: area = n/2 · r² · sin(2π/n).
        let n = 64;
        let r = 10.0f32;
        let points: Vec<(f32, f32)> = (0..n)
            .map(|i| {
                let a = i as f32 * std::f32::consts::TAU / n as f32;
                (12.0 + r * a.cos(), 12.0 + r * a.sin())
            })
            .collect();
        let area = 0.5 * n as f32 * r * r * (std::f32::consts::TAU / n as f32).sin();
        let mut cov = Vec::new();
        fill_coverage(&polygon(&points), Point::ZERO, 24, 24, &mut cov);
        let total: f32 = cov.iter().sum();
        assert!((total - area).abs() < 0.01, "{total} vs {area}");
        let bytes = sum(&quantize(&cov)) as f32 / 255.0;
        // Rounding moves each of the ~130 edge pixels by at most 1/510.
        assert!((bytes - area).abs() < 0.3, "{bytes} vs {area}");
    }

    #[test]
    fn nonzero_winding() {
        // Two overlapping squares wound the same way: the union.
        let mut path = polygon(&[(0.0, 0.0), (4.0, 0.0), (4.0, 4.0), (0.0, 4.0)]);
        path.extend(polygon(&[(2.0, 2.0), (6.0, 2.0), (6.0, 6.0), (2.0, 6.0)]));
        assert_eq!(
            sum(&fill_path(&path, Point::ZERO, 6, 6)),
            (16 + 16 - 4) * 255
        );
        // A counter-wound inner square: a hole.
        let mut path = polygon(&[(0.0, 0.0), (6.0, 0.0), (6.0, 6.0), (0.0, 6.0)]);
        path.extend(polygon(&[(2.0, 2.0), (2.0, 4.0), (4.0, 4.0), (4.0, 2.0)]));
        assert_eq!(sum(&fill_path(&path, Point::ZERO, 6, 6)), (36 - 4) * 255);
    }

    #[test]
    fn quadratic_curve_area() {
        // The region between a parabola arc and its chord has 2/3 of the
        // area of the triangle of its control points.
        let path = vec![
            PathCommand::MoveTo(Point::new(0.0, 10.0)),
            PathCommand::QuadTo(Point::new(5.0, 0.0), Point::new(10.0, 10.0)),
            PathCommand::Close,
        ];
        let mut cov = Vec::new();
        fill_coverage(&path, Point::ZERO, 10, 10, &mut cov);
        let total: f32 = cov.iter().sum();
        let expected = 2.0 / 3.0 * 0.5 * 10.0 * 10.0;
        // Flattening stays within FLATTEN_TOLERANCE of the arc (about
        // 22 px long), so the inscribed polygon loses less than
        // tolerance × length of area.
        let bound = FLATTEN_TOLERANCE * 22.5;
        assert!(
            total <= expected && expected - total < bound,
            "{total} vs {expected}"
        );
    }

    #[test]
    fn empty_and_open_paths() {
        assert_eq!(fill_path(&[], Point::ZERO, 3, 3), vec![0; 9]);
        // An unclosed contour is closed implicitly.
        let path = vec![
            PathCommand::MoveTo(Point::new(0.0, 0.0)),
            PathCommand::LineTo(Point::new(2.0, 0.0)),
            PathCommand::LineTo(Point::new(2.0, 2.0)),
            PathCommand::LineTo(Point::new(0.0, 2.0)),
        ];
        assert_eq!(sum(&fill_path(&path, Point::ZERO, 2, 2)), 4 * 255);
    }
}
