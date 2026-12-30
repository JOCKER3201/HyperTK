//! HyperTK, no upstream counterpart: the one corner radius of every rounded
//! element.
//!
//! HyperWM's `decoration:rounding` (logical pixels) is the windows' corner
//! radius, and every rounded element of an application follows it so that
//! the windows and the application look alike. The whole shape scale
//! collapses to one rule:
//!
//! > radius = min(rounding, half the element's shorter side)
//!
//! A pill or capsule is the same rule at its height (a fully round end when
//! the rounding is large). Where the rows of a group meet, the inner corners
//! take a quarter of the rounding ([`group_inner`]). Intentional
//! circles (round icon buttons, radio buttons, avatars) are not rounded
//! rectangles and stay circles: their radius is half their side and does not
//! use this module.
//!
//! While the rounding is unknown ([`UNKNOWN`]: no compositor, or an option it
//! does not answer) every element keeps the radius it was designed with.
//!
//! [`Shape`] holds the value reactively: bindings made with its helpers
//! re-evaluate when [`Shape::set_rounding`] changes it. The pure functions
//! ([`radius`], [`pill`], [`group_inner`]) are the rule itself, for code
//! that has no `Shape` at hand.

use crate::elements::Rectangle;
use crate::reactive::Prop;

/// The value of an unknown rounding.
pub const UNKNOWN: f64 = -1.0;

/// The inner corners of a group of rows (the corners where two rows meet)
/// are this many dp while the rounding is unknown.
pub const GROUP_INNER_DP: f64 = 4.0;

/// The inner corners of a group take this part of the rounding: the default
/// rounding of 16 gives 4, 0 gives square corners, 24 gives 6.
pub const GROUP_INNER_DIVISOR: f64 = 4.0;

/// Whether `rounding` is a known radius.
pub fn is_known(rounding: f64) -> bool {
    rounding.is_finite() && rounding >= 0.0
}

/// The corner radius of an element whose shorter side is `shorter_side` and
/// whose own (designed) radius is `own`: the rounding, never more than half
/// the shorter side so that the corners never overlap; `own` unchanged while
/// the rounding is unknown.
pub fn radius(rounding: f64, own: f64, shorter_side: f64) -> f64 {
    if !is_known(rounding) {
        return own;
    }
    rounding.min(shorter_side.max(0.0) / 2.0)
}

/// The corner radius of a pill or capsule `height` tall: the rounding, never
/// more than half the height (a fully round end); half the height while the
/// rounding is unknown.
pub fn pill(rounding: f64, height: f64) -> f64 {
    radius(rounding, height / 2.0, height)
}

/// The radius of the inner corners of a group of rows (where two rows meet),
/// for a row whose shorter side is `shorter_side`, at `dp` pixels per dp: a
/// quarter of the rounding ([`GROUP_INNER_DIVISOR`]), at most half the
/// shorter side like every radius; [`GROUP_INNER_DP`] while the rounding is
/// unknown. The one place that decides the inner corners of every group.
pub fn group_inner(rounding: f64, dp: f64, shorter_side: f64) -> f64 {
    radius(
        if is_known(rounding) {
            rounding / GROUP_INNER_DIVISOR
        } else {
            UNKNOWN
        },
        GROUP_INNER_DP * dp,
        shorter_side,
    )
}

/// The rounding of an application, followed by everything that draws a
/// rounded corner. Cloning shares the value.
#[derive(Clone)]
pub struct Shape {
    rounding: Prop<f64>,
}

impl Default for Shape {
    fn default() -> Shape {
        Shape::new()
    }
}

impl Shape {
    /// A shape with an unknown rounding.
    pub fn new() -> Shape {
        Shape::with_rounding(UNKNOWN)
    }

    /// A shape with `rounding` (logical pixels; anything that is not a
    /// finite non-negative number is [`UNKNOWN`]).
    pub fn with_rounding(rounding: f64) -> Shape {
        Shape {
            rounding: Prop::new(normalised(rounding)),
        }
    }

    /// The rounding in logical pixels, [`UNKNOWN`] while it is not known
    /// (tracked: inside a binding it follows the value).
    pub fn rounding(&self) -> f64 {
        self.rounding.get()
    }

    /// Whether the rounding is known (tracked).
    pub fn is_known(&self) -> bool {
        is_known(self.rounding())
    }

    /// Sets the rounding: every binding made with this shape follows.
    pub fn set_rounding(&self, rounding: f64) {
        self.rounding.set(normalised(rounding));
    }

    /// Sets the rounding from an optional value; `None` is [`UNKNOWN`].
    pub fn set(&self, rounding: Option<f64>) {
        self.set_rounding(rounding.unwrap_or(UNKNOWN));
    }

    /// Makes the rounding follow `source` (logical pixels; anything that is
    /// not a radius is [`UNKNOWN`]) instead of being set, until the next
    /// [`Shape::set_rounding`].
    pub fn follow(&self, source: impl Fn() -> f64 + 'static) {
        self.rounding.bind(move || normalised(source()));
    }

    /// [`radius`] at the current rounding (tracked).
    pub fn radius(&self, own: f64, shorter_side: f64) -> f64 {
        radius(self.rounding(), own, shorter_side)
    }

    /// [`pill`] at the current rounding (tracked).
    pub fn pill(&self, height: f64) -> f64 {
        pill(self.rounding(), height)
    }

    /// [`group_inner`] at the current rounding (tracked).
    pub fn group_inner(&self, dp: f64, shorter_side: f64) -> f64 {
        group_inner(self.rounding(), dp, shorter_side)
    }

    /// Binds `prop` to [`Shape::radius`] of an element with the own radius
    /// `own()` and the shorter side `shorter_side()`.
    pub fn bind_radius(
        &self,
        prop: &Prop<f32>,
        own: impl Fn() -> f32 + 'static,
        shorter_side: impl Fn() -> f32 + 'static,
    ) {
        let shape = self.clone();
        prop.bind(move || shape.radius(f64::from(own()), f64::from(shorter_side())) as f32);
    }

    /// Binds `prop` to [`Shape::pill`] of an element `height()` tall.
    pub fn bind_pill(&self, prop: &Prop<f32>, height: impl Fn() -> f32 + 'static) {
        let shape = self.clone();
        prop.bind(move || shape.pill(f64::from(height())) as f32);
    }

    /// Binds `prop` to [`Shape::group_inner`] of an element with the shorter
    /// side `shorter_side()`, at `dp()` pixels per dp.
    pub fn bind_group_inner(
        &self,
        prop: &Prop<f32>,
        dp: impl Fn() -> f64 + 'static,
        shorter_side: impl Fn() -> f32 + 'static,
    ) {
        let shape = self.clone();
        prop.bind(move || shape.group_inner(dp(), f64::from(shorter_side())) as f32);
    }

    /// Binds a rectangle's `radius` to the rule, with `own()` as the designed
    /// radius and the rectangle's own size as the sides.
    pub fn bind_rectangle(&self, rectangle: &Rectangle, own: impl Fn() -> f32 + 'static) {
        let (width, height) = (rectangle.width.clone(), rectangle.height.clone());
        self.bind_radius(&rectangle.radius, own, move || {
            width.get().min(height.get())
        });
    }

    /// Binds a rectangle's `radius` to the pill rule at its height.
    pub fn bind_pill_rectangle(&self, rectangle: &Rectangle) {
        let height = rectangle.height.clone();
        self.bind_pill(&rectangle.radius, move || height.get());
    }
}

/// `rounding` if it is a radius, else [`UNKNOWN`].
fn normalised(rounding: f64) -> f64 {
    if is_known(rounding) {
        rounding
    } else {
        UNKNOWN
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reactive::Memo;

    fn close(got: f64, want: f64) {
        assert!((got - want).abs() < 1e-9, "{got} != {want}");
    }

    #[test]
    fn an_unknown_rounding_keeps_the_own_radius() {
        close(radius(UNKNOWN, 28.0, 100.0), 28.0);
        close(radius(f64::NAN, 28.0, 100.0), 28.0);
        close(radius(f64::INFINITY, 28.0, 100.0), 28.0);
        close(radius(UNKNOWN, 80.0, 20.0), 80.0);
        close(pill(UNKNOWN, 40.0), 20.0);
        close(group_inner(UNKNOWN, 1.5, 100.0), 6.0);
    }

    #[test]
    fn zero_rounding_is_square() {
        close(radius(0.0, 28.0, 100.0), 0.0);
        close(pill(0.0, 40.0), 0.0);
        close(group_inner(0.0, 1.0, 40.0), 0.0);
    }

    #[test]
    fn a_large_rounding_caps_at_half_the_shorter_side() {
        close(radius(10.0, 28.0, 100.0), 10.0);
        close(radius(10.0, 28.0, 12.0), 6.0);
        close(radius(1000.0, 28.0, 50.0), 25.0);
        close(radius(10.0, 28.0, -4.0), 0.0);
        close(pill(100.0, 40.0), 20.0);
        close(pill(10.0, 56.0), 10.0);
    }

    #[test]
    fn inner_corners_are_a_quarter_of_the_rounding() {
        close(group_inner(0.0, 1.0, 56.0), 0.0);
        close(group_inner(16.0, 1.0, 56.0), 4.0);
        close(group_inner(24.0, 1.0, 56.0), 6.0);
        close(group_inner(24.0, 2.0, 56.0), 6.0);
        close(group_inner(100.0, 1.0, 20.0), 10.0);
        close(group_inner(16.0, 1.0, 6.0), 3.0);
    }

    #[test]
    fn a_circle_does_not_use_the_rule() {
        // A circle's radius is half its side whatever the rounding is: the
        // rule never exceeds that, and an element that wants the circle does
        // not ask for it.
        for rounding in [0.0, 4.0, 1000.0] {
            assert!(radius(rounding, 20.0, 40.0) <= 20.0);
        }
    }

    #[test]
    fn a_change_of_the_value_updates_a_binding() {
        let shape = Shape::new();
        let rectangle = Rectangle::new();
        rectangle.width.set(100.0);
        rectangle.height.set(40.0);
        shape.bind_rectangle(&rectangle, || 16.0);
        assert_eq!(rectangle.radius.get(), 16.0);
        shape.set_rounding(8.0);
        assert_eq!(rectangle.radius.get(), 8.0);
        shape.set_rounding(500.0);
        assert_eq!(rectangle.radius.get(), 20.0);
        rectangle.height.set(10.0);
        assert_eq!(rectangle.radius.get(), 5.0);
        shape.set_rounding(0.0);
        assert_eq!(rectangle.radius.get(), 0.0);
        shape.set(None);
        assert_eq!(rectangle.radius.get(), 16.0);
    }

    #[test]
    fn pills_and_group_corners_follow_the_value() {
        let shape = Shape::with_rounding(10.0);
        let pill_box = Rectangle::new();
        pill_box.height.set(40.0);
        shape.bind_pill_rectangle(&pill_box);
        let inner = Prop::new(0.0f32);
        shape.bind_group_inner(&inner, || 1.0, || 56.0);
        assert_eq!(pill_box.radius.get(), 10.0);
        assert_eq!(inner.get(), 2.5);
        shape.set_rounding(24.0);
        assert_eq!(pill_box.radius.get(), 20.0);
        assert_eq!(inner.get(), 6.0);
        shape.set_rounding(0.0);
        assert_eq!(pill_box.radius.get(), 0.0);
        assert_eq!(inner.get(), 0.0);
        shape.set(None);
        assert_eq!(pill_box.radius.get(), 20.0);
        assert_eq!(inner.get(), 4.0);
    }

    #[test]
    fn a_followed_source_drives_the_value() {
        let source = Prop::new(12.0);
        let shape = Shape::new();
        let reader = source.clone();
        shape.follow(move || reader.get());
        assert_eq!(shape.rounding(), 12.0);
        source.set(3.0);
        assert_eq!(shape.rounding(), 3.0);
        source.set(UNKNOWN);
        assert!(!shape.is_known());
    }

    #[test]
    fn a_memo_reads_the_value_tracked() {
        let shape = Shape::with_rounding(6.0);
        let memo = {
            let shape = shape.clone();
            Memo::new(move || shape.radius(16.0, 100.0))
        };
        assert_eq!(memo.get(), 6.0);
        shape.set_rounding(-5.0);
        assert!(!shape.is_known());
        assert_eq!(memo.get(), 16.0);
    }
}
