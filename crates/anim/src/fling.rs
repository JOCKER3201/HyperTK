// Translated from AOSP android17-qpr2-release (Apache-2.0):
//   packages/apps/Launcher3/src/com/android/launcher3/util/FlingAnimation.java
// See LICENSE (Apache-2.0) and NOTICE.
//
// PORT: only the physics: the drop target, drag layer and launcher state
//   are the caller's. The Java class reads the icon rect and the dragged
//   view's rect itself; here they are constructor arguments. The
//   `TimeInterpolator` that skips the first frame's offset is
//   `FlingAnimation::fraction_offset` (the caller passes the time that
//   passed before its first frame).

//! Launcher3's fling of a dragged item onto a drop target: constant
//! deceleration along the main axis, and the constant acceleration on the
//! other axis that brings the item's centre to the target's centre in the
//! same time.

use std::time::Duration;

use hypertk_core::geom::{Point, Rect};

use crate::interpolator::Interpolator;

/// `MAX_ACCELERATION`: the largest acceleration on one axis, px/ms².
pub const MAX_ACCELERATION: f32 = 0.5;
/// `DRAG_END_DELAY`: time after the fling before the drop completes.
pub const DRAG_END_DELAY: Duration = Duration::from_millis(300);
/// `DRAG_END_DELAY` in milliseconds, as the Java `int`.
const DRAG_END_DELAY_MS: i32 = 300;

/// `RectF.centerX()`: `(left + right) * 0.5f`.
fn center_x(rect: Rect) -> f32 {
    (rect.x + rect.right()) * 0.5
}

/// `RectF.centerY()`.
fn center_y(rect: Rect) -> f32 {
    (rect.y + rect.bottom()) * 0.5
}

/// `(int) Math.round(double)`: `floor(t + 0.5)`, saturating at the `int`
/// range (and 0 for NaN), as Java's casts do.
fn java_round(t: f64) -> i32 {
    let rounded = (t + 0.5).floor();
    if rounded.is_nan() {
        0
    } else {
        rounded.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
    }
}

/// `mAlphaInterpolator = new DecelerateInterpolator(0.75f)`'s factor.
pub const ALPHA_DECELERATE_FACTOR: f32 = 0.75;

/// One fling (the fields of the Java class after `run()`'s set-up).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct FlingAnimation {
    /// `mFrom`: the dragged item's rect (already inset by its scale).
    pub from: Rect,
    /// `mUX`, `mUY`: the initial velocity in px/ms.
    pub velocity: Point,
    /// `mAX`, `mAY`: the accelerations in px/ms².
    pub acceleration: Point,
    /// `mDuration` in ms (rounded as `Math.round`).
    pub duration_ms: i32,
}

impl FlingAnimation {
    /// `run()`'s set-up: `from` is the dragged item's rect in the drag
    /// layer (inset by its scale as the Java code does with the view's
    /// scale: the caller passes the inset rect), `velocity_px_per_s` the
    /// fling velocity (px/s, divided by 1000 as the constructor does),
    /// `target_center` the icon rect's exact centre. The duration comes
    /// from `initFlingUpDuration` when |uy| > |ux|, else from
    /// `initFlingLeftDuration`.
    pub fn new(from: Rect, velocity_px_per_s: Point, target_center: Point) -> FlingAnimation {
        let mut fling = FlingAnimation {
            from,
            velocity: Point::new(velocity_px_per_s.x / 1000.0, velocity_px_per_s.y / 1000.0),
            acceleration: Point::new(0.0, 0.0),
            duration_ms: 0,
        };
        fling.duration_ms = if fling.velocity.y.abs() > fling.velocity.x.abs() {
            fling.init_fling_up_duration(target_center)
        } else {
            fling.init_fling_left_duration(target_center)
        };
        fling
    }

    /// `initFlingUpDuration`: a constant deceleration upwards until the
    /// item leaves the top, and the horizontal acceleration that brings its
    /// centre to the target's centre in that time.
    fn init_fling_up_duration(&mut self, target_center: Point) -> i32 {
        let u_x = self.velocity.x;
        let u_y = self.velocity.y;
        let s_y = -self.from.bottom();

        let mut d = u_y * u_y + 2.0 * s_y * MAX_ACCELERATION;
        if d >= 0.0 {
            // sY can be reached under the MAX_ACCELERATION.
            self.acceleration.y = MAX_ACCELERATION;
        } else {
            // sY is not reachable: decrease the acceleration so that sY is
            // almost reached.
            d = 0.0;
            self.acceleration.y = u_y * u_y / (2.0 * -s_y);
        }
        let t = (-f64::from(u_y) - f64::from(d).sqrt()) / f64::from(self.acceleration.y);

        let s_x = -center_x(self.from) + target_center.x;

        // Horizontal acceleration such that u*t + a*t*t/2 = s.
        self.acceleration.x = ((f64::from(s_x) - t * f64::from(u_x)) * 2.0 / (t * t)) as f32;
        java_round(t)
    }

    /// `initFlingLeftDuration`: as [`Self::init_fling_up_duration`] with
    /// the axes swapped (the item leaves on the left).
    fn init_fling_left_duration(&mut self, target_center: Point) -> i32 {
        let u_x = self.velocity.x;
        let u_y = self.velocity.y;
        let s_x = -self.from.right();

        let mut d = u_x * u_x + 2.0 * s_x * MAX_ACCELERATION;
        if d >= 0.0 {
            // sX can be reached under the MAX_ACCELERATION.
            self.acceleration.x = MAX_ACCELERATION;
        } else {
            // sX is not reachable: decrease the acceleration so that sX is
            // almost reached.
            d = 0.0;
            self.acceleration.x = u_x * u_x / (2.0 * -s_x);
        }
        let t = (-f64::from(u_x) - f64::from(d).sqrt()) / f64::from(self.acceleration.x);

        let s_y = -center_y(self.from) + target_center.y;

        // Vertical acceleration such that u*t + a*t*t/2 = s.
        self.acceleration.y = ((f64::from(s_y) - t * f64::from(u_y)) * 2.0 / (t * t)) as f32;
        java_round(t)
    }

    /// The whole animation: `mDuration + DRAG_END_DELAY`.
    pub fn total_duration(&self) -> Duration {
        Duration::from_millis(u64::try_from(self.duration_ms).unwrap_or(0)) + DRAG_END_DELAY
    }

    /// `mAnimationTimeFraction = mDuration / (mDuration + DRAG_END_DELAY)`.
    pub fn animation_time_fraction(&self) -> f32 {
        self.duration_ms as f32 / (self.duration_ms + DRAG_END_DELAY_MS) as f32
    }

    /// `onAnimationUpdate` for the animator's fraction `t` (0 to 1 over the
    /// total duration): the translation (the item's top-left) and the alpha.
    pub fn update(&self, t: f32) -> (Point, f32) {
        let fraction = self.animation_time_fraction();
        let t = if t > fraction { 1.0 } else { t / fraction };
        let time = t * self.duration_ms as f32;
        let x = time * self.velocity.x + self.from.x + self.acceleration.x * time * time / 2.0;
        let y = time * self.velocity.y + self.from.y + self.acceleration.y * time * time / 2.0;
        let alpha = 1.0
            - Interpolator::Decelerate {
                factor: ALPHA_DECELERATE_FACTOR,
            }
            .interpolate(t);
        (Point::new(x, y), alpha)
    }

    /// The first-frame offset of the Java `TimeInterpolator`:
    /// `min(0.5, elapsed / total_duration)` for the time that passed between
    /// the fling and the first frame.
    pub fn fraction_offset(&self, elapsed: Duration) -> f32 {
        let total_ms = f64::from(self.duration_ms + DRAG_END_DELAY_MS);
        0.5_f32.min((elapsed.as_secs_f64() * 1000.0 / total_ms) as f32)
    }
}
