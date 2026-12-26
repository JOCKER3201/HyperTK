//! HyperTK, no upstream counterpart: colour glyphs.
//!
//! COLR v0 and v1 paint graphs (as far as `skrifa` resolves them) are drawn
//! by a small software painter into premultiplied RGBA: clips are coverage
//! masks filled by our rasteriser, brushes are solid colours and linear,
//! radial and sweep gradients, layers composite with the Porter-Duff and
//! separable blend modes. CBDT/sbix bitmaps are decoded (`png`) and scaled.
//!
//! TODO: the non-separable blend modes (`HslHue`, `HslSaturation`,
//! `HslColor`, `HslLuminosity`) composite as `SrcOver`; the foreground
//! colour (palette index 0xFFFF) is opaque black, since the glyph image
//! does not know the text colour.

use skrifa::color::{
    Brush, ColorGlyphFormat, ColorPainter, ColorStop, CompositeMode, Extend, Transform,
};
use skrifa::instance::{Location, Size};
use skrifa::raw::TableProvider;
use skrifa::raw::types::BoundingBox;
use skrifa::{FontRef, GlyphId, MetadataProvider};

use crate::raster::{
    GlyphFormat, GlyphImage, PathCommand, canvas_for, fill_coverage, glyph_path, path_bounds,
};
use hypertk_core::geom::Point;

/// The image a colour glyph is painted into, placed relative to the pen.
pub(crate) struct ColorCanvas {
    left: i32,
    top: i32,
    width: u32,
    height: u32,
}

impl ColorCanvas {
    pub(crate) fn new(left: i32, top: i32, width: u32, height: u32) -> ColorCanvas {
        ColorCanvas {
            left,
            top,
            width,
            height,
        }
    }

    fn len(&self) -> usize {
        self.width as usize * self.height as usize
    }
}

fn elements(t: &Transform) -> [f32; 6] {
    [t.xx, t.yx, t.xy, t.yy, t.dx, t.dy]
}

fn translate(dx: f32, dy: f32) -> Transform {
    Transform {
        dx,
        dy,
        ..Transform::IDENTITY
    }
}

fn invert(t: &Transform) -> Option<Transform> {
    let det = t.xx * t.yy - t.xy * t.yx;
    if det.abs() < 1e-12 || !det.is_finite() {
        return None;
    }
    let inv = 1.0 / det;
    let xx = t.yy * inv;
    let xy = -t.xy * inv;
    let yx = -t.yx * inv;
    let yy = t.xx * inv;
    Some(Transform {
        xx,
        yx,
        xy,
        yy,
        dx: -(xx * t.dx + xy * t.dy),
        dy: -(yx * t.dx + yy * t.dy),
    })
}

/// Collects the pixel bounds of everything a COLR glyph clips to.
struct BoundsPainter<'a> {
    font: &'a FontRef<'a>,
    location: &'a Location,
    base: Transform,
    transforms: Vec<Transform>,
    bounds: Option<(f32, f32, f32, f32)>,
}

impl BoundsPainter<'_> {
    fn current(&self) -> Transform {
        self.base * *self.transforms.last().unwrap_or(&Transform::IDENTITY)
    }

    fn add(&mut self, path: &[PathCommand]) {
        if let Some((x0, y0, x1, y1)) = path_bounds(path) {
            self.bounds = Some(match self.bounds {
                None => (x0, y0, x1, y1),
                Some((a, b, c, d)) => (a.min(x0), b.min(y0), c.max(x1), d.max(y1)),
            });
        }
    }
}

impl ColorPainter for BoundsPainter<'_> {
    fn push_transform(&mut self, transform: Transform) {
        let top = *self.transforms.last().unwrap_or(&Transform::IDENTITY);
        self.transforms.push(top * transform);
    }

    fn pop_transform(&mut self) {
        self.transforms.pop();
    }

    fn push_clip_glyph(&mut self, glyph_id: GlyphId) {
        if let Some(path) = glyph_path(
            self.font,
            glyph_id.to_u32(),
            self.location,
            elements(&self.current()),
        ) {
            self.add(&path);
        }
    }

    fn push_clip_box(&mut self, _clip_box: BoundingBox<f32>) {}

    fn pop_clip(&mut self) {}

    fn fill(&mut self, _brush: Brush<'_>) {}

    fn push_layer(&mut self, _composite_mode: CompositeMode) {}
}

type Rgba = [f32; 4];

/// Paints a COLR glyph.
struct Painter<'a> {
    font: &'a FontRef<'a>,
    location: &'a Location,
    /// Font units to canvas pixels.
    base: Transform,
    width: usize,
    height: usize,
    transforms: Vec<Transform>,
    clips: Vec<Vec<f32>>,
    layers: Vec<Vec<Rgba>>,
    palette: Vec<Rgba>,
    scratch: Vec<f32>,
}

impl Painter<'_> {
    fn current(&self) -> Transform {
        self.base * *self.transforms.last().unwrap_or(&Transform::IDENTITY)
    }

    fn push_clip_path(&mut self, path: Option<Vec<PathCommand>>) {
        let len = self.width * self.height;
        let mut mask = match path {
            Some(path) => {
                fill_coverage(
                    &path,
                    Point::ZERO,
                    self.width as u32,
                    self.height as u32,
                    &mut self.scratch,
                );
                self.scratch.clone()
            }
            None => vec![0.0; len],
        };
        if let Some(parent) = self.clips.last() {
            for (m, p) in mask.iter_mut().zip(parent) {
                *m *= p;
            }
        }
        self.clips.push(mask);
    }

    fn color(&self, palette_index: u16, alpha: f32) -> Rgba {
        let c = if palette_index == 0xFFFF {
            [0.0, 0.0, 0.0, 1.0]
        } else {
            self.palette
                .get(palette_index as usize)
                .copied()
                .unwrap_or([0.0, 0.0, 0.0, 1.0])
        };
        let a = (c[3] * alpha).clamp(0.0, 1.0);
        [c[0] * a, c[1] * a, c[2] * a, a]
    }

    fn stop_color(&self, stops: &[ColorStop], t: f32) -> Rgba {
        let Some(first) = stops.first() else {
            return [0.0; 4];
        };
        if t <= first.offset {
            return self.color(first.palette_index, first.alpha);
        }
        for pair in stops.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            if t <= b.offset {
                let span = b.offset - a.offset;
                let f = if span > 0.0 {
                    (t - a.offset) / span
                } else {
                    1.0
                };
                let ca = self.color(a.palette_index, a.alpha);
                let cb = self.color(b.palette_index, b.alpha);
                return [
                    ca[0] + (cb[0] - ca[0]) * f,
                    ca[1] + (cb[1] - ca[1]) * f,
                    ca[2] + (cb[2] - ca[2]) * f,
                    ca[3] + (cb[3] - ca[3]) * f,
                ];
            }
        }
        let last = stops[stops.len() - 1];
        self.color(last.palette_index, last.alpha)
    }
}

fn extend_t(t: f32, extend: Extend) -> f32 {
    match extend {
        Extend::Repeat => t - t.floor(),
        Extend::Reflect => {
            let m = t.rem_euclid(2.0);
            if m > 1.0 { 2.0 - m } else { m }
        }
        _ => t.clamp(0.0, 1.0),
    }
}

/// A brush with sorted stops, evaluated at font-space points.
enum Shader {
    Solid(Rgba),
    Linear {
        p0: (f32, f32),
        d: (f32, f32),
        stops: Vec<ColorStop>,
        extend: Extend,
    },
    Radial {
        c0: (f32, f32),
        r0: f32,
        cd: (f32, f32),
        dr: f32,
        stops: Vec<ColorStop>,
        extend: Extend,
    },
    Sweep {
        c0: (f32, f32),
        start: f32,
        end: f32,
        stops: Vec<ColorStop>,
        extend: Extend,
    },
}

fn sorted(stops: &[ColorStop]) -> Vec<ColorStop> {
    let mut v = stops.to_vec();
    v.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    v
}

impl Shader {
    fn new(painter: &Painter<'_>, brush: &Brush<'_>) -> Shader {
        match brush {
            Brush::Solid {
                palette_index,
                alpha,
            } => Shader::Solid(painter.color(*palette_index, *alpha)),
            Brush::LinearGradient {
                p0,
                p1,
                color_stops,
                extend,
            } => Shader::Linear {
                p0: (p0.x, p0.y),
                d: (p1.x - p0.x, p1.y - p0.y),
                stops: sorted(color_stops),
                extend: *extend,
            },
            Brush::RadialGradient {
                c0,
                r0,
                c1,
                r1,
                color_stops,
                extend,
            } => Shader::Radial {
                c0: (c0.x, c0.y),
                r0: *r0,
                cd: (c1.x - c0.x, c1.y - c0.y),
                dr: r1 - r0,
                stops: sorted(color_stops),
                extend: *extend,
            },
            Brush::SweepGradient {
                c0,
                start_angle,
                end_angle,
                color_stops,
                extend,
            } => Shader::Sweep {
                c0: (c0.x, c0.y),
                start: *start_angle,
                end: *end_angle,
                stops: sorted(color_stops),
                extend: *extend,
            },
        }
    }

    fn eval(&self, painter: &Painter<'_>, x: f32, y: f32) -> Rgba {
        match self {
            Shader::Solid(c) => *c,
            Shader::Linear {
                p0,
                d,
                stops,
                extend,
            } => {
                let len2 = d.0 * d.0 + d.1 * d.1;
                if len2 <= 0.0 {
                    return painter.stop_color(stops, 0.0);
                }
                let t = ((x - p0.0) * d.0 + (y - p0.1) * d.1) / len2;
                painter.stop_color(stops, extend_t(t, *extend))
            }
            Shader::Radial {
                c0,
                r0,
                cd,
                dr,
                stops,
                extend,
            } => {
                // Two-point conical: the largest t with |p - c(t)| = r(t),
                // r(t) >= 0.
                let pd = (x - c0.0, y - c0.1);
                let a = cd.0 * cd.0 + cd.1 * cd.1 - dr * dr;
                let b = pd.0 * cd.0 + pd.1 * cd.1 + r0 * dr;
                let c = pd.0 * pd.0 + pd.1 * pd.1 - r0 * r0;
                let t = if a.abs() < 1e-6 {
                    if b.abs() < 1e-6 {
                        return [0.0; 4];
                    }
                    let t = c / (2.0 * b);
                    if r0 + t * dr < 0.0 {
                        return [0.0; 4];
                    }
                    t
                } else {
                    let disc = b * b - a * c;
                    if disc < 0.0 {
                        return [0.0; 4];
                    }
                    let s = disc.sqrt();
                    let (t1, t2) = ((b + s) / a, (b - s) / a);
                    let (hi, lo) = if t1 > t2 { (t1, t2) } else { (t2, t1) };
                    if r0 + hi * dr >= 0.0 {
                        hi
                    } else if r0 + lo * dr >= 0.0 {
                        lo
                    } else {
                        return [0.0; 4];
                    }
                };
                painter.stop_color(stops, extend_t(t, *extend))
            }
            Shader::Sweep {
                c0,
                start,
                end,
                stops,
                extend,
            } => {
                // skrifa gives the angles clockwise, in degrees.
                let mut angle = (-(y - c0.1)).atan2(x - c0.0).to_degrees();
                if angle < 0.0 {
                    angle += 360.0;
                }
                let span = end - start;
                if span.abs() < 1e-6 {
                    return painter.stop_color(stops, if angle < *start { 0.0 } else { 1.0 });
                }
                let t = (angle - start) / span;
                painter.stop_color(stops, extend_t(t, *extend))
            }
        }
    }
}

fn blend_channel(mode: CompositeMode, cs: f32, cd: f32) -> f32 {
    match mode {
        CompositeMode::Multiply => cs * cd,
        CompositeMode::Screen => cs + cd - cs * cd,
        CompositeMode::Overlay => blend_channel(CompositeMode::HardLight, cd, cs),
        CompositeMode::Darken => cs.min(cd),
        CompositeMode::Lighten => cs.max(cd),
        CompositeMode::ColorDodge => {
            if cd == 0.0 {
                0.0
            } else if cs >= 1.0 {
                1.0
            } else {
                (cd / (1.0 - cs)).min(1.0)
            }
        }
        CompositeMode::ColorBurn => {
            if cd >= 1.0 {
                1.0
            } else if cs <= 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - cd) / cs).min(1.0)
            }
        }
        CompositeMode::HardLight => {
            if cs <= 0.5 {
                cd * 2.0 * cs
            } else {
                let s = 2.0 * cs - 1.0;
                cd + s - cd * s
            }
        }
        CompositeMode::SoftLight => {
            if cs <= 0.5 {
                cd - (1.0 - 2.0 * cs) * cd * (1.0 - cd)
            } else {
                let d = if cd <= 0.25 {
                    ((16.0 * cd - 12.0) * cd + 4.0) * cd
                } else {
                    cd.sqrt()
                };
                cd + (2.0 * cs - 1.0) * (d - cd)
            }
        }
        CompositeMode::Difference => (cs - cd).abs(),
        CompositeMode::Exclusion => cs + cd - 2.0 * cs * cd,
        _ => cs,
    }
}

/// Composites premultiplied `s` onto `d`.
fn composite(mode: CompositeMode, s: Rgba, d: Rgba) -> Rgba {
    let (sa, da) = (s[3], d[3]);
    let pd = |fa: f32, fb: f32| -> Rgba {
        [
            s[0] * fa + d[0] * fb,
            s[1] * fa + d[1] * fb,
            s[2] * fa + d[2] * fb,
            s[3] * fa + d[3] * fb,
        ]
    };
    match mode {
        CompositeMode::Clear => [0.0; 4],
        CompositeMode::Src => s,
        CompositeMode::Dest => d,
        CompositeMode::DestOver => pd(1.0 - da, 1.0),
        CompositeMode::SrcIn => pd(da, 0.0),
        CompositeMode::DestIn => pd(0.0, sa),
        CompositeMode::SrcOut => pd(1.0 - da, 0.0),
        CompositeMode::DestOut => pd(0.0, 1.0 - sa),
        CompositeMode::SrcAtop => pd(da, 1.0 - sa),
        CompositeMode::DestAtop => pd(1.0 - da, sa),
        CompositeMode::Xor => pd(1.0 - da, 1.0 - sa),
        CompositeMode::Plus => [
            (s[0] + d[0]).min(1.0),
            (s[1] + d[1]).min(1.0),
            (s[2] + d[2]).min(1.0),
            (s[3] + d[3]).min(1.0),
        ],
        CompositeMode::Screen
        | CompositeMode::Overlay
        | CompositeMode::Darken
        | CompositeMode::Lighten
        | CompositeMode::ColorDodge
        | CompositeMode::ColorBurn
        | CompositeMode::HardLight
        | CompositeMode::SoftLight
        | CompositeMode::Difference
        | CompositeMode::Exclusion
        | CompositeMode::Multiply => {
            // W3C Compositing: co = (1 - ab) cs·as + (1 - as) cb·ab +
            // as·ab·B(cb, cs), on unpremultiplied colours.
            let mut out = [0.0; 4];
            for i in 0..3 {
                let cs = if sa > 0.0 { s[i] / sa } else { 0.0 };
                let cd = if da > 0.0 { d[i] / da } else { 0.0 };
                out[i] =
                    (1.0 - da) * s[i] + (1.0 - sa) * d[i] + sa * da * blend_channel(mode, cs, cd);
            }
            out[3] = sa + da - sa * da;
            out
        }
        // SrcOver, the HSL modes (TODO) and unknown values.
        _ => pd(1.0, 1.0 - sa),
    }
}

impl ColorPainter for Painter<'_> {
    fn push_transform(&mut self, transform: Transform) {
        let top = *self.transforms.last().unwrap_or(&Transform::IDENTITY);
        self.transforms.push(top * transform);
    }

    fn pop_transform(&mut self) {
        self.transforms.pop();
    }

    fn push_clip_glyph(&mut self, glyph_id: GlyphId) {
        let path = glyph_path(
            self.font,
            glyph_id.to_u32(),
            self.location,
            elements(&self.current()),
        );
        self.push_clip_path(path);
    }

    fn push_clip_box(&mut self, clip_box: BoundingBox<f32>) {
        let t = self.current();
        let corner = |x: f32, y: f32| {
            let (px, py) = t.transform(x, y);
            Point::new(px, py)
        };
        let path = vec![
            PathCommand::MoveTo(corner(clip_box.x_min, clip_box.y_min)),
            PathCommand::LineTo(corner(clip_box.x_max, clip_box.y_min)),
            PathCommand::LineTo(corner(clip_box.x_max, clip_box.y_max)),
            PathCommand::LineTo(corner(clip_box.x_min, clip_box.y_max)),
            PathCommand::Close,
        ];
        self.push_clip_path(Some(path));
    }

    fn pop_clip(&mut self) {
        self.clips.pop();
    }

    fn fill(&mut self, brush: Brush<'_>) {
        let Some(inverse) = invert(&self.current()) else {
            return;
        };
        let shader = Shader::new(self, &brush);
        let (w, h) = (self.width, self.height);
        let mut pixels = std::mem::take(self.layers.last_mut().expect("a base layer"));
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let cov = self.clips.last().map_or(1.0, |m| m[i]);
                if cov <= 0.0 {
                    continue;
                }
                let (fx, fy) = inverse.transform(x as f32 + 0.5, y as f32 + 0.5);
                let c = shader.eval(self, fx, fy);
                let src = [c[0] * cov, c[1] * cov, c[2] * cov, c[3] * cov];
                pixels[i] = composite(CompositeMode::SrcOver, src, pixels[i]);
            }
        }
        *self.layers.last_mut().expect("a base layer") = pixels;
    }

    fn push_layer(&mut self, _composite_mode: CompositeMode) {
        self.layers.push(vec![[0.0; 4]; self.width * self.height]);
    }

    fn pop_layer_with_mode(&mut self, composite_mode: CompositeMode) {
        if self.layers.len() < 2 {
            return;
        }
        let top = self.layers.pop().expect("checked");
        let below = self.layers.last_mut().expect("checked");
        for (d, s) in below.iter_mut().zip(top) {
            *d = composite(composite_mode, s, *d);
        }
    }
}

fn to_rgba8(pixels: &[Rgba]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pixels.len() * 4);
    for p in pixels {
        let a = p[3].clamp(0.0, 1.0);
        for c in [
            p[0].clamp(0.0, a),
            p[1].clamp(0.0, a),
            p[2].clamp(0.0, a),
            a,
        ] {
            out.push((c * 255.0 + 0.5) as u8);
        }
    }
    out
}

/// Paints a COLR glyph at `size` pixels with the pen shifted by `shift`.
pub(crate) fn paint_colr(
    font: &FontRef<'_>,
    glyph: u32,
    location: &Location,
    size: f32,
    shift: f32,
) -> Option<GlyphImage> {
    let glyph_id = GlyphId::new(glyph);
    let color_glyph = font.color_glyphs().get(glyph_id)?;
    let upem = f32::from(font.head().ok()?.units_per_em().max(1));
    let s = size / upem;
    let base = Transform {
        xx: s,
        yx: 0.0,
        xy: 0.0,
        yy: -s,
        dx: shift,
        dy: 0.0,
    };
    let clip_box = match color_glyph.format() {
        ColorGlyphFormat::ColrV1 => color_glyph.bounding_box(location, Size::unscaled()),
        ColorGlyphFormat::ColrV0 => None,
    };
    let bounds = match clip_box {
        Some(b) => {
            let pts = [
                base.transform(b.x_min, b.y_min),
                base.transform(b.x_max, b.y_max),
            ];
            (
                pts[0].0.min(pts[1].0),
                pts[0].1.min(pts[1].1),
                pts[0].0.max(pts[1].0),
                pts[0].1.max(pts[1].1),
            )
        }
        None => {
            let mut bp = BoundsPainter {
                font,
                location,
                base,
                transforms: Vec::new(),
                bounds: None,
            };
            color_glyph.paint(location, &mut bp).ok()?;
            bp.bounds?
        }
    };
    let canvas = canvas_for(bounds)?;
    let palette = font
        .color_palettes()
        .get(0)
        .map(|p| {
            p.colors()
                .iter()
                .map(|c| {
                    [
                        f32::from(c.red) / 255.0,
                        f32::from(c.green) / 255.0,
                        f32::from(c.blue) / 255.0,
                        f32::from(c.alpha) / 255.0,
                    ]
                })
                .collect()
        })
        .unwrap_or_default();
    let mut painter = Painter {
        font,
        location,
        base: translate(-(canvas.left as f32), -(canvas.top as f32)) * base,
        width: canvas.width as usize,
        height: canvas.height as usize,
        transforms: Vec::new(),
        clips: Vec::new(),
        layers: vec![vec![[0.0; 4]; canvas.len()]],
        palette,
        scratch: Vec::new(),
    };
    color_glyph.paint(location, &mut painter).ok()?;
    let pixels = painter.layers.into_iter().next()?;
    if pixels.iter().all(|p| p[3] <= 0.0) {
        return None;
    }
    Some(GlyphImage {
        width: canvas.width,
        height: canvas.height,
        left: canvas.left,
        top: canvas.top,
        format: GlyphFormat::Rgba8Premultiplied,
        data: to_rgba8(&pixels),
    })
}

/// Decodes a PNG into premultiplied RGBA8.
fn decode_png(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(
        png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
    );
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width, info.height);
    let channels = match info.color_type {
        png::ColorType::Rgba => 4,
        png::ColorType::GrayscaleAlpha => 2,
        _ => return None,
    };
    let mut out = Vec::with_capacity(w as usize * h as usize * 4);
    for y in 0..h as usize {
        let row = &buf[y * info.line_size..];
        for x in 0..w as usize {
            let px = &row[x * channels..x * channels + channels];
            let (r, g, b, a) = if channels == 4 {
                (px[0], px[1], px[2], px[3])
            } else {
                (px[0], px[0], px[0], px[1])
            };
            let pm = |c: u8| ((u16::from(c) * u16::from(a) + 127) / 255) as u8;
            out.extend_from_slice(&[pm(r), pm(g), pm(b), a]);
        }
    }
    Some((w, h, out))
}

/// Resamples a premultiplied image with `channels` bytes per pixel to
/// `tw × th`: area averaging when shrinking, bilinear when enlarging.
fn resample(src: &[u8], sw: u32, sh: u32, channels: usize, tw: u32, th: u32) -> Vec<u8> {
    let (sw, sh, tw, th) = (sw as usize, sh as usize, tw as usize, th as usize);
    let mut out = vec![0u8; tw * th * channels];
    let sx = sw as f32 / tw as f32;
    let sy = sh as f32 / th as f32;
    for ty in 0..th {
        for tx in 0..tw {
            let mut acc = [0f32; 4];
            if sx >= 1.0 && sy >= 1.0 {
                let (x0, x1) = (tx as f32 * sx, (tx + 1) as f32 * sx);
                let (y0, y1) = (ty as f32 * sy, (ty + 1) as f32 * sy);
                let mut total = 0.0;
                let mut y = y0.floor() as usize;
                while (y as f32) < y1 && y < sh {
                    let wy = (y1.min(y as f32 + 1.0) - y0.max(y as f32)).max(0.0);
                    let mut x = x0.floor() as usize;
                    while (x as f32) < x1 && x < sw {
                        let wx = (x1.min(x as f32 + 1.0) - x0.max(x as f32)).max(0.0);
                        let w = wx * wy;
                        for (c, a) in acc.iter_mut().enumerate().take(channels) {
                            *a += f32::from(src[(y * sw + x) * channels + c]) * w;
                        }
                        total += w;
                        x += 1;
                    }
                    y += 1;
                }
                if total > 0.0 {
                    for a in &mut acc {
                        *a /= total;
                    }
                }
            } else {
                let fx = ((tx as f32 + 0.5) * sx - 0.5).clamp(0.0, (sw - 1) as f32);
                let fy = ((ty as f32 + 0.5) * sy - 0.5).clamp(0.0, (sh - 1) as f32);
                let (x0, y0) = (fx.floor() as usize, fy.floor() as usize);
                let (x1, y1) = ((x0 + 1).min(sw - 1), (y0 + 1).min(sh - 1));
                let (wx, wy) = (fx - x0 as f32, fy - y0 as f32);
                for (c, a) in acc.iter_mut().enumerate().take(channels) {
                    let p = |x: usize, y: usize| f32::from(src[(y * sw + x) * channels + c]);
                    let top = p(x0, y0) * (1.0 - wx) + p(x1, y0) * wx;
                    let bottom = p(x0, y1) * (1.0 - wx) + p(x1, y1) * wx;
                    *a = top * (1.0 - wy) + bottom * wy;
                }
            }
            for (c, a) in acc.iter().enumerate().take(channels) {
                out[(ty * tw + tx) * channels + c] = (a + 0.5).clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

/// A bitmap glyph (CBDT, sbix, EBDT) scaled to `size` pixels.
pub(crate) fn bitmap_glyph(
    font: &FontRef<'_>,
    glyph: u32,
    size: f32,
    shift: f32,
) -> Option<GlyphImage> {
    use skrifa::bitmap::{BitmapData, Origin};
    let strikes = font.bitmap_strikes();
    let bitmap = strikes.glyph_for_size(Size::new(size), GlyphId::new(glyph))?;
    let (w, h, data, format) = match &bitmap.data {
        BitmapData::Png(bytes) => {
            let (w, h, rgba) = decode_png(bytes)?;
            (w, h, rgba, GlyphFormat::Rgba8Premultiplied)
        }
        BitmapData::Bgra(bytes) => {
            let (w, h) = (bitmap.width, bitmap.height);
            let n = w as usize * h as usize;
            if bytes.len() < n * 4 {
                return None;
            }
            let mut rgba = Vec::with_capacity(n * 4);
            for px in bytes[..n * 4].as_chunks::<4>().0 {
                rgba.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
            }
            (w, h, rgba, GlyphFormat::Rgba8Premultiplied)
        }
        BitmapData::Mask(mask) => {
            let (w, h) = (bitmap.width, bitmap.height);
            let alpha = mask.decode(w, h).ok()?;
            (w, h, alpha, GlyphFormat::Alpha8)
        }
    };
    if w == 0 || h == 0 {
        return None;
    }
    let ppem = if bitmap.ppem_y > 0.0 {
        bitmap.ppem_y
    } else {
        size
    };
    let scale = size / ppem;
    let tw = ((w as f32 * scale).round() as u32).max(1);
    let th = ((h as f32 * scale).round() as u32).max(1);
    let channels = if format == GlyphFormat::Alpha8 { 1 } else { 4 };
    let data = if (tw, th) == (w, h) {
        data
    } else {
        resample(&data, w, h, channels, tw, th)
    };
    let upem = f32::from(font.head().ok()?.units_per_em().max(1));
    let outer_x = bitmap.bearing_x * size / upem;
    let outer_y = bitmap.bearing_y * size / upem;
    let left = (outer_x + bitmap.inner_bearing_x * scale + shift).round() as i32;
    let top = match bitmap.placement_origin {
        Origin::TopLeft => (-(outer_y + bitmap.inner_bearing_y * scale)).round() as i32,
        Origin::BottomLeft => {
            (-(outer_y + bitmap.inner_bearing_y * scale) - th as f32).round() as i32
        }
    };
    Some(GlyphImage {
        width: tw,
        height: th,
        left,
        top,
        format,
        data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn porter_duff() {
        let s = [0.5, 0.0, 0.0, 0.5];
        let d = [0.0, 0.0, 1.0, 1.0];
        assert_eq!(
            composite(CompositeMode::SrcOver, s, d),
            [0.5, 0.0, 0.5, 1.0]
        );
        assert_eq!(composite(CompositeMode::DestIn, s, d), [0.0, 0.0, 0.5, 0.5]);
        assert_eq!(composite(CompositeMode::Clear, s, d), [0.0; 4]);
        // Multiply of opaque colours is the product.
        let m = composite(
            CompositeMode::Multiply,
            [1.0, 0.5, 0.0, 1.0],
            [0.5, 0.5, 1.0, 1.0],
        );
        assert_eq!(m, [0.5, 0.25, 0.0, 1.0]);
    }

    #[test]
    fn extend_modes() {
        assert_eq!(extend_t(1.25, Extend::Pad), 1.0);
        assert_eq!(extend_t(1.25, Extend::Repeat), 0.25);
        assert_eq!(extend_t(1.25, Extend::Reflect), 0.75);
    }

    #[test]
    fn resample_halves_by_area() {
        let src = [0u8, 255, 255, 0];
        assert_eq!(resample(&src, 2, 2, 1, 1, 1), vec![128]);
    }
}
