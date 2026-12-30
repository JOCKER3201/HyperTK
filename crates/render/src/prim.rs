//! HyperTK, no upstream counterpart: the instance data of the primitive
//! pipelines (`shaders/common.glsl`) and the affine maps that place them.

use hypertk_core::geom::{Color, CornerRadii, IRect, Point, Rect, Transform};

/// Kinds of the rectangle pipeline (`rect.frag`).
pub(crate) mod rect_kind {
    pub const SOLID: f32 = 0.0;
    pub const LINEAR: f32 = 1.0;
    pub const RADIAL: f32 = 2.0;
    pub const SHADOW: f32 = 3.0;
}

/// Flags of the image pipeline (`image.frag`).
pub(crate) mod image_flags {
    /// The texture holds coverage in its red channel.
    pub const COVERAGE: u32 = 1;
    /// Only the texel's alpha counts (colorise, shadows).
    pub const COLORIZE: u32 = 2;
    /// Multiply by the mask texture's alpha.
    pub const MASK: u32 = 4;
    /// The mask holds coverage in its red channel.
    pub const MASK_COVERAGE: u32 = 8;
    /// The texture is a layer pass in a pool image that may be larger:
    /// `params.xy` is the pass's size in texels; the texture coordinates
    /// (0..1 over the pass) are mapped onto it and clamped to its edge
    /// texels, as clamp-to-edge sampling of an image of that size would.
    pub const LAYER: u32 = 16;
}

/// A 2D affine map `(x, y) → (a·x + c·y + e, b·x + d·y + f)`, with the
/// few operations the renderer needs (composition order as written here,
/// independent of the geometry crate's conventions).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Affine {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl Affine {
    pub const IDENTITY: Affine = Affine {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    pub fn from_transform(t: Transform) -> Affine {
        Affine {
            a: t.a,
            b: t.b,
            c: t.c,
            d: t.d,
            e: t.e,
            f: t.f,
        }
    }

    pub fn scale(sx: f32, sy: f32) -> Affine {
        Affine {
            a: sx,
            d: sy,
            ..Affine::IDENTITY
        }
    }

    pub fn translate(x: f32, y: f32) -> Affine {
        Affine {
            e: x,
            f: y,
            ..Affine::IDENTITY
        }
    }

    /// `self` first, then `next`.
    pub fn then(self, next: Affine) -> Affine {
        Affine {
            a: next.a * self.a + next.c * self.b,
            b: next.b * self.a + next.d * self.b,
            c: next.a * self.c + next.c * self.d,
            d: next.b * self.c + next.d * self.d,
            e: next.a * self.e + next.c * self.f + next.e,
            f: next.b * self.e + next.d * self.f + next.f,
        }
    }

    pub fn determinant(self) -> f32 {
        self.a * self.d - self.b * self.c
    }

    pub fn inverse(self) -> Option<Affine> {
        let det = self.determinant();
        if det.abs() < 1e-12 || !det.is_finite() {
            return None;
        }
        let inv = 1.0 / det;
        let a = self.d * inv;
        let b = -self.b * inv;
        let c = -self.c * inv;
        let d = self.a * inv;
        Some(Affine {
            a,
            b,
            c,
            d,
            e: -(a * self.e + c * self.f),
            f: -(b * self.e + d * self.f),
        })
    }

    pub fn map(self, p: Point) -> Point {
        Point::new(
            self.a * p.x + self.c * p.y + self.e,
            self.b * p.x + self.d * p.y + self.f,
        )
    }

    /// Bounding box of a mapped rectangle.
    pub fn map_rect(self, r: Rect) -> Rect {
        let corners = [
            self.map(Point::new(r.x, r.y)),
            self.map(Point::new(r.x + r.width, r.y)),
            self.map(Point::new(r.x, r.y + r.height)),
            self.map(Point::new(r.x + r.width, r.y + r.height)),
        ];
        let mut min = corners[0];
        let mut max = corners[0];
        for p in &corners[1..] {
            min.x = min.x.min(p.x);
            min.y = min.y.min(p.y);
            max.x = max.x.max(p.x);
            max.y = max.y.max(p.y);
        }
        Rect::new(min.x, min.y, max.x - min.x, max.y - min.y)
    }

    /// Whether the map only scales (positively, possibly unevenly) and
    /// translates: axis-aligned rectangles stay axis-aligned.
    pub fn is_axis_aligned(self) -> bool {
        self.b.abs() < 1e-6 && self.c.abs() < 1e-6 && self.a > 0.0 && self.d > 0.0
    }

    /// The length one local unit has on average (square root of the
    /// absolute determinant).
    pub fn mean_scale(self) -> f32 {
        self.determinant().abs().sqrt()
    }

    /// Size of one unit of the destination in source units, averaged over
    /// both axes (for an inverse map: one pixel in local units).
    pub fn unit_length(self) -> f32 {
        ((self.a * self.a + self.b * self.b + self.c * self.c + self.d * self.d) * 0.5).sqrt()
    }
}

/// Target pixels (top-left origin) to normalised device coordinates.
pub(crate) fn pixels_to_ndc(width: u32, height: u32) -> Affine {
    Affine {
        a: 2.0 / width as f32,
        d: 2.0 / height as f32,
        e: -1.0,
        f: -1.0,
        ..Affine::IDENTITY
    }
}

/// One primitive, the std430 `Prim` of `shaders/common.glsl`.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
#[repr(C)]
pub(crate) struct Prim {
    pub xform0: [f32; 4],
    pub xform1: [f32; 4],
    pub rect: [f32; 4],
    pub radii: [f32; 4],
    pub color0: [f32; 4],
    pub color1: [f32; 4],
    pub params: [f32; 4],
    pub grad: [f32; 4],
    pub uv: [f32; 4],
    pub clip_rect: [f32; 4],
    pub clip_radii: [f32; 4],
    pub clip_inv0: [f32; 4],
    pub clip_inv1: [f32; 4],
}

/// Size of [`Prim`] on the GPU.
pub(crate) const PRIM_SIZE: usize = 13 * 16;

/// One gradient stop on the GPU (`Stop` in `shaders/common.glsl`).
#[derive(Clone, Copy, PartialEq, Debug, Default)]
#[repr(C)]
pub(crate) struct GpuStop {
    pub color: [f32; 4],
    pub offset: [f32; 4],
}

/// Size of [`GpuStop`] on the GPU.
pub(crate) const STOP_SIZE: usize = 32;

/// A rounded clip as the shaders evaluate it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct SdfClip {
    pub rect: Rect,
    pub radii: CornerRadii,
    /// Target pixels to clip coordinates.
    pub inverse: Affine,
}

impl Prim {
    /// A primitive over `rect` (local coordinates) placed by `to_ndc`.
    pub fn new(to_ndc: Affine, rect: Rect, margin: f32, kind: f32) -> Prim {
        Prim {
            xform0: [to_ndc.a, to_ndc.b, to_ndc.c, to_ndc.d],
            xform1: [to_ndc.e, to_ndc.f, margin, kind],
            rect: [rect.x, rect.y, rect.width, rect.height],
            uv: [0.0, 0.0, 1.0, 1.0],
            ..Prim::default()
        }
    }

    pub fn with_clip(mut self, clip: Option<&SdfClip>) -> Prim {
        if let Some(clip) = clip {
            self.clip_rect = [clip.rect.x, clip.rect.y, clip.rect.width, clip.rect.height];
            self.clip_radii = radii_array(clip.radii);
            let inv = clip.inverse;
            self.clip_inv0 = [inv.a, inv.b, inv.c, inv.d];
            self.clip_inv1 = [inv.e, inv.f, inv.unit_length(), 0.0];
        }
        self
    }

    pub fn bytes(prims: &[Prim]) -> Vec<u8> {
        let mut out = Vec::with_capacity(prims.len() * PRIM_SIZE);
        for p in prims {
            for v in [
                p.xform0,
                p.xform1,
                p.rect,
                p.radii,
                p.color0,
                p.color1,
                p.params,
                p.grad,
                p.uv,
                p.clip_rect,
                p.clip_radii,
                p.clip_inv0,
                p.clip_inv1,
            ] {
                for f in v {
                    out.extend_from_slice(&f.to_ne_bytes());
                }
            }
        }
        out
    }
}

impl GpuStop {
    pub fn bytes(stops: &[GpuStop]) -> Vec<u8> {
        let mut out = Vec::with_capacity(stops.len() * STOP_SIZE);
        for s in stops {
            for f in s.color.iter().chain(s.offset.iter()) {
                out.extend_from_slice(&f.to_ne_bytes());
            }
        }
        out
    }
}

pub(crate) fn radii_array(r: CornerRadii) -> [f32; 4] {
    [r.top_left, r.top_right, r.bottom_right, r.bottom_left]
}

/// Premultiplied colour scaled by `opacity`.
pub(crate) fn premul(color: Color, opacity: f32) -> [f32; 4] {
    let a = color.a * opacity;
    [color.r * a, color.g * a, color.b * a, a]
}

/// Radii clamped as Qt Quick does: none larger than half the shorter side.
pub(crate) fn clamp_radii(r: CornerRadii, width: f32, height: f32) -> CornerRadii {
    let max = (width.min(height) * 0.5).max(0.0);
    CornerRadii {
        top_left: r.top_left.clamp(0.0, max),
        top_right: r.top_right.clamp(0.0, max),
        bottom_right: r.bottom_right.clamp(0.0, max),
        bottom_left: r.bottom_left.clamp(0.0, max),
    }
}

/// The smallest integer rectangle covering `r`.
pub(crate) fn round_out(r: Rect) -> IRect {
    let x0 = r.x.floor();
    let y0 = r.y.floor();
    let x1 = (r.x + r.width).ceil();
    let y1 = (r.y + r.height).ceil();
    if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
        return IRect::default();
    }
    let clamp = |v: f32| v.clamp(-(1 << 24) as f32, (1 << 24) as f32) as i32;
    IRect::new(
        clamp(x0),
        clamp(y0),
        (clamp(x1) - clamp(x0)).max(0),
        (clamp(y1) - clamp(y0)).max(0),
    )
}

/// Intersection of two integer rectangles (empty: zero size at `a`'s
/// origin).
pub(crate) fn intersect(a: IRect, b: IRect) -> IRect {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.width).min(b.x + b.width);
    let y1 = (a.y + a.height).min(b.y + b.height);
    if x1 <= x0 || y1 <= y0 {
        IRect::new(a.x, a.y, 0, 0)
    } else {
        IRect::new(x0, y0, x1 - x0, y1 - y0)
    }
}

pub(crate) fn is_empty(r: IRect) -> bool {
    r.width <= 0 || r.height <= 0
}

/// `a` minus `b`: up to four rectangles (bands above and below `b`, then
/// the pieces left and right of it).
fn subtract(a: IRect, b: IRect) -> Vec<IRect> {
    let i = intersect(a, b);
    if is_empty(i) {
        return vec![a];
    }
    let mut out = Vec::with_capacity(4);
    let (ax1, ay1) = (a.x + a.width, a.y + a.height);
    let (ix1, iy1) = (i.x + i.width, i.y + i.height);
    if i.y > a.y {
        out.push(IRect::new(a.x, a.y, a.width, i.y - a.y));
    }
    if iy1 < ay1 {
        out.push(IRect::new(a.x, iy1, a.width, ay1 - iy1));
    }
    if i.x > a.x {
        out.push(IRect::new(a.x, i.y, i.x - a.x, i.height));
    }
    if ix1 < ax1 {
        out.push(IRect::new(ix1, i.y, ax1 - ix1, i.height));
    }
    out
}

/// The same pixels as `rects`, as rectangles that do not overlap (each
/// pixel of a damage rectangle must be drawn once: drawing a blended
/// primitive twice over the same pixel darkens it).
pub(crate) fn disjoint(rects: &[IRect]) -> Vec<IRect> {
    let mut out: Vec<IRect> = Vec::with_capacity(rects.len());
    for &rect in rects {
        let mut pieces = vec![rect];
        for &taken in &out {
            pieces = pieces
                .into_iter()
                .flat_map(|p| subtract(p, taken))
                .collect();
        }
        out.extend(pieces.into_iter().filter(|p| !is_empty(*p)));
    }
    out
}

pub(crate) fn union(a: IRect, b: IRect) -> IRect {
    if is_empty(a) {
        return b;
    }
    if is_empty(b) {
        return a;
    }
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.width).max(b.x + b.width);
    let y1 = (a.y + a.height).max(b.y + b.height);
    IRect::new(x0, y0, x1 - x0, y1 - y0)
}

pub(crate) fn rect_intersects(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disjoint_rects_cover_each_pixel_once() {
        let rects = [
            IRect::new(0, 18, 128, 4),
            IRect::new(22, 0, 4, 96),
            IRect::new(0, 18, 128, 4),
            IRect::new(100, 80, 10, 10),
            IRect::new(105, 85, 10, 10),
        ];
        let out = disjoint(&rects);
        for (k, a) in out.iter().enumerate() {
            for b in &out[k + 1..] {
                assert!(is_empty(intersect(*a, *b)), "{a:?} overlaps {b:?}");
            }
        }
        let inside = |list: &[IRect], x: i32, y: i32| {
            list.iter()
                .filter(|r| x >= r.x && y >= r.y && x < r.x + r.width && y < r.y + r.height)
                .count()
        };
        for y in -1..130 {
            for x in -1..130 {
                let want = usize::from(inside(&rects, x, y) > 0);
                assert_eq!(inside(&out, x, y), want, "pixel {x},{y}");
            }
        }
    }

    #[test]
    fn affine_compose_and_invert() {
        let m = Affine::scale(2.0, 3.0).then(Affine::translate(5.0, -1.0));
        let p = m.map(Point::new(1.0, 1.0));
        assert_eq!(p, Point::new(7.0, 2.0));
        let inv = m.inverse().unwrap();
        let q = inv.map(p);
        assert!((q.x - 1.0).abs() < 1e-6 && (q.y - 1.0).abs() < 1e-6);
    }

    #[test]
    fn prim_layout_matches_std430() {
        assert_eq!(std::mem::size_of::<Prim>(), PRIM_SIZE);
        assert_eq!(Prim::bytes(&[Prim::default()]).len(), PRIM_SIZE);
        assert_eq!(std::mem::size_of::<GpuStop>(), STOP_SIZE);
    }

    #[test]
    fn integer_rects() {
        let r = round_out(Rect::new(0.5, 1.2, 2.0, 2.0));
        assert_eq!(r, IRect::new(0, 1, 3, 3));
        assert!(is_empty(intersect(
            IRect::new(0, 0, 2, 2),
            IRect::new(3, 3, 2, 2)
        )));
        assert_eq!(
            union(IRect::new(0, 0, 2, 2), IRect::new(3, 3, 2, 2)),
            IRect::new(0, 0, 5, 5)
        );
    }

    #[test]
    fn radii_clamp_to_half_the_short_side() {
        let r = clamp_radii(CornerRadii::uniform(50.0), 40.0, 100.0);
        assert_eq!(r, CornerRadii::uniform(20.0));
    }
}
