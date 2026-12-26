// Translated from AOSP android17-qpr2-release (Apache-2.0):
//   frameworks/base/core/java/android/view/animation/PathInterpolator.java
// See LICENSE (Apache-2.0) and NOTICE.
//
// PORT: Android flattens the path with Skia's native `Path.approximate`
//   (not local); `flatten` here is written from its description: each
//   curve becomes line segments whose distance from the curve is at most
//   PRECISION. The SVG path data parser replaces `PathParser` (whose parser
//   is native too) and is written from the SVG 1.1 path grammar.
// PORT: the Java exceptions are `PathError`s.

//! `PathInterpolator`: an interpolator along a path from (0, 0) to (1, 1).

use std::fmt;

/// `PathInterpolator.PRECISION`: the flattening tolerance.
pub const PRECISION: f32 = 0.002;

/// One segment of a path in the unit square (absolute coordinates).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum PathSegment {
    /// Move to (x, y).
    MoveTo(f32, f32),
    /// Line to (x, y).
    LineTo(f32, f32),
    /// Quadratic Bézier: control (cx, cy), end (x, y).
    QuadTo(f32, f32, f32, f32),
    /// Cubic Bézier: controls (c1x, c1y), (c2x, c2y), end (x, y).
    CubicTo(f32, f32, f32, f32, f32, f32),
    /// Close the subpath.
    Close,
}

/// Why a path cannot be an interpolator (`PathInterpolator.initPath`'s
/// `IllegalArgumentException`s, plus parse errors).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PathError {
    /// The path data or the Bézier list is malformed (with the reason).
    Parse(String),
    /// "The Path must start at (0,0) and end at (1,1)".
    Endpoints,
    /// "The Path cannot loop back on itself."
    LoopsBack,
    /// "The Path cannot have discontinuity in the X axis."
    Discontinuous,
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PathError::Parse(reason) => write!(f, "malformed path: {reason}"),
            PathError::Endpoints => f.write_str("the path must start at (0,0) and end at (1,1)"),
            PathError::LoopsBack => f.write_str("the path cannot loop back on itself"),
            PathError::Discontinuous => {
                f.write_str("the path cannot have a discontinuity in the x axis")
            }
        }
    }
}

impl std::error::Error for PathError {}

/// A path flattened into points sorted by x (`mX`, `mY` of the Java class).
#[derive(Clone, PartialEq, Debug)]
pub struct PathInterpolator {
    xs: Vec<f32>,
    ys: Vec<f32>,
}

impl PathInterpolator {
    /// `new PathInterpolator(controlX, controlY)`: a quadratic Bézier from
    /// (0, 0) to (1, 1).
    pub fn quad(control_x: f32, control_y: f32) -> PathInterpolator {
        let path = [
            PathSegment::MoveTo(0.0, 0.0),
            PathSegment::QuadTo(control_x, control_y, 1.0, 1.0),
        ];
        // A quadratic from (0, 0) to (1, 1) only fails the checks for a
        // control point outside the unit width (Java throws then too).
        PathInterpolator::from_path(&path).unwrap_or_else(|error| {
            panic!("PathInterpolator::quad({control_x}, {control_y}): {error}")
        })
    }

    /// `new PathInterpolator(controlX1, controlY1, controlX2, controlY2)`:
    /// a cubic Bézier from (0, 0) to (1, 1).
    pub fn cubic(x1: f32, y1: f32, x2: f32, y2: f32) -> PathInterpolator {
        let path = [
            PathSegment::MoveTo(0.0, 0.0),
            PathSegment::CubicTo(x1, y1, x2, y2, 1.0, 1.0),
        ];
        // Java throws `IllegalArgumentException` for control points that
        // make x loop back (outside 0..=1): a caller bug.
        PathInterpolator::from_path(&path).unwrap_or_else(|error| {
            panic!("PathInterpolator::cubic({x1}, {y1}, {x2}, {y2}): {error}")
        })
    }

    /// `new PathInterpolator(Path)`: checks as `initPath` does (starts at
    /// (0, 0), ends at (1, 1), x never decreases, no jump in x).
    pub fn from_path(path: &[PathSegment]) -> Result<PathInterpolator, PathError> {
        let points = approximate(path, PRECISION);
        let (Some(first), Some(last)) = (points.first(), points.last()) else {
            return Err(PathError::Endpoints);
        };
        if first.1 != 0.0 || first.2 != 0.0 || last.1 != 1.0 || last.2 != 1.0 {
            return Err(PathError::Endpoints);
        }
        let mut xs = Vec::with_capacity(points.len());
        let mut ys = Vec::with_capacity(points.len());
        let mut prev_x = 0.0_f32;
        let mut prev_fraction = 0.0_f32;
        for &(fraction, x, y) in &points {
            if fraction == prev_fraction && x != prev_x {
                return Err(PathError::Discontinuous);
            }
            if x < prev_x {
                return Err(PathError::LoopsBack);
            }
            xs.push(x);
            ys.push(y);
            prev_x = x;
            prev_fraction = fraction;
        }
        Ok(PathInterpolator { xs, ys })
    }

    /// The `pathData` form (`android:pathData`, SVG path syntax: `M m L l
    /// H h V v C c S s Q q T t A a Z z`, numbers separated by commas or
    /// spaces), as SystemUI's `EMPHASIZED` uses:
    /// `"M 0,0 C 0.05, 0, 0.133333, 0.06, 0.166666, 0.4 C 0.208333, 0.82, 0.25, 1, 1, 1"`.
    pub fn from_svg_path_data(data: &str) -> Result<PathInterpolator, PathError> {
        PathInterpolator::from_path(&parse_svg_path_data(data)?)
    }

    /// QML's `easing.bezierCurve` list for `Easing.BezierSpline`: groups of
    /// six numbers (c1x, c1y, c2x, c2y, x, y), each a cubic segment starting
    /// where the previous one ended, the first at (0, 0), the last ending at
    /// (1, 1). `[0.05, 0.7, 0.1, 1, 1, 1]` is one segment.
    pub fn from_qml_bezier_curve(points: &[f32]) -> Result<PathInterpolator, PathError> {
        if points.is_empty() || !points.len().is_multiple_of(6) {
            return Err(PathError::Parse(format!(
                "a Bézier curve list needs groups of six numbers, got {}",
                points.len()
            )));
        }
        if points.iter().any(|value| !value.is_finite()) {
            return Err(PathError::Parse(
                "a Bézier curve list holds a non-finite number".into(),
            ));
        }
        let mut path = Vec::with_capacity(points.len() / 6 + 1);
        path.push(PathSegment::MoveTo(0.0, 0.0));
        for &[c1x, c1y, c2x, c2y, x, y] in points.as_chunks::<6>().0 {
            path.push(PathSegment::CubicTo(c1x, c1y, c2x, c2y, x, y));
        }
        PathInterpolator::from_path(&path)
    }

    /// `getInterpolation`: 0 for `t <= 0`, 1 for `t >= 1`, else a binary
    /// search for `t` among the x values and a linear interpolation of y
    /// between the neighbours.
    pub fn get_interpolation(&self, t: f32) -> f32 {
        if t <= 0.0 {
            return 0.0;
        } else if t >= 1.0 {
            return 1.0;
        }
        // Do a binary search for the correct x to interpolate between.
        let mut start_index = 0;
        let mut end_index = self.xs.len() - 1;
        while end_index - start_index > 1 {
            let mid_index = (start_index + end_index) / 2;
            if t < self.xs[mid_index] {
                end_index = mid_index;
            } else {
                start_index = mid_index;
            }
        }

        let x_range = self.xs[end_index] - self.xs[start_index];
        if x_range == 0.0 {
            return self.ys[start_index];
        }

        let t_in_range = t - self.xs[start_index];
        let fraction = t_in_range / x_range;

        let start_y = self.ys[start_index];
        let end_y = self.ys[end_index];
        start_y + (fraction * (end_y - start_y))
    }

    /// The flattened points (x, y), sorted by x.
    pub fn points(&self) -> impl Iterator<Item = (f32, f32)> + '_ {
        self.xs.iter().copied().zip(self.ys.iter().copied())
    }
}

/// Parses SVG path data into absolute segments (relative commands resolved,
/// `H`/`V` as lines, `S`/`T` with reflected controls, arcs converted to
/// cubic Béziers).
pub fn parse_svg_path_data(data: &str) -> Result<Vec<PathSegment>, PathError> {
    SvgParser::new(data).parse()
}

/// Flattens a path into points with at most [`PRECISION`] between the
/// polyline and the curves, in path order.
pub fn flatten(path: &[PathSegment], precision: f32) -> Vec<(f32, f32)> {
    approximate(path, precision)
        .into_iter()
        .map(|(_, x, y)| (x, y))
        .collect()
}

/// The deepest subdivision of one curve (2^16 pieces): a bound for
/// degenerate input (NaN, huge coordinates), never reached by curves in
/// the unit square at [`PRECISION`].
const MAX_DEPTH: u32 = 16;

/// `Path.approximate(precision)`: (fraction of the path length, x, y) per
/// point. A move adds a point without adding length, so a jump shows as two
/// points with the same fraction; a path that does not start with a move
/// starts at (0, 0), as Skia's paths do.
fn approximate(path: &[PathSegment], precision: f32) -> Vec<(f32, f32, f32)> {
    let precision = f64::from(precision.abs()).max(1e-9);
    let mut points: Vec<(f64, f64, f64)> = Vec::new();
    let mut length = 0.0_f64;
    let mut current = (0.0_f64, 0.0_f64);
    let mut subpath_start = current;

    let line_to = |points: &mut Vec<(f64, f64, f64)>,
                   length: &mut f64,
                   current: &mut (f64, f64),
                   to: (f64, f64)| {
        *length += (to.0 - current.0).hypot(to.1 - current.1);
        points.push((*length, to.0, to.1));
        *current = to;
    };

    for (index, segment) in path.iter().enumerate() {
        if index == 0 && !matches!(segment, PathSegment::MoveTo(..)) {
            points.push((0.0, 0.0, 0.0));
        }
        match *segment {
            PathSegment::MoveTo(x, y) => {
                current = (f64::from(x), f64::from(y));
                subpath_start = current;
                points.push((length, current.0, current.1));
            }
            PathSegment::LineTo(x, y) => {
                line_to(
                    &mut points,
                    &mut length,
                    &mut current,
                    (f64::from(x), f64::from(y)),
                );
            }
            PathSegment::QuadTo(cx, cy, x, y) => {
                let p0 = current;
                let p1 = (f64::from(cx), f64::from(cy));
                let p2 = (f64::from(x), f64::from(y));
                let mut pieces = Vec::new();
                subdivide_quad(p0, p1, p2, precision, 0, &mut pieces);
                if let Some(last) = pieces.last_mut() {
                    *last = p2;
                }
                for point in pieces {
                    line_to(&mut points, &mut length, &mut current, point);
                }
            }
            PathSegment::CubicTo(c1x, c1y, c2x, c2y, x, y) => {
                let p0 = current;
                let p1 = (f64::from(c1x), f64::from(c1y));
                let p2 = (f64::from(c2x), f64::from(c2y));
                let p3 = (f64::from(x), f64::from(y));
                let mut pieces = Vec::new();
                subdivide_cubic(p0, p1, p2, p3, precision, 0, &mut pieces);
                if let Some(last) = pieces.last_mut() {
                    *last = p3;
                }
                for point in pieces {
                    line_to(&mut points, &mut length, &mut current, point);
                }
            }
            PathSegment::Close => {
                line_to(&mut points, &mut length, &mut current, subpath_start);
            }
        }
    }

    let total = length;
    points
        .into_iter()
        .map(|(at, x, y)| {
            let fraction = if total > 0.0 { at / total } else { 0.0 };
            (fraction as f32, x as f32, y as f32)
        })
        .collect()
}

/// The distance of `p` from the segment `a`–`b`.
fn distance_to_segment(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length_sq = dx * dx + dy * dy;
    if length_sq == 0.0 {
        return (p.0 - a.0).hypot(p.1 - a.1);
    }
    let t = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / length_sq).clamp(0.0, 1.0);
    (p.0 - (a.0 + t * dx)).hypot(p.1 - (a.1 + t * dy))
}

fn midpoint(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5)
}

/// Pushes the end points of the pieces of a quadratic Bézier whose control
/// point lies within `precision` of its chord (the curve lies in the
/// triangle of its control points, so within `precision` of the chord).
fn subdivide_quad(
    p0: (f64, f64),
    p1: (f64, f64),
    p2: (f64, f64),
    precision: f64,
    depth: u32,
    out: &mut Vec<(f64, f64)>,
) {
    let flat = distance_to_segment(p1, p0, p2) <= precision;
    if flat || depth >= MAX_DEPTH || !p1.0.is_finite() || !p1.1.is_finite() {
        out.push(p2);
        return;
    }
    // de Casteljau at t = 0.5.
    let p01 = midpoint(p0, p1);
    let p12 = midpoint(p1, p2);
    let mid = midpoint(p01, p12);
    subdivide_quad(p0, p01, mid, precision, depth + 1, out);
    subdivide_quad(mid, p12, p2, precision, depth + 1, out);
}

/// As [`subdivide_quad`] for a cubic Bézier (both control points within
/// `precision` of the chord).
fn subdivide_cubic(
    p0: (f64, f64),
    p1: (f64, f64),
    p2: (f64, f64),
    p3: (f64, f64),
    precision: f64,
    depth: u32,
    out: &mut Vec<(f64, f64)>,
) {
    let flat = distance_to_segment(p1, p0, p3) <= precision
        && distance_to_segment(p2, p0, p3) <= precision;
    let finite = [p1, p2].iter().all(|p| p.0.is_finite() && p.1.is_finite());
    if flat || depth >= MAX_DEPTH || !finite {
        out.push(p3);
        return;
    }
    // de Casteljau at t = 0.5.
    let p01 = midpoint(p0, p1);
    let p12 = midpoint(p1, p2);
    let p23 = midpoint(p2, p3);
    let p012 = midpoint(p01, p12);
    let p123 = midpoint(p12, p23);
    let mid = midpoint(p012, p123);
    subdivide_cubic(p0, p01, p012, mid, precision, depth + 1, out);
    subdivide_cubic(mid, p123, p23, p3, precision, depth + 1, out);
}

/// A parser for the SVG 1.1 path data grammar.
struct SvgParser<'a> {
    bytes: &'a [u8],
    pos: usize,
    segments: Vec<PathSegment>,
    current: (f64, f64),
    subpath_start: (f64, f64),
    /// The second control point of the previous C/S, for S.
    last_cubic_control: Option<(f64, f64)>,
    /// The control point of the previous Q/T, for T.
    last_quad_control: Option<(f64, f64)>,
}

impl<'a> SvgParser<'a> {
    fn new(data: &'a str) -> SvgParser<'a> {
        SvgParser {
            bytes: data.as_bytes(),
            pos: 0,
            segments: Vec::new(),
            current: (0.0, 0.0),
            subpath_start: (0.0, 0.0),
            last_cubic_control: None,
            last_quad_control: None,
        }
    }

    fn error(&self, reason: &str) -> PathError {
        PathError::Parse(format!("{reason} at byte {}", self.pos))
    }

    fn skip_whitespace(&mut self) {
        while self.pos < self.bytes.len() && is_svg_whitespace(self.bytes[self.pos]) {
            self.pos += 1;
        }
    }

    /// Whitespace, then at most one comma with whitespace around it.
    fn skip_separator(&mut self) {
        self.skip_whitespace();
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b',' {
            self.pos += 1;
            self.skip_whitespace();
        }
    }

    /// Whether a number starts at the cursor (after whitespace and commas).
    fn at_number(&mut self) -> bool {
        self.skip_separator();
        matches!(
            self.bytes.get(self.pos),
            Some(b'0'..=b'9' | b'+' | b'-' | b'.')
        )
    }

    fn number(&mut self) -> Result<f64, PathError> {
        self.skip_separator();
        let start = self.pos;
        let bytes = self.bytes;
        let mut pos = self.pos;
        if matches!(bytes.get(pos), Some(b'+' | b'-')) {
            pos += 1;
        }
        let mut digits = 0;
        while matches!(bytes.get(pos), Some(b'0'..=b'9')) {
            pos += 1;
            digits += 1;
        }
        if bytes.get(pos) == Some(&b'.') {
            pos += 1;
            while matches!(bytes.get(pos), Some(b'0'..=b'9')) {
                pos += 1;
                digits += 1;
            }
        }
        if digits == 0 {
            return Err(self.error("expected a number"));
        }
        if matches!(bytes.get(pos), Some(b'e' | b'E')) {
            let mut exponent = pos + 1;
            if matches!(bytes.get(exponent), Some(b'+' | b'-')) {
                exponent += 1;
            }
            if matches!(bytes.get(exponent), Some(b'0'..=b'9')) {
                while matches!(bytes.get(exponent), Some(b'0'..=b'9')) {
                    exponent += 1;
                }
                pos = exponent;
            }
        }
        self.pos = pos;
        // The slice holds ASCII only.
        let text = std::str::from_utf8(&bytes[start..pos]).map_err(|_| self.error("bad number"))?;
        let value: f64 = text.parse().map_err(|_| self.error("bad number"))?;
        if !value.is_finite() {
            return Err(self.error("number out of range"));
        }
        Ok(value)
    }

    /// An arc flag: `0` or `1`, which needs no separator after it.
    fn flag(&mut self) -> Result<bool, PathError> {
        self.skip_separator();
        let flag = match self.bytes.get(self.pos) {
            Some(b'0') => false,
            Some(b'1') => true,
            _ => return Err(self.error("expected an arc flag (0 or 1)")),
        };
        self.pos += 1;
        Ok(flag)
    }

    fn point(&mut self, relative: bool) -> Result<(f64, f64), PathError> {
        let x = self.number()?;
        let y = self.number()?;
        Ok(if relative {
            (self.current.0 + x, self.current.1 + y)
        } else {
            (x, y)
        })
    }

    fn parse(mut self) -> Result<Vec<PathSegment>, PathError> {
        self.skip_whitespace();
        if self.pos >= self.bytes.len() {
            return Err(self.error("empty path data"));
        }
        let mut first = true;
        loop {
            self.skip_whitespace();
            let Some(&command) = self.bytes.get(self.pos) else {
                break;
            };
            if first && !matches!(command, b'M' | b'm') {
                return Err(self.error("path data must start with a move (M or m)"));
            }
            first = false;
            self.pos += 1;
            self.command(command)?;
        }
        Ok(self.segments)
    }

    fn command(&mut self, command: u8) -> Result<(), PathError> {
        let relative = command.is_ascii_lowercase();
        match command.to_ascii_uppercase() {
            b'Z' => {
                self.segments.push(PathSegment::Close);
                self.current = self.subpath_start;
                self.last_cubic_control = None;
                self.last_quad_control = None;
            }
            b'M' => {
                let to = self.point(relative)?;
                self.move_to(to);
                // Further pairs are implicit line-tos.
                while self.at_number() {
                    let to = self.point(relative)?;
                    self.line_to(to);
                }
            }
            b'L' => loop {
                let to = self.point(relative)?;
                self.line_to(to);
                if !self.at_number() {
                    break;
                }
            },
            b'H' => loop {
                let x = self.number()?;
                let x = if relative { self.current.0 + x } else { x };
                self.line_to((x, self.current.1));
                if !self.at_number() {
                    break;
                }
            },
            b'V' => loop {
                let y = self.number()?;
                let y = if relative { self.current.1 + y } else { y };
                self.line_to((self.current.0, y));
                if !self.at_number() {
                    break;
                }
            },
            b'C' => loop {
                let c1 = self.point(relative)?;
                let c2 = self.point(relative)?;
                let to = self.point(relative)?;
                self.cubic_to(c1, c2, to);
                if !self.at_number() {
                    break;
                }
            },
            b'S' => loop {
                let c1 = match self.last_cubic_control {
                    Some(c) => (2.0 * self.current.0 - c.0, 2.0 * self.current.1 - c.1),
                    None => self.current,
                };
                let c2 = self.point(relative)?;
                let to = self.point(relative)?;
                self.cubic_to(c1, c2, to);
                if !self.at_number() {
                    break;
                }
            },
            b'Q' => loop {
                let c = self.point(relative)?;
                let to = self.point(relative)?;
                self.quad_to(c, to);
                if !self.at_number() {
                    break;
                }
            },
            b'T' => loop {
                let c = match self.last_quad_control {
                    Some(c) => (2.0 * self.current.0 - c.0, 2.0 * self.current.1 - c.1),
                    None => self.current,
                };
                let to = self.point(relative)?;
                self.quad_to(c, to);
                if !self.at_number() {
                    break;
                }
            },
            b'A' => loop {
                let rx = self.number()?;
                let ry = self.number()?;
                let rotation = self.number()?;
                let large_arc = self.flag()?;
                let sweep = self.flag()?;
                let to = self.point(relative)?;
                self.arc_to(rx, ry, rotation, large_arc, sweep, to);
                if !self.at_number() {
                    break;
                }
            },
            _ => {
                self.pos -= 1;
                return Err(self.error("unknown path command"));
            }
        }
        Ok(())
    }

    fn move_to(&mut self, to: (f64, f64)) {
        self.segments
            .push(PathSegment::MoveTo(to.0 as f32, to.1 as f32));
        self.current = to;
        self.subpath_start = to;
        self.last_cubic_control = None;
        self.last_quad_control = None;
    }

    fn line_to(&mut self, to: (f64, f64)) {
        self.segments
            .push(PathSegment::LineTo(to.0 as f32, to.1 as f32));
        self.current = to;
        self.last_cubic_control = None;
        self.last_quad_control = None;
    }

    fn cubic_to(&mut self, c1: (f64, f64), c2: (f64, f64), to: (f64, f64)) {
        self.segments.push(PathSegment::CubicTo(
            c1.0 as f32,
            c1.1 as f32,
            c2.0 as f32,
            c2.1 as f32,
            to.0 as f32,
            to.1 as f32,
        ));
        self.current = to;
        self.last_cubic_control = Some(c2);
        self.last_quad_control = None;
    }

    fn quad_to(&mut self, c: (f64, f64), to: (f64, f64)) {
        self.segments.push(PathSegment::QuadTo(
            c.0 as f32,
            c.1 as f32,
            to.0 as f32,
            to.1 as f32,
        ));
        self.current = to;
        self.last_cubic_control = None;
        self.last_quad_control = Some(c);
    }

    /// An elliptical arc as cubic Béziers of at most 90° each, per the SVG
    /// 1.1 implementation notes (F.6.5 endpoint to centre conversion, F.6.6
    /// radius correction).
    fn arc_to(
        &mut self,
        rx: f64,
        ry: f64,
        rotation_degrees: f64,
        large_arc: bool,
        sweep: bool,
        to: (f64, f64),
    ) {
        let from = self.current;
        let (mut rx, mut ry) = (rx.abs(), ry.abs());
        // F.6.2: identical end points omit the arc; a zero radius is a line.
        if from == to {
            self.last_cubic_control = None;
            self.last_quad_control = None;
            return;
        }
        if rx == 0.0 || ry == 0.0 {
            self.line_to(to);
            return;
        }
        let phi = rotation_degrees.to_radians();
        let (sin_phi, cos_phi) = phi.sin_cos();
        // F.6.5.1
        let dx2 = (from.0 - to.0) / 2.0;
        let dy2 = (from.1 - to.1) / 2.0;
        let x1p = cos_phi * dx2 + sin_phi * dy2;
        let y1p = -sin_phi * dx2 + cos_phi * dy2;
        // F.6.6.2: scale radii up when too small.
        let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
        if lambda > 1.0 {
            let scale = lambda.sqrt();
            rx *= scale;
            ry *= scale;
        }
        // F.6.5.2
        let rx2 = rx * rx;
        let ry2 = ry * ry;
        let numerator = rx2 * ry2 - rx2 * y1p * y1p - ry2 * x1p * x1p;
        let denominator = rx2 * y1p * y1p + ry2 * x1p * x1p;
        let mut coefficient = if denominator == 0.0 {
            0.0
        } else {
            (numerator / denominator).max(0.0).sqrt()
        };
        if large_arc == sweep {
            coefficient = -coefficient;
        }
        let cxp = coefficient * rx * y1p / ry;
        let cyp = -coefficient * ry * x1p / rx;
        // F.6.5.3
        let cx = cos_phi * cxp - sin_phi * cyp + (from.0 + to.0) / 2.0;
        let cy = sin_phi * cxp + cos_phi * cyp + (from.1 + to.1) / 2.0;
        // F.6.5.5 and F.6.5.6
        let angle = |ux: f64, uy: f64, vx: f64, vy: f64| -> f64 {
            let dot = ux * vx + uy * vy;
            let length = ux.hypot(uy) * vx.hypot(vy);
            let mut a = (dot / length).clamp(-1.0, 1.0).acos();
            if ux * vy - uy * vx < 0.0 {
                a = -a;
            }
            a
        };
        let ux = (x1p - cxp) / rx;
        let uy = (y1p - cyp) / ry;
        let vx = (-x1p - cxp) / rx;
        let vy = (-y1p - cyp) / ry;
        let theta1 = angle(1.0, 0.0, ux, uy);
        let mut delta = angle(ux, uy, vx, vy);
        let tau = std::f64::consts::TAU;
        if !sweep && delta > 0.0 {
            delta -= tau;
        } else if sweep && delta < 0.0 {
            delta += tau;
        }

        let pieces = (delta.abs() / std::f64::consts::FRAC_PI_2).ceil().max(1.0) as usize;
        let step = delta / pieces as f64;
        // The control distance of a cubic approximating a unit arc of `step`.
        let k = 4.0 / 3.0 * (step / 4.0).tan();
        let point_at = |theta: f64| -> ((f64, f64), (f64, f64)) {
            let (sin_t, cos_t) = theta.sin_cos();
            // The point and the derivative (unscaled by k) on the ellipse.
            let x = cx + rx * cos_phi * cos_t - ry * sin_phi * sin_t;
            let y = cy + rx * sin_phi * cos_t + ry * cos_phi * sin_t;
            let dx = -rx * cos_phi * sin_t - ry * sin_phi * cos_t;
            let dy = -rx * sin_phi * sin_t + ry * cos_phi * cos_t;
            ((x, y), (dx, dy))
        };
        let mut theta = theta1;
        let (_, mut d0) = point_at(theta);
        let mut p0 = from;
        for piece in 0..pieces {
            let next = theta + step;
            let (mut p3, d3) = point_at(next);
            if piece + 1 == pieces {
                p3 = to;
            }
            let c1 = (p0.0 + k * d0.0, p0.1 + k * d0.1);
            let c2 = (p3.0 - k * d3.0, p3.1 - k * d3.1);
            self.cubic_to(c1, c2, p3);
            theta = next;
            d0 = d3;
            p0 = p3;
        }
        // An arc is no cubic for the purpose of S's reflection.
        self.last_cubic_control = None;
    }
}

fn is_svg_whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}
