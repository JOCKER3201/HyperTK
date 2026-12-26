// Translated from AOSP android17-qpr2-release (Apache-2.0):
//   frameworks/libs/systemui/animationlib/src/com/android/app/animation/Interpolators.java
// See LICENSE (Apache-2.0) and NOTICE.
//
// PORT: the `public static final Interpolator` constants are the variants of
//   `SystemUi`, in the Java file's order (CamelCase of the Java names);
//   `SystemUi::interpolator` builds each as the Java initialiser does.
// PORT: the helper methods are free functions; Java's overloads get
//   distinct names; `IllegalArgumentException` becomes a `None`/panic as
//   documented per function.

//! SystemUI's `Interpolators`.

use std::sync::Arc;

use crate::interpolator::Interpolator;
use crate::path::{PathInterpolator, PathSegment};

/// `Interpolators.FAST_FLING_PX_MS`: the velocity (px/ms) above which
/// [`scroll_interpolator_for_velocity`] picks `SCROLL`.
pub const FAST_FLING_PX_MS: f32 = 10.0;

/// The constants of `Interpolators.java`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SystemUi {
    /// `EMPHASIZED`: the two-segment path (fast_out_extra_slow_in).
    Emphasized,
    /// `EMPHASIZED_COMPLEMENT`.
    EmphasizedComplement,
    /// `EMPHASIZED_ACCELERATE`: (0.3, 0, 0.8, 0.15).
    EmphasizedAccelerate,
    /// `EMPHASIZED_DECELERATE`: (0.05, 0.7, 0.1, 1).
    EmphasizedDecelerate,
    /// `EXAGGERATED_EASE`.
    ExaggeratedEase,
    /// `INSTANT`: always 1.
    Instant,
    /// `FINAL_FRAME`: 0 until t == 1.
    FinalFrame,
    /// `OVERSHOOT_0_75`.
    Overshoot0_75,
    /// `OVERSHOOT_1_2`.
    Overshoot1_2,
    /// `OVERSHOOT_1_7`.
    Overshoot1_7,
    /// `STANDARD`: (0.2, 0, 0, 1).
    Standard,
    /// `STANDARD_ACCELERATE`: (0.3, 0, 1, 1).
    StandardAccelerate,
    /// `STANDARD_DECELERATE`: (0, 0, 0, 1).
    StandardDecelerate,
    /// `LEGACY`: (0.4, 0, 0.2, 1).
    Legacy,
    /// `LEGACY_ACCELERATE`: (0.4, 0, 1, 1).
    LegacyAccelerate,
    /// `LEGACY_DECELERATE`: (0, 0, 0.2, 1).
    LegacyDecelerate,
    /// `LINEAR`.
    Linear,
    /// `FAST_OUT_SLOW_IN` (= `LEGACY`).
    FastOutSlowIn,
    /// `FAST_OUT_LINEAR_IN` (= `LEGACY_ACCELERATE`).
    FastOutLinearIn,
    /// `LINEAR_OUT_SLOW_IN` (= `LEGACY_DECELERATE`).
    LinearOutSlowIn,
    /// `FAST_OUT_SLOW_IN_REVERSE`.
    FastOutSlowInReverse,
    /// `SLOW_OUT_LINEAR_IN`.
    SlowOutLinearIn,
    /// `AGGRESSIVE_EASE`.
    AggressiveEase,
    /// `AGGRESSIVE_EASE_IN_OUT`.
    AggressiveEaseInOut,
    /// `DECELERATED_EASE`.
    DeceleratedEase,
    /// `ACCELERATED_EASE`.
    AcceleratedEase,
    /// `ALPHA_IN`.
    AlphaIn,
    /// `ALPHA_OUT`.
    AlphaOut,
    /// `ACCELERATE`.
    Accelerate,
    /// `ACCELERATE_0_5`.
    Accelerate0_5,
    /// `ACCELERATE_0_75`.
    Accelerate0_75,
    /// `ACCELERATE_1_5`.
    Accelerate1_5,
    /// `ACCELERATE_2`.
    Accelerate2,
    /// `ACCELERATE_DECELERATE`.
    AccelerateDecelerate,
    /// `DECELERATE`.
    Decelerate,
    /// `DECELERATE_1_5`.
    Decelerate1_5,
    /// `DECELERATE_1_7`.
    Decelerate1_7,
    /// `DECELERATE_2`.
    Decelerate2,
    /// `DECELERATE_QUINT`.
    DecelerateQuint,
    /// `DECELERATE_3`.
    Decelerate3,
    /// `CUSTOM_40_40`.
    Custom40_40,
    /// `ICON_OVERSHOT`.
    IconOvershot,
    /// `ICON_OVERSHOT_LESS`.
    IconOvershotLess,
    /// `PANEL_CLOSE_ACCELERATED`.
    PanelCloseAccelerated,
    /// `BOUNCE`.
    Bounce,
    /// `CONTROL_STATE`.
    ControlState,
    /// `TOUCH_RESPONSE`.
    TouchResponse,
    /// `TOUCH_RESPONSE_REVERSE`.
    TouchResponseReverse,
    /// `TOUCH_RESPONSE_ACCEL_DEACCEL`.
    TouchResponseAccelDeaccel,
    /// `ZOOM_IN`.
    ZoomIn,
    /// `ZOOM_OUT` (focal length 0.35).
    ZoomOut,
    /// `SCROLL`: `(t − 1)⁵ + 1`.
    Scroll,
    /// `SCROLL_CUBIC`: `(t − 1)³ + 1`.
    ScrollCubic,
    /// `BACK_GESTURE`: (0.1, 0.1, 0, 1).
    BackGesture,
}

impl SystemUi {
    /// The interpolator, built as the Java initialiser builds it.
    pub fn interpolator(self) -> Interpolator {
        use SystemUi as S;
        match self {
            S::Emphasized => path(&EMPHASIZED_PATH),
            S::EmphasizedComplement => path(&EMPHASIZED_COMPLEMENT_PATH),
            S::EmphasizedAccelerate => Interpolator::cubic(0.3, 0.0, 0.8, 0.15),
            S::EmphasizedDecelerate => Interpolator::cubic(0.05, 0.7, 0.1, 1.0),
            S::ExaggeratedEase => path(&EXAGGERATED_EASE_PATH),
            S::Instant => Interpolator::custom(|_| 1.0),
            S::FinalFrame => Interpolator::custom(|t| if t < 1.0 { 0.0 } else { 1.0 }),
            S::Overshoot0_75 => Interpolator::Overshoot { tension: 0.75 },
            S::Overshoot1_2 => Interpolator::Overshoot { tension: 1.2 },
            S::Overshoot1_7 => Interpolator::Overshoot { tension: 1.7 },
            S::Standard => Interpolator::cubic(0.2, 0.0, 0.0, 1.0),
            S::StandardAccelerate => Interpolator::cubic(0.3, 0.0, 1.0, 1.0),
            S::StandardDecelerate => Interpolator::cubic(0.0, 0.0, 0.0, 1.0),
            S::Legacy => Interpolator::cubic(0.4, 0.0, 0.2, 1.0),
            S::LegacyAccelerate => Interpolator::cubic(0.4, 0.0, 1.0, 1.0),
            S::LegacyDecelerate => Interpolator::cubic(0.0, 0.0, 0.2, 1.0),
            S::Linear => Interpolator::Linear,
            S::FastOutSlowIn => S::Legacy.interpolator(),
            S::FastOutLinearIn => S::LegacyAccelerate.interpolator(),
            S::LinearOutSlowIn => S::LegacyDecelerate.interpolator(),
            S::FastOutSlowInReverse => Interpolator::cubic(0.8, 0.0, 0.6, 1.0),
            S::SlowOutLinearIn => Interpolator::cubic(0.8, 0.0, 1.0, 1.0),
            S::AggressiveEase => Interpolator::cubic(0.2, 0.0, 0.0, 1.0),
            S::AggressiveEaseInOut => Interpolator::cubic(0.6, 0.0, 0.4, 1.0),
            S::DeceleratedEase => Interpolator::cubic(0.0, 0.0, 0.2, 1.0),
            S::AcceleratedEase => Interpolator::cubic(0.4, 0.0, 1.0, 1.0),
            S::AlphaIn => Interpolator::cubic(0.4, 0.0, 1.0, 1.0),
            S::AlphaOut => Interpolator::cubic(0.0, 0.0, 0.8, 1.0),
            S::Accelerate => Interpolator::accelerate(),
            S::Accelerate0_5 => Interpolator::Accelerate { factor: 0.5 },
            S::Accelerate0_75 => Interpolator::Accelerate { factor: 0.75 },
            S::Accelerate1_5 => Interpolator::Accelerate { factor: 1.5 },
            S::Accelerate2 => Interpolator::Accelerate { factor: 2.0 },
            S::AccelerateDecelerate => Interpolator::AccelerateDecelerate,
            S::Decelerate => Interpolator::decelerate(),
            S::Decelerate1_5 => Interpolator::Decelerate { factor: 1.5 },
            S::Decelerate1_7 => Interpolator::Decelerate { factor: 1.7 },
            S::Decelerate2 => Interpolator::Decelerate { factor: 2.0 },
            S::DecelerateQuint => Interpolator::Decelerate { factor: 2.5 },
            S::Decelerate3 => Interpolator::Decelerate { factor: 3.0 },
            S::Custom40_40 => Interpolator::cubic(0.4, 0.0, 0.6, 1.0),
            S::IconOvershot => Interpolator::cubic(0.4, 0.0, 0.2, 1.4),
            S::IconOvershotLess => Interpolator::cubic(0.4, 0.0, 0.2, 1.1),
            S::PanelCloseAccelerated => Interpolator::cubic(0.3, 0.0, 0.5, 1.0),
            S::Bounce => Interpolator::Bounce,
            S::ControlState => Interpolator::cubic(0.4, 0.0, 0.2, 1.0),
            S::TouchResponse => Interpolator::cubic(0.3, 0.0, 0.1, 1.0),
            S::TouchResponseReverse => Interpolator::cubic(0.9, 0.0, 0.7, 1.0),
            S::TouchResponseAccelDeaccel => {
                let accelerate_decelerate = S::AccelerateDecelerate.interpolator();
                let touch_response = S::TouchResponse.interpolator();
                Interpolator::custom(move |v| {
                    accelerate_decelerate.interpolate(touch_response.interpolate(v))
                })
            }
            S::ZoomIn => {
                let decelerate_3 = S::Decelerate3.interpolator();
                Interpolator::custom(move |v| {
                    decelerate_3.interpolate(1.0 - z_interpolate(1.0 - v))
                })
            }
            S::ZoomOut => Interpolator::custom(z_interpolate),
            S::Scroll => Interpolator::custom(|t| {
                let t = t - 1.0;
                t * t * t * t * t + 1.0
            }),
            S::ScrollCubic => Interpolator::custom(|t| {
                let t = t - 1.0;
                t * t * t + 1.0
            }),
            S::BackGesture => Interpolator::cubic(0.1, 0.1, 0.0, 1.0),
        }
    }

    /// Every constant, in the Java file's order.
    pub const ALL: [SystemUi; 54] = {
        use SystemUi as S;
        [
            S::Emphasized,
            S::EmphasizedComplement,
            S::EmphasizedAccelerate,
            S::EmphasizedDecelerate,
            S::ExaggeratedEase,
            S::Instant,
            S::FinalFrame,
            S::Overshoot0_75,
            S::Overshoot1_2,
            S::Overshoot1_7,
            S::Standard,
            S::StandardAccelerate,
            S::StandardDecelerate,
            S::Legacy,
            S::LegacyAccelerate,
            S::LegacyDecelerate,
            S::Linear,
            S::FastOutSlowIn,
            S::FastOutLinearIn,
            S::LinearOutSlowIn,
            S::FastOutSlowInReverse,
            S::SlowOutLinearIn,
            S::AggressiveEase,
            S::AggressiveEaseInOut,
            S::DeceleratedEase,
            S::AcceleratedEase,
            S::AlphaIn,
            S::AlphaOut,
            S::Accelerate,
            S::Accelerate0_5,
            S::Accelerate0_75,
            S::Accelerate1_5,
            S::Accelerate2,
            S::AccelerateDecelerate,
            S::Decelerate,
            S::Decelerate1_5,
            S::Decelerate1_7,
            S::Decelerate2,
            S::DecelerateQuint,
            S::Decelerate3,
            S::Custom40_40,
            S::IconOvershot,
            S::IconOvershotLess,
            S::PanelCloseAccelerated,
            S::Bounce,
            S::ControlState,
            S::TouchResponse,
            S::TouchResponseReverse,
            S::TouchResponseAccelDeaccel,
            S::ZoomIn,
            S::ZoomOut,
            S::Scroll,
            S::ScrollCubic,
            S::BackGesture,
        ]
    };
}

/// `createEmphasizedInterpolator()` ("the same as fast_out_extra_slow_in").
const EMPHASIZED_PATH: [PathSegment; 3] = [
    PathSegment::MoveTo(0.0, 0.0),
    PathSegment::CubicTo(0.05, 0.0, 0.133333, 0.06, 0.166666, 0.4),
    PathSegment::CubicTo(0.208333, 0.82, 0.25, 1.0, 1.0, 1.0),
];

/// `createEmphasizedComplement()`.
const EMPHASIZED_COMPLEMENT_PATH: [PathSegment; 3] = [
    PathSegment::MoveTo(0.0, 0.0),
    PathSegment::CubicTo(0.1217, 0.0462, 0.15, 0.4686, 0.1667, 0.66),
    PathSegment::CubicTo(0.1834, 0.8878, 0.1667, 1.0, 1.0, 1.0),
];

/// The static initialiser of `EXAGGERATED_EASE`.
const EXAGGERATED_EASE_PATH: [PathSegment; 3] = [
    PathSegment::MoveTo(0.0, 0.0),
    PathSegment::CubicTo(0.05, 0.0, 0.133333, 0.08, 0.166666, 0.4),
    PathSegment::CubicTo(0.225, 0.94, 0.5, 1.0, 1.0, 1.0),
];

/// `ZOOM_OUT`'s `FOCAL_LENGTH`.
const FOCAL_LENGTH: f32 = 0.35;

/// `ZOOM_OUT.zInterpolate`.
fn z_interpolate(input: f32) -> f32 {
    (1.0 - FOCAL_LENGTH / (FOCAL_LENGTH + input)) / (1.0 - FOCAL_LENGTH / (FOCAL_LENGTH + 1.0))
}

/// A `PathInterpolator` of one of the constant paths above (valid paths).
fn path(segments: &[PathSegment]) -> Interpolator {
    match PathInterpolator::from_path(segments) {
        Ok(path) => Interpolator::Path(Arc::new(path)),
        Err(error) => unreachable!("a SystemUI interpolator path is invalid: {error}"),
    }
}

impl From<SystemUi> for Interpolator {
    fn from(constant: SystemUi) -> Interpolator {
        constant.interpolator()
    }
}

/// `scrollInterpolatorForVelocity(velocity)` (velocity in px/ms).
pub fn scroll_interpolator_for_velocity(velocity: f32) -> Interpolator {
    if velocity.abs() > FAST_FLING_PX_MS {
        SystemUi::Scroll.interpolator()
    } else {
        SystemUi::ScrollCubic.interpolator()
    }
}

/// `overshootInterpolatorForVelocity(velocity)`: an overshoot with tension
/// `min(|velocity|, 3)`.
pub fn overshoot_interpolator_for_velocity(velocity: f32) -> Interpolator {
    Interpolator::Overshoot {
        tension: velocity.abs().min(3.0),
    }
}

/// `getOvershootInterpolation(progress, overshootAmount, overshootStart)`;
/// `None` where Java throws (either parameter 0).
pub fn get_overshoot_interpolation(
    progress: f32,
    overshoot_amount: f32,
    overshoot_start: f32,
) -> Option<f32> {
    if overshoot_amount == 0.0 || overshoot_start == 0.0 {
        return None;
    }
    // MathUtils.log is (float) Math.log.
    let b = (f64::from((overshoot_amount + 1.0) / overshoot_amount).ln() as f32) / overshoot_start;
    Some(0.0_f32.max((1.0 - f64::from(-b * progress).exp()) as f32 * (overshoot_amount + 1.0)))
}

/// `getOvershootInterpolation(progress)`: `max(0, 1 − e^(−4·progress))`.
pub fn get_overshoot_interpolation_default(progress: f32) -> f32 {
    0.0_f32.max((1.0 - f64::from(-4.0 * progress).exp()) as f32)
}

/// `clampToProgress(interpolator, lowerBound, upperBound)`; panics when
/// `upper_bound < lower_bound` (Java throws; a caller bug).
pub fn clamp_to_progress(
    interpolator: Interpolator,
    lower_bound: f32,
    upper_bound: f32,
) -> Interpolator {
    check_bounds(lower_bound, upper_bound);
    Interpolator::custom(move |t| {
        clamp_to_progress_value(&interpolator, t, lower_bound, upper_bound)
    })
}

/// `clampToProgress(interpolator, progress, lowerBound, upperBound)`;
/// panics when `upper_bound < lower_bound`.
pub fn clamp_to_progress_value(
    interpolator: &Interpolator,
    progress: f32,
    lower_bound: f32,
    upper_bound: f32,
) -> f32 {
    check_bounds(lower_bound, upper_bound);
    if progress == lower_bound && progress == upper_bound {
        return if progress == 0.0 { 0.0 } else { 1.0 };
    }
    if progress < lower_bound {
        return 0.0;
    }
    if progress > upper_bound {
        return 1.0;
    }
    interpolator.interpolate((progress - lower_bound) / (upper_bound - lower_bound))
}

/// The `IllegalArgumentException` of the `clampToProgress` overloads.
fn check_bounds(lower_bound: f32, upper_bound: f32) {
    assert!(
        upper_bound >= lower_bound || upper_bound.is_nan() || lower_bound.is_nan(),
        "upperBound ({upper_bound}) must be greater than lowerBound ({lower_bound})"
    );
}

/// `clampToProgress(progress, lowerBound, upperBound)` (linear).
pub fn clamp_progress(progress: f32, lower_bound: f32, upper_bound: f32) -> f32 {
    clamp_to_progress_value(&Interpolator::Linear, progress, lower_bound, upper_bound)
}

/// `mapRange(value, min, max)`.
fn map_range(value: f32, min: f32, max: f32) -> f32 {
    min + (value * (max - min))
}

/// `mapToProgress(interpolator, lowerBound, upperBound)`.
pub fn map_to_progress(
    interpolator: Interpolator,
    lower_bound: f32,
    upper_bound: f32,
) -> Interpolator {
    Interpolator::custom(move |t| map_range(interpolator.interpolate(t), lower_bound, upper_bound))
}

/// `reverse(interpolator)`: `1 − f(1 − t)`.
pub fn reverse(interpolator: Interpolator) -> Interpolator {
    Interpolator::custom(move |t| 1.0 - interpolator.interpolate(1.0 - t))
}
