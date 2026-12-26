//! HyperTK, no upstream counterpart: values the toolkit animates.
//!
//! An [`Animatable`] value has up to four `f64` components. Tweens
//! interpolate them linearly (sRGB-encoded components for colours, as Qt
//! Quick's `ColorAnimation` and Android's `ArgbEvaluator` on encoded values
//! do); springs run one [`crate::SpringForce`] per component.

use hypertk_core::geom::{Color, CornerRadii, Insets, Point, Rect, Size};

/// A value that animations can interpolate and springs can drive.
///
/// Invariant: `from_components(v.to_components()) == v` for every value the
/// type can hold (components past [`Animatable::COMPONENTS`] are ignored and
/// written as 0).
pub trait Animatable: Clone + PartialEq + 'static {
    /// The number of meaningful components (1 to 4).
    const COMPONENTS: usize;

    /// The components (unused ones are 0).
    fn to_components(&self) -> [f64; 4];

    /// The value from its components.
    fn from_components(components: [f64; 4]) -> Self;

    /// `self + (to - self) * t` per component; `t` may lie outside 0..=1
    /// (overshooting interpolators).
    fn lerp(&self, to: &Self, t: f64) -> Self {
        let a = self.to_components();
        let b = to.to_components();
        let mut out = [0.0; 4];
        for i in 0..Self::COMPONENTS.min(4) {
            out[i] = a[i] + (b[i] - a[i]) * t;
        }
        Self::from_components(out)
    }
}

impl Animatable for f32 {
    const COMPONENTS: usize = 1;
    fn to_components(&self) -> [f64; 4] {
        [f64::from(*self), 0.0, 0.0, 0.0]
    }
    fn from_components(c: [f64; 4]) -> Self {
        c[0] as f32
    }
}

impl Animatable for f64 {
    const COMPONENTS: usize = 1;
    fn to_components(&self) -> [f64; 4] {
        [*self, 0.0, 0.0, 0.0]
    }
    fn from_components(c: [f64; 4]) -> Self {
        c[0]
    }
}

impl Animatable for Point {
    const COMPONENTS: usize = 2;
    fn to_components(&self) -> [f64; 4] {
        [f64::from(self.x), f64::from(self.y), 0.0, 0.0]
    }
    fn from_components(c: [f64; 4]) -> Self {
        Point::new(c[0] as f32, c[1] as f32)
    }
}

impl Animatable for Size {
    const COMPONENTS: usize = 2;
    fn to_components(&self) -> [f64; 4] {
        [f64::from(self.width), f64::from(self.height), 0.0, 0.0]
    }
    fn from_components(c: [f64; 4]) -> Self {
        Size::new(c[0] as f32, c[1] as f32)
    }
}

impl Animatable for Rect {
    const COMPONENTS: usize = 4;
    fn to_components(&self) -> [f64; 4] {
        [
            f64::from(self.x),
            f64::from(self.y),
            f64::from(self.width),
            f64::from(self.height),
        ]
    }
    fn from_components(c: [f64; 4]) -> Self {
        Rect::new(c[0] as f32, c[1] as f32, c[2] as f32, c[3] as f32)
    }
}

/// Straight (not premultiplied) sRGB-encoded components, as stored.
impl Animatable for Color {
    const COMPONENTS: usize = 4;
    fn to_components(&self) -> [f64; 4] {
        [
            f64::from(self.r),
            f64::from(self.g),
            f64::from(self.b),
            f64::from(self.a),
        ]
    }
    fn from_components(c: [f64; 4]) -> Self {
        Color::new(c[0] as f32, c[1] as f32, c[2] as f32, c[3] as f32)
    }
}

impl Animatable for CornerRadii {
    const COMPONENTS: usize = 4;
    fn to_components(&self) -> [f64; 4] {
        [
            f64::from(self.top_left),
            f64::from(self.top_right),
            f64::from(self.bottom_right),
            f64::from(self.bottom_left),
        ]
    }
    fn from_components(c: [f64; 4]) -> Self {
        CornerRadii {
            top_left: c[0] as f32,
            top_right: c[1] as f32,
            bottom_right: c[2] as f32,
            bottom_left: c[3] as f32,
        }
    }
}

impl Animatable for Insets {
    const COMPONENTS: usize = 4;
    fn to_components(&self) -> [f64; 4] {
        [
            f64::from(self.left),
            f64::from(self.top),
            f64::from(self.right),
            f64::from(self.bottom),
        ]
    }
    fn from_components(c: [f64; 4]) -> Self {
        Insets {
            left: c[0] as f32,
            top: c[1] as f32,
            right: c[2] as f32,
            bottom: c[3] as f32,
        }
    }
}
