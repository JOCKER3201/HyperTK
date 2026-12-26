//! HyperTK, no upstream counterpart: geometry and colour types shared by the
//! scene, renderer, text, input and the toolkit. Logical pixels, `f32`,
//! y pointing down.

use std::ops::{Add, Mul, Sub};

/// A point.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Point {
    /// x.
    pub x: f32,
    /// y.
    pub y: f32,
}

impl Point {
    /// The origin.
    pub const ZERO: Point = Point { x: 0.0, y: 0.0 };

    /// A point.
    pub const fn new(x: f32, y: f32) -> Point {
        Point { x, y }
    }

    /// Euclidean length of the vector to the point.
    pub fn length(self) -> f32 {
        self.x.hypot(self.y)
    }
}

impl Add for Point {
    type Output = Point;
    fn add(self, rhs: Point) -> Point {
        Point::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl Sub for Point {
    type Output = Point;
    fn sub(self, rhs: Point) -> Point {
        Point::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl Mul<f32> for Point {
    type Output = Point;
    fn mul(self, rhs: f32) -> Point {
        Point::new(self.x * rhs, self.y * rhs)
    }
}

/// A size.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Size {
    /// Width.
    pub width: f32,
    /// Height.
    pub height: f32,
}

impl Size {
    /// No size.
    pub const ZERO: Size = Size {
        width: 0.0,
        height: 0.0,
    };

    /// A size.
    pub const fn new(width: f32, height: f32) -> Size {
        Size { width, height }
    }

    /// Whether width or height is not positive.
    pub fn is_empty(self) -> bool {
        !(self.width > 0.0 && self.height > 0.0)
    }
}

/// An axis-aligned rectangle.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Rect {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width (not negative).
    pub width: f32,
    /// Height (not negative).
    pub height: f32,
}

impl Rect {
    /// The empty rectangle at the origin.
    pub const ZERO: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
    };

    /// A rectangle.
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// A rectangle at the origin.
    pub const fn from_size(size: Size) -> Rect {
        Rect {
            x: 0.0,
            y: 0.0,
            width: size.width,
            height: size.height,
        }
    }

    /// `x + width`.
    pub fn right(self) -> f32 {
        self.x + self.width
    }

    /// `y + height`.
    pub fn bottom(self) -> f32 {
        self.y + self.height
    }

    /// The top-left corner.
    pub fn origin(self) -> Point {
        Point::new(self.x, self.y)
    }

    /// The size.
    pub fn size(self) -> Size {
        Size::new(self.width, self.height)
    }

    /// The centre.
    pub fn center(self) -> Point {
        Point::new(self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    /// Whether width or height is not positive.
    pub fn is_empty(self) -> bool {
        !(self.width > 0.0 && self.height > 0.0)
    }

    /// Whether `point` is inside (left and top edges inclusive, right and
    /// bottom exclusive).
    pub fn contains(self, point: Point) -> bool {
        point.x >= self.x && point.x < self.right() && point.y >= self.y && point.y < self.bottom()
    }

    /// The overlap, `None` when empty.
    pub fn intersection(self, other: Rect) -> Option<Rect> {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right > left && bottom > top {
            Some(Rect::new(left, top, right - left, bottom - top))
        } else {
            None
        }
    }

    /// Whether the overlap is not empty.
    pub fn intersects(self, other: Rect) -> bool {
        self.intersection(other).is_some()
    }

    /// The bounding box of both; an empty rectangle does not count.
    pub fn union(self, other: Rect) -> Rect {
        match (self.is_empty(), other.is_empty()) {
            (true, true) => Rect::ZERO,
            (true, false) => other,
            (false, true) => self,
            (false, false) => {
                let left = self.x.min(other.x);
                let top = self.y.min(other.y);
                let right = self.right().max(other.right());
                let bottom = self.bottom().max(other.bottom());
                Rect::new(left, top, right - left, bottom - top)
            }
        }
    }

    /// Moved by `(dx, dy)`.
    pub fn translate(self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.width, self.height)
    }

    /// Grown by `dx` on the left and right and `dy` on the top and bottom
    /// (negative values shrink).
    pub fn inflate(self, dx: f32, dy: f32) -> Rect {
        Rect::new(
            self.x - dx,
            self.y - dy,
            (self.width + 2.0 * dx).max(0.0),
            (self.height + 2.0 * dy).max(0.0),
        )
    }

    /// Shrunk by insets.
    pub fn inset(self, insets: Insets) -> Rect {
        Rect::new(
            self.x + insets.left,
            self.y + insets.top,
            (self.width - insets.left - insets.right).max(0.0),
            (self.height - insets.top - insets.bottom).max(0.0),
        )
    }

    /// Every coordinate multiplied by `factor` (logical to buffer pixels).
    pub fn scale(self, factor: f32) -> Rect {
        Rect::new(
            self.x * factor,
            self.y * factor,
            self.width * factor,
            self.height * factor,
        )
    }

    /// The smallest integer rectangle containing this one.
    pub fn round_out(self) -> IRect {
        let left = self.x.floor();
        let top = self.y.floor();
        if self.is_empty() {
            return IRect::new(left as i32, top as i32, 0, 0);
        }
        let right = self.right().ceil();
        let bottom = self.bottom().ceil();
        IRect::new(
            left as i32,
            top as i32,
            (right - left) as i32,
            (bottom - top) as i32,
        )
    }
}

/// An integer rectangle (buffer pixels, damage, scissors).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct IRect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width.
    pub width: i32,
    /// Height.
    pub height: i32,
}

impl IRect {
    fn right(self) -> i32 {
        self.x.saturating_add(self.width)
    }

    fn bottom(self) -> i32 {
        self.y.saturating_add(self.height)
    }

    /// A rectangle.
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> IRect {
        IRect {
            x,
            y,
            width,
            height,
        }
    }

    /// The overlap, `None` when empty.
    pub fn intersection(self, other: IRect) -> Option<IRect> {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right > left && bottom > top {
            Some(IRect::new(left, top, right - left, bottom - top))
        } else {
            None
        }
    }

    /// The bounding box of both.
    pub fn union(self, other: IRect) -> IRect {
        match (self.is_empty(), other.is_empty()) {
            (true, true) => IRect::default(),
            (true, false) => other,
            (false, true) => self,
            (false, false) => {
                let left = self.x.min(other.x);
                let top = self.y.min(other.y);
                let right = self.right().max(other.right());
                let bottom = self.bottom().max(other.bottom());
                IRect::new(left, top, right - left, bottom - top)
            }
        }
    }

    /// Whether width or height is not positive.
    pub fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }
}

/// Insets (margins, paddings).
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Insets {
    /// Left.
    pub left: f32,
    /// Top.
    pub top: f32,
    /// Right.
    pub right: f32,
    /// Bottom.
    pub bottom: f32,
}

impl Insets {
    /// The same inset on every side.
    pub const fn uniform(value: f32) -> Insets {
        Insets {
            left: value,
            top: value,
            right: value,
            bottom: value,
        }
    }
}

/// Per-corner radii of a rounded rectangle.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct CornerRadii {
    /// Top left.
    pub top_left: f32,
    /// Top right.
    pub top_right: f32,
    /// Bottom right.
    pub bottom_right: f32,
    /// Bottom left.
    pub bottom_left: f32,
}

impl CornerRadii {
    /// Square corners.
    pub const ZERO: CornerRadii = CornerRadii {
        top_left: 0.0,
        top_right: 0.0,
        bottom_right: 0.0,
        bottom_left: 0.0,
    };

    /// The same radius on every corner.
    pub const fn uniform(radius: f32) -> CornerRadii {
        CornerRadii {
            top_left: radius,
            top_right: radius,
            bottom_right: radius,
            bottom_left: radius,
        }
    }

    /// Whether every radius is zero.
    pub fn is_zero(self) -> bool {
        self.top_left == 0.0
            && self.top_right == 0.0
            && self.bottom_right == 0.0
            && self.bottom_left == 0.0
    }

    /// Radii clamped so that they fit `size` (Qt Quick's rule: each radius
    /// at most half the shorter side).
    pub fn clamped(self, size: Size) -> CornerRadii {
        let limit = (size.width.min(size.height) / 2.0).max(0.0);
        let clamp = |radius: f32| radius.clamp(0.0, limit);
        CornerRadii {
            top_left: clamp(self.top_left),
            top_right: clamp(self.top_right),
            bottom_right: clamp(self.bottom_right),
            bottom_left: clamp(self.bottom_left),
        }
    }
}

/// A 2D affine transform, CSS `matrix(a, b, c, d, e, f)`:
/// `x' = a·x + c·y + e`, `y' = b·x + d·y + f`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Transform {
    /// Scale x / cos.
    pub a: f32,
    /// Skew y / sin.
    pub b: f32,
    /// Skew x / −sin.
    pub c: f32,
    /// Scale y / cos.
    pub d: f32,
    /// Translation x.
    pub e: f32,
    /// Translation y.
    pub f: f32,
}

impl Default for Transform {
    fn default() -> Self {
        Transform::IDENTITY
    }
}

impl Transform {
    /// The identity.
    pub const IDENTITY: Transform = Transform {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    /// A translation.
    pub const fn translate(x: f32, y: f32) -> Transform {
        Transform {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            e: x,
            f: y,
        }
    }

    /// A scale about the origin.
    pub const fn scale(sx: f32, sy: f32) -> Transform {
        Transform {
            a: sx,
            b: 0.0,
            c: 0.0,
            d: sy,
            e: 0.0,
            f: 0.0,
        }
    }

    /// A rotation about the origin, clockwise on screen (y down) for
    /// positive `radians`, as Qt's `rotation` in degrees.
    pub fn rotate(radians: f32) -> Transform {
        let (sin, cos) = radians.sin_cos();
        Transform {
            a: cos,
            b: sin,
            c: -sin,
            d: cos,
            e: 0.0,
            f: 0.0,
        }
    }

    /// `self` applied first, then `next`.
    pub fn then(self, next: Transform) -> Transform {
        Transform {
            a: next.a * self.a + next.c * self.b,
            b: next.b * self.a + next.d * self.b,
            c: next.a * self.c + next.c * self.d,
            d: next.b * self.c + next.d * self.d,
            e: next.a * self.e + next.c * self.f + next.e,
            f: next.b * self.e + next.d * self.f + next.f,
        }
    }

    /// The inverse, `None` when singular.
    pub fn inverse(self) -> Option<Transform> {
        let det = self.a * self.d - self.b * self.c;
        if !det.is_finite() || det.abs() < f32::MIN_POSITIVE {
            return None;
        }
        Some(Transform {
            a: self.d / det,
            b: -self.b / det,
            c: -self.c / det,
            d: self.a / det,
            e: (self.c * self.f - self.d * self.e) / det,
            f: (self.b * self.e - self.a * self.f) / det,
        })
    }

    /// Maps a point.
    pub fn map_point(self, point: Point) -> Point {
        Point::new(
            self.a * point.x + self.c * point.y + self.e,
            self.b * point.x + self.d * point.y + self.f,
        )
    }

    /// The bounding box of the mapped rectangle.
    pub fn map_rect(self, rect: Rect) -> Rect {
        let corners = [
            self.map_point(Point::new(rect.x, rect.y)),
            self.map_point(Point::new(rect.right(), rect.y)),
            self.map_point(Point::new(rect.right(), rect.bottom())),
            self.map_point(Point::new(rect.x, rect.bottom())),
        ];
        let mut left = corners[0].x;
        let mut top = corners[0].y;
        let mut right = left;
        let mut bottom = top;
        for corner in &corners[1..] {
            left = left.min(corner.x);
            right = right.max(corner.x);
            top = top.min(corner.y);
            bottom = bottom.max(corner.y);
        }
        Rect::new(left, top, right - left, bottom - top)
    }

    /// Whether this is the identity.
    pub fn is_identity(self) -> bool {
        self == Transform::IDENTITY
    }

    /// Whether this only translates (`a = d = 1`, `b = c = 0`).
    pub fn is_translation(self) -> bool {
        self.a == 1.0 && self.d == 1.0 && self.b == 0.0 && self.c == 0.0
    }
}

/// A colour: sRGB-encoded components with straight (not premultiplied)
/// alpha, each 0..=1.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Color {
    /// Red.
    pub r: f32,
    /// Green.
    pub g: f32,
    /// Blue.
    pub b: f32,
    /// Alpha.
    pub a: f32,
}

impl Color {
    /// Transparent black.
    pub const TRANSPARENT: Color = Color {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };
    /// Opaque black.
    pub const BLACK: Color = Color {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    };
    /// Opaque white.
    pub const WHITE: Color = Color {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    };

    /// A colour from components.
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Color {
        Color { r, g, b, a }
    }

    /// From 8-bit components.
    pub fn from_rgba8(r: u8, g: u8, b: u8, a: u8) -> Color {
        Color::new(
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
            f32::from(a) / 255.0,
        )
    }

    /// From Qt's colour strings: `#rgb`, `#rrggbb`, `#aarrggbb` (alpha
    /// first, as Qt) and the SVG colour names Qt accepts.
    pub fn parse(text: &str) -> Option<Color> {
        let text = text.trim();
        if let Some(hex) = text.strip_prefix('#') {
            return parse_hex(hex);
        }
        let lower = text.to_ascii_lowercase();
        if lower == "transparent" {
            return Some(Color::TRANSPARENT);
        }
        let index = NAMED_COLORS
            .binary_search_by(|(name, _)| (*name).cmp(lower.as_str()))
            .ok()?;
        let rgb = NAMED_COLORS[index].1;
        Some(Color::from_rgba8(
            (rgb >> 16) as u8,
            (rgb >> 8) as u8,
            rgb as u8,
            255,
        ))
    }

    /// The same colour with another alpha.
    pub fn with_alpha(self, alpha: f32) -> Color {
        Color { a: alpha, ..self }
    }

    /// Premultiplied `[r·a, g·a, b·a, a]` (what the renderer blends).
    pub fn premultiplied(self) -> [f32; 4] {
        [self.r * self.a, self.g * self.a, self.b * self.a, self.a]
    }

    /// Linear interpolation of the straight components.
    pub fn mix(self, other: Color, t: f32) -> Color {
        let lerp = |from: f32, to: f32| from + (to - from) * t;
        Color::new(
            lerp(self.r, other.r),
            lerp(self.g, other.g),
            lerp(self.b, other.b),
            lerp(self.a, other.a),
        )
    }
}

/// A region: a union of rectangles (damage). Rectangles may overlap; the
/// list is coalesced into its bounding box when it grows past a small
/// limit (16).
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Region {
    rects: Vec<Rect>,
}

impl Region {
    /// The empty region.
    pub const fn new() -> Region {
        Region { rects: Vec::new() }
    }

    /// A region of one rectangle.
    pub fn from_rect(rect: Rect) -> Region {
        let mut region = Region::new();
        region.add(rect);
        region
    }

    /// Adds a rectangle (empty ones are ignored).
    pub fn add(&mut self, rect: Rect) {
        if rect.is_empty() {
            return;
        }
        self.rects.push(rect);
        if self.rects.len() > MAX_REGION_RECTS {
            self.rects = vec![self.bounds()];
        }
    }

    /// Adds another region.
    pub fn add_region(&mut self, other: &Region) {
        for rect in &other.rects {
            self.add(*rect);
        }
    }

    /// Restricts the region to `clip`.
    pub fn intersect(&mut self, clip: Rect) {
        self.rects = self
            .rects
            .iter()
            .filter_map(|rect| rect.intersection(clip))
            .collect();
    }

    /// The rectangles.
    pub fn rects(&self) -> &[Rect] {
        &self.rects
    }

    /// The bounding box (empty for an empty region).
    pub fn bounds(&self) -> Rect {
        self.rects
            .iter()
            .fold(Rect::ZERO, |bounds, rect| bounds.union(*rect))
    }

    /// Whether the region is empty.
    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    /// Empties the region.
    pub fn clear(&mut self) {
        self.rects.clear();
    }

    /// Every rectangle scaled by `factor` and rounded out (logical to
    /// buffer pixels).
    pub fn to_pixels(&self, factor: f32) -> Vec<IRect> {
        self.rects
            .iter()
            .map(|rect| rect.scale(factor).round_out())
            .collect()
    }
}

/// The most rectangles a [`Region`] keeps before it collapses into its
/// bounding box.
const MAX_REGION_RECTS: usize = 16;

/// `rgb`, `rrggbb` or `aarrggbb` hexadecimal digits (Qt's `#` forms).
fn parse_hex(hex: &str) -> Option<Color> {
    if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(hex, 16).ok()?;
    let (a, r, g, b) = match hex.len() {
        3 => {
            let nibble = |shift: u32| ((value >> shift) & 0xf) as u8 * 0x11;
            (255, nibble(8), nibble(4), nibble(0))
        }
        6 => (255, (value >> 16) as u8, (value >> 8) as u8, value as u8),
        8 => (
            (value >> 24) as u8,
            (value >> 16) as u8,
            (value >> 8) as u8,
            value as u8,
        ),
        _ => return None,
    };
    Some(Color::from_rgba8(r, g, b, a))
}

/// The SVG 1.0 colour keywords Qt accepts (sorted for binary search), as
/// `0xRRGGBB`.
const NAMED_COLORS: &[(&str, u32)] = &[
    ("aliceblue", 0xf0f8ff),
    ("antiquewhite", 0xfaebd7),
    ("aqua", 0x00ffff),
    ("aquamarine", 0x7fffd4),
    ("azure", 0xf0ffff),
    ("beige", 0xf5f5dc),
    ("bisque", 0xffe4c4),
    ("black", 0x000000),
    ("blanchedalmond", 0xffebcd),
    ("blue", 0x0000ff),
    ("blueviolet", 0x8a2be2),
    ("brown", 0xa52a2a),
    ("burlywood", 0xdeb887),
    ("cadetblue", 0x5f9ea0),
    ("chartreuse", 0x7fff00),
    ("chocolate", 0xd2691e),
    ("coral", 0xff7f50),
    ("cornflowerblue", 0x6495ed),
    ("cornsilk", 0xfff8dc),
    ("crimson", 0xdc143c),
    ("cyan", 0x00ffff),
    ("darkblue", 0x00008b),
    ("darkcyan", 0x008b8b),
    ("darkgoldenrod", 0xb8860b),
    ("darkgray", 0xa9a9a9),
    ("darkgreen", 0x006400),
    ("darkgrey", 0xa9a9a9),
    ("darkkhaki", 0xbdb76b),
    ("darkmagenta", 0x8b008b),
    ("darkolivegreen", 0x556b2f),
    ("darkorange", 0xff8c00),
    ("darkorchid", 0x9932cc),
    ("darkred", 0x8b0000),
    ("darksalmon", 0xe9967a),
    ("darkseagreen", 0x8fbc8f),
    ("darkslateblue", 0x483d8b),
    ("darkslategray", 0x2f4f4f),
    ("darkslategrey", 0x2f4f4f),
    ("darkturquoise", 0x00ced1),
    ("darkviolet", 0x9400d3),
    ("deeppink", 0xff1493),
    ("deepskyblue", 0x00bfff),
    ("dimgray", 0x696969),
    ("dimgrey", 0x696969),
    ("dodgerblue", 0x1e90ff),
    ("firebrick", 0xb22222),
    ("floralwhite", 0xfffaf0),
    ("forestgreen", 0x228b22),
    ("fuchsia", 0xff00ff),
    ("gainsboro", 0xdcdcdc),
    ("ghostwhite", 0xf8f8ff),
    ("gold", 0xffd700),
    ("goldenrod", 0xdaa520),
    ("gray", 0x808080),
    ("green", 0x008000),
    ("greenyellow", 0xadff2f),
    ("grey", 0x808080),
    ("honeydew", 0xf0fff0),
    ("hotpink", 0xff69b4),
    ("indianred", 0xcd5c5c),
    ("indigo", 0x4b0082),
    ("ivory", 0xfffff0),
    ("khaki", 0xf0e68c),
    ("lavender", 0xe6e6fa),
    ("lavenderblush", 0xfff0f5),
    ("lawngreen", 0x7cfc00),
    ("lemonchiffon", 0xfffacd),
    ("lightblue", 0xadd8e6),
    ("lightcoral", 0xf08080),
    ("lightcyan", 0xe0ffff),
    ("lightgoldenrodyellow", 0xfafad2),
    ("lightgray", 0xd3d3d3),
    ("lightgreen", 0x90ee90),
    ("lightgrey", 0xd3d3d3),
    ("lightpink", 0xffb6c1),
    ("lightsalmon", 0xffa07a),
    ("lightseagreen", 0x20b2aa),
    ("lightskyblue", 0x87cefa),
    ("lightslategray", 0x778899),
    ("lightslategrey", 0x778899),
    ("lightsteelblue", 0xb0c4de),
    ("lightyellow", 0xffffe0),
    ("lime", 0x00ff00),
    ("limegreen", 0x32cd32),
    ("linen", 0xfaf0e6),
    ("magenta", 0xff00ff),
    ("maroon", 0x800000),
    ("mediumaquamarine", 0x66cdaa),
    ("mediumblue", 0x0000cd),
    ("mediumorchid", 0xba55d3),
    ("mediumpurple", 0x9370db),
    ("mediumseagreen", 0x3cb371),
    ("mediumslateblue", 0x7b68ee),
    ("mediumspringgreen", 0x00fa9a),
    ("mediumturquoise", 0x48d1cc),
    ("mediumvioletred", 0xc71585),
    ("midnightblue", 0x191970),
    ("mintcream", 0xf5fffa),
    ("mistyrose", 0xffe4e1),
    ("moccasin", 0xffe4b5),
    ("navajowhite", 0xffdead),
    ("navy", 0x000080),
    ("oldlace", 0xfdf5e6),
    ("olive", 0x808000),
    ("olivedrab", 0x6b8e23),
    ("orange", 0xffa500),
    ("orangered", 0xff4500),
    ("orchid", 0xda70d6),
    ("palegoldenrod", 0xeee8aa),
    ("palegreen", 0x98fb98),
    ("paleturquoise", 0xafeeee),
    ("palevioletred", 0xdb7093),
    ("papayawhip", 0xffefd5),
    ("peachpuff", 0xffdab9),
    ("peru", 0xcd853f),
    ("pink", 0xffc0cb),
    ("plum", 0xdda0dd),
    ("powderblue", 0xb0e0e6),
    ("purple", 0x800080),
    ("red", 0xff0000),
    ("rosybrown", 0xbc8f8f),
    ("royalblue", 0x4169e1),
    ("saddlebrown", 0x8b4513),
    ("salmon", 0xfa8072),
    ("sandybrown", 0xf4a460),
    ("seagreen", 0x2e8b57),
    ("seashell", 0xfff5ee),
    ("sienna", 0xa0522d),
    ("silver", 0xc0c0c0),
    ("skyblue", 0x87ceeb),
    ("slateblue", 0x6a5acd),
    ("slategray", 0x708090),
    ("slategrey", 0x708090),
    ("snow", 0xfffafa),
    ("springgreen", 0x00ff7f),
    ("steelblue", 0x4682b4),
    ("tan", 0xd2b48c),
    ("teal", 0x008080),
    ("thistle", 0xd8bfd8),
    ("tomato", 0xff6347),
    ("turquoise", 0x40e0d0),
    ("violet", 0xee82ee),
    ("wheat", 0xf5deb3),
    ("white", 0xffffff),
    ("whitesmoke", 0xf5f5f5),
    ("yellow", 0xffff00),
    ("yellowgreen", 0x9acd32),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    fn point_close(a: Point, b: Point) -> bool {
        close(a.x, b.x) && close(a.y, b.y)
    }

    #[test]
    fn point_arithmetic() {
        let sum = Point::new(1.0, 2.0) + Point::new(3.0, -5.0);
        assert_eq!(sum, Point::new(4.0, -3.0));
        assert_eq!(sum - Point::new(4.0, 0.0), Point::new(0.0, -3.0));
        assert_eq!(Point::new(1.5, -2.0) * 2.0, Point::new(3.0, -4.0));
        assert!(close(Point::new(3.0, 4.0).length(), 5.0));
        assert_eq!(Point::ZERO.length(), 0.0);
    }

    #[test]
    fn size_emptiness() {
        assert!(Size::ZERO.is_empty());
        assert!(Size::new(0.0, 5.0).is_empty());
        assert!(Size::new(5.0, -1.0).is_empty());
        assert!(Size::new(f32::NAN, 5.0).is_empty());
        assert!(!Size::new(0.5, 0.5).is_empty());
    }

    #[test]
    fn rect_accessors() {
        let rect = Rect::new(10.0, 20.0, 30.0, 40.0);
        assert_eq!(rect.right(), 40.0);
        assert_eq!(rect.bottom(), 60.0);
        assert_eq!(rect.origin(), Point::new(10.0, 20.0));
        assert_eq!(rect.size(), Size::new(30.0, 40.0));
        assert_eq!(rect.center(), Point::new(25.0, 40.0));
        assert_eq!(
            Rect::from_size(Size::new(3.0, 4.0)),
            Rect::new(0.0, 0.0, 3.0, 4.0)
        );
        assert!(!rect.is_empty());
        assert!(Rect::ZERO.is_empty());
    }

    #[test]
    fn rect_contains_is_half_open() {
        let rect = Rect::new(0.0, 0.0, 10.0, 10.0);
        assert!(rect.contains(Point::new(0.0, 0.0)));
        assert!(rect.contains(Point::new(9.99, 9.99)));
        assert!(!rect.contains(Point::new(10.0, 5.0)));
        assert!(!rect.contains(Point::new(5.0, 10.0)));
        assert!(!rect.contains(Point::new(-0.01, 5.0)));
    }

    #[test]
    fn rect_intersection() {
        let a = Rect::new(0.0, 0.0, 10.0, 10.0);
        let b = Rect::new(5.0, 6.0, 10.0, 10.0);
        assert_eq!(a.intersection(b), Some(Rect::new(5.0, 6.0, 5.0, 4.0)));
        assert!(a.intersects(b));
        // Touching edges do not overlap.
        let touching = Rect::new(10.0, 0.0, 5.0, 5.0);
        assert_eq!(a.intersection(touching), None);
        assert!(!a.intersects(touching));
        assert_eq!(a.intersection(Rect::new(20.0, 20.0, 1.0, 1.0)), None);
        assert_eq!(a.intersection(Rect::ZERO), None);
    }

    #[test]
    fn rect_union_ignores_empty_rects() {
        let a = Rect::new(0.0, 0.0, 10.0, 10.0);
        let b = Rect::new(20.0, 5.0, 5.0, 20.0);
        assert_eq!(a.union(b), Rect::new(0.0, 0.0, 25.0, 25.0));
        assert_eq!(a.union(Rect::new(100.0, 100.0, 0.0, 5.0)), a);
        assert_eq!(Rect::ZERO.union(b), b);
        assert_eq!(Rect::ZERO.union(Rect::ZERO), Rect::ZERO);
    }

    #[test]
    fn rect_resizing() {
        let rect = Rect::new(10.0, 10.0, 20.0, 10.0);
        assert_eq!(rect.translate(5.0, -5.0), Rect::new(15.0, 5.0, 20.0, 10.0));
        assert_eq!(rect.inflate(2.0, 1.0), Rect::new(8.0, 9.0, 24.0, 12.0));
        assert_eq!(rect.inflate(-2.0, -1.0), Rect::new(12.0, 11.0, 16.0, 8.0));
        assert_eq!(rect.inflate(-20.0, 0.0).width, 0.0);
        let insets = Insets {
            left: 1.0,
            top: 2.0,
            right: 3.0,
            bottom: 4.0,
        };
        assert_eq!(rect.inset(insets), Rect::new(11.0, 12.0, 16.0, 4.0));
        assert_eq!(rect.inset(Insets::uniform(100.0)).width, 0.0);
        assert_eq!(rect.scale(1.5), Rect::new(15.0, 15.0, 30.0, 15.0));
    }

    #[test]
    fn rect_round_out() {
        assert_eq!(
            Rect::new(1.2, 2.7, 3.0, 1.0).round_out(),
            IRect::new(1, 2, 4, 2)
        );
        assert_eq!(
            Rect::new(-0.5, -0.5, 1.0, 1.0).round_out(),
            IRect::new(-1, -1, 2, 2)
        );
        assert_eq!(
            Rect::new(2.0, 3.0, 4.0, 5.0).round_out(),
            IRect::new(2, 3, 4, 5)
        );
        assert!(Rect::new(1.5, 1.5, 0.0, 0.0).round_out().is_empty());
    }

    #[test]
    fn irect_operations() {
        let a = IRect::new(0, 0, 10, 10);
        let b = IRect::new(5, 5, 10, 10);
        assert_eq!(a.intersection(b), Some(IRect::new(5, 5, 5, 5)));
        assert_eq!(a.intersection(IRect::new(10, 0, 5, 5)), None);
        assert_eq!(a.union(b), IRect::new(0, 0, 15, 15));
        assert_eq!(a.union(IRect::default()), a);
        assert!(IRect::new(1, 1, 0, 3).is_empty());
        assert!(!a.is_empty());
    }

    #[test]
    fn corner_radii() {
        assert!(CornerRadii::ZERO.is_zero());
        assert!(!CornerRadii::uniform(1.0).is_zero());
        let clamped = CornerRadii {
            top_left: 100.0,
            top_right: 3.0,
            bottom_right: -4.0,
            bottom_left: 10.0,
        }
        .clamped(Size::new(40.0, 20.0));
        assert_eq!(clamped.top_left, 10.0);
        assert_eq!(clamped.top_right, 3.0);
        assert_eq!(clamped.bottom_right, 0.0);
        assert_eq!(clamped.bottom_left, 10.0);
    }

    #[test]
    fn transform_basics() {
        assert!(Transform::IDENTITY.is_identity());
        assert!(Transform::default().is_identity());
        assert!(Transform::translate(1.0, 2.0).is_translation());
        assert!(!Transform::translate(1.0, 2.0).is_identity());
        assert!(!Transform::scale(2.0, 1.0).is_translation());
        let moved = Transform::translate(5.0, 7.0).map_point(Point::new(1.0, 1.0));
        assert_eq!(moved, Point::new(6.0, 8.0));
        let scaled = Transform::scale(2.0, 3.0).map_point(Point::new(1.0, 1.0));
        assert_eq!(scaled, Point::new(2.0, 3.0));
    }

    #[test]
    fn rotation_is_clockwise_with_y_down() {
        let quarter = Transform::rotate(std::f32::consts::FRAC_PI_2);
        // The point to the right of the origin ends up below it.
        assert!(point_close(
            quarter.map_point(Point::new(1.0, 0.0)),
            Point::new(0.0, 1.0)
        ));
        assert!(point_close(
            quarter.map_point(Point::new(0.0, 1.0)),
            Point::new(-1.0, 0.0)
        ));
    }

    #[test]
    fn then_applies_self_first() {
        let transform = Transform::scale(2.0, 2.0).then(Transform::translate(10.0, 0.0));
        assert_eq!(
            transform.map_point(Point::new(1.0, 1.0)),
            Point::new(12.0, 2.0)
        );
        let reversed = Transform::translate(10.0, 0.0).then(Transform::scale(2.0, 2.0));
        assert_eq!(
            reversed.map_point(Point::new(1.0, 1.0)),
            Point::new(22.0, 2.0)
        );
    }

    #[test]
    fn inverse_undoes_the_transform() {
        let transform = Transform::rotate(0.7)
            .then(Transform::scale(2.0, 0.5))
            .then(Transform::translate(3.0, -4.0));
        let inverse = transform.inverse().unwrap();
        let point = Point::new(5.0, -2.0);
        assert!(point_close(
            inverse.map_point(transform.map_point(point)),
            point
        ));
        assert!(Transform::scale(0.0, 1.0).inverse().is_none());
        assert!(Transform::scale(f32::NAN, 1.0).inverse().is_none());
    }

    #[test]
    fn map_rect_is_the_bounding_box() {
        let rect = Rect::new(0.0, 0.0, 10.0, 10.0);
        assert_eq!(
            Transform::translate(5.0, 5.0).map_rect(rect),
            Rect::new(5.0, 5.0, 10.0, 10.0)
        );
        let rotated = Transform::rotate(std::f32::consts::FRAC_PI_2).map_rect(rect);
        assert!(close(rotated.x, -10.0) && close(rotated.y, 0.0));
        assert!(close(rotated.width, 10.0) && close(rotated.height, 10.0));
        let flipped = Transform::scale(-1.0, 1.0).map_rect(rect);
        assert_eq!(flipped, Rect::new(-10.0, 0.0, 10.0, 10.0));
    }

    #[test]
    fn color_from_bytes_and_premultiplication() {
        let color = Color::from_rgba8(255, 0, 51, 128);
        assert!(close(color.r, 1.0) && close(color.g, 0.0));
        assert!(close(color.b, 0.2) && close(color.a, 128.0 / 255.0));
        let premultiplied = Color::new(1.0, 0.5, 0.0, 0.5).premultiplied();
        assert_eq!(premultiplied, [0.5, 0.25, 0.0, 0.5]);
        assert_eq!(
            Color::WHITE.with_alpha(0.25),
            Color::new(1.0, 1.0, 1.0, 0.25)
        );
    }

    #[test]
    fn color_mix() {
        let mixed = Color::BLACK.mix(Color::WHITE, 0.25);
        assert_eq!(mixed, Color::new(0.25, 0.25, 0.25, 1.0));
        assert_eq!(
            Color::BLACK.mix(Color::TRANSPARENT, 1.0),
            Color::TRANSPARENT
        );
        assert_eq!(Color::BLACK.mix(Color::WHITE, 0.0), Color::BLACK);
    }

    #[test]
    fn color_parse_hex() {
        assert_eq!(Color::parse("#fff"), Some(Color::WHITE));
        assert_eq!(Color::parse("#000"), Some(Color::BLACK));
        assert_eq!(
            Color::parse("#f80"),
            Some(Color::from_rgba8(255, 136, 0, 255))
        );
        assert_eq!(
            Color::parse("#336699"),
            Some(Color::from_rgba8(0x33, 0x66, 0x99, 255))
        );
        // Qt puts the alpha first.
        assert_eq!(
            Color::parse("#80ff0000"),
            Some(Color::from_rgba8(255, 0, 0, 0x80))
        );
        assert_eq!(Color::parse("  #FFFFFF "), Some(Color::WHITE));
        for bad in ["", "#", "#12", "#12345", "#gggggg", "fff", "#1234567890"] {
            assert_eq!(Color::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn color_parse_names() {
        assert_eq!(Color::parse("red"), Some(Color::from_rgba8(255, 0, 0, 255)));
        assert_eq!(Color::parse("White"), Some(Color::WHITE));
        assert_eq!(Color::parse("transparent"), Some(Color::TRANSPARENT));
        assert_eq!(Color::parse("grey"), Color::parse("gray"));
        assert_eq!(
            Color::parse("cornflowerblue"),
            Some(Color::from_rgba8(100, 149, 237, 255))
        );
        assert_eq!(Color::parse("notacolor"), None);
    }

    #[test]
    fn named_colors_are_sorted_for_binary_search() {
        assert!(NAMED_COLORS.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert_eq!(NAMED_COLORS.len(), 147);
    }

    #[test]
    fn region_collects_and_clips() {
        let mut region = Region::new();
        assert!(region.is_empty());
        assert_eq!(region.bounds(), Rect::ZERO);
        region.add(Rect::new(0.0, 0.0, 10.0, 10.0));
        region.add(Rect::new(100.0, 100.0, 0.0, 10.0));
        assert_eq!(region.rects().len(), 1);
        region.add(Rect::new(20.0, 20.0, 10.0, 10.0));
        assert_eq!(region.bounds(), Rect::new(0.0, 0.0, 30.0, 30.0));
        region.intersect(Rect::new(5.0, 5.0, 20.0, 20.0));
        assert_eq!(
            region.rects(),
            [
                Rect::new(5.0, 5.0, 5.0, 5.0),
                Rect::new(20.0, 20.0, 5.0, 5.0)
            ]
        );
        region.clear();
        assert!(region.is_empty());
    }

    #[test]
    fn region_collapses_past_sixteen_rects() {
        let mut region = Region::new();
        for index in 0..16 {
            region.add(Rect::new(index as f32 * 10.0, 0.0, 5.0, 5.0));
        }
        assert_eq!(region.rects().len(), 16);
        region.add(Rect::new(160.0, 0.0, 5.0, 5.0));
        assert_eq!(region.rects(), [Rect::new(0.0, 0.0, 165.0, 5.0)]);
    }

    #[test]
    fn region_merges_regions_and_converts_to_pixels() {
        let mut first = Region::from_rect(Rect::new(0.5, 0.5, 1.0, 1.0));
        let second = Region::from_rect(Rect::new(10.0, 10.0, 2.0, 2.0));
        first.add_region(&second);
        assert_eq!(first.rects().len(), 2);
        assert_eq!(
            first.to_pixels(2.0),
            [IRect::new(1, 1, 2, 2), IRect::new(20, 20, 4, 4)]
        );
        assert!(Region::from_rect(Rect::ZERO).is_empty());
    }
}
