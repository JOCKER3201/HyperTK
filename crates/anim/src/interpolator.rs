// Translated from AOSP android17-qpr2-release (Apache-2.0):
//   frameworks/base/core/java/android/view/animation/BaseInterpolator.java
//   frameworks/base/core/java/android/view/animation/LinearInterpolator.java
//   frameworks/base/core/java/android/view/animation/AccelerateInterpolator.java
//   frameworks/base/core/java/android/view/animation/DecelerateInterpolator.java
//   frameworks/base/core/java/android/view/animation/AccelerateDecelerateInterpolator.java
//   frameworks/base/core/java/android/view/animation/AnticipateInterpolator.java
//   frameworks/base/core/java/android/view/animation/OvershootInterpolator.java
//   frameworks/base/core/java/android/view/animation/AnticipateOvershootInterpolator.java
//   frameworks/base/core/java/android/view/animation/BounceInterpolator.java
//   frameworks/base/core/java/android/view/animation/CycleInterpolator.java
// See LICENSE (Apache-2.0) and NOTICE.
//
// PORT: the Java classes are variants of one `Interpolator` enum; XML
// attribute constructors and `createNativeInterpolator` are not ported.

//! Time interpolators (Android's `TimeInterpolator` and the interpolators of
//! `android.view.animation`).

use std::fmt;
use std::sync::Arc;

use crate::easing::Easing;
use crate::path::PathInterpolator;

/// Maps the elapsed fraction of an animation (0 to 1) to the fraction of
/// its value change (may leave 0..=1 to overshoot). Android's
/// `TimeInterpolator.getInterpolation`.
pub trait TimeInterpolator {
    /// The interpolated fraction for `input` in 0..=1.
    fn get_interpolation(&self, input: f32) -> f32;
}

/// An interpolator. Cheap to clone (`Arc` inside the shared variants);
/// `Send + Sync`.
///
/// The formulas of the Android variants are those of their Java classes
/// (`getInterpolation`), with the constructors' defaults as the
/// `Interpolator::accelerate()`-style constructors below.
#[derive(Clone, Default)]
pub enum Interpolator {
    /// `LinearInterpolator`: `t`. The default (QML's default easing; note
    /// that Android's `ValueAnimator` defaults to `AccelerateDecelerate`).
    #[default]
    Linear,
    /// `AccelerateInterpolator(factor)`: `t²` for factor 1, else
    /// `t^(2·factor)`.
    Accelerate {
        /// The factor (default 1).
        factor: f32,
    },
    /// `DecelerateInterpolator(factor)`: `1 − (1 − t)²` for factor 1, else
    /// `1 − (1 − t)^(2·factor)`.
    Decelerate {
        /// The factor (default 1).
        factor: f32,
    },
    /// `AccelerateDecelerateInterpolator`: `cos((t + 1)π)/2 + 0.5`.
    AccelerateDecelerate,
    /// `AnticipateInterpolator(tension)`: `t²((tension + 1)t − tension)`.
    Anticipate {
        /// The tension (default 2).
        tension: f32,
    },
    /// `OvershootInterpolator(tension)`:
    /// `(t − 1)²((tension + 1)(t − 1) + tension) + 1`.
    Overshoot {
        /// The tension (default 2).
        tension: f32,
    },
    /// `AnticipateOvershootInterpolator`: the piecewise anticipate and
    /// overshoot curve with `tension` = the Java class's `mTension`
    /// (= tension × extraTension; default 2 × 1.5 = 3).
    AnticipateOvershoot {
        /// `mTension` (default 3).
        tension: f32,
    },
    /// `BounceInterpolator`.
    Bounce,
    /// `CycleInterpolator(cycles)`: `sin(2π · cycles · t)`.
    Cycle {
        /// The number of cycles.
        cycles: f32,
    },
    /// A [`PathInterpolator`] (cubic or quadratic Bézier, SVG path data,
    /// QML Bézier spline).
    Path(Arc<PathInterpolator>),
    /// A QML easing curve.
    Easing(Easing),
    /// Any other function of the fraction.
    Custom(Arc<dyn TimeInterpolator + Send + Sync>),
}

impl Interpolator {
    /// The interpolated fraction (see [`TimeInterpolator`]).
    pub fn interpolate(&self, input: f32) -> f32 {
        match self {
            Interpolator::Linear => input,
            // AccelerateInterpolator: mDoubleFactor = 2 * mFactor (a double).
            Interpolator::Accelerate { factor } => {
                if *factor == 1.0 {
                    input * input
                } else {
                    f64::from(input).powf(f64::from(2.0 * *factor)) as f32
                }
            }
            Interpolator::Decelerate { factor } => {
                if *factor == 1.0 {
                    1.0 - (1.0 - input) * (1.0 - input)
                } else {
                    (1.0 - f64::from(1.0 - input).powf(f64::from(2.0 * *factor))) as f32
                }
            }
            // (float)(Math.cos((input + 1) * Math.PI) / 2.0f) + 0.5f
            Interpolator::AccelerateDecelerate => {
                ((f64::from(input + 1.0) * std::f64::consts::PI).cos() / 2.0) as f32 + 0.5
            }
            Interpolator::Anticipate { tension } => {
                input * input * ((tension + 1.0) * input - tension)
            }
            Interpolator::Overshoot { tension } => {
                let t = input - 1.0;
                t * t * ((tension + 1.0) * t + tension) + 1.0
            }
            Interpolator::AnticipateOvershoot { tension } => {
                if input < 0.5 {
                    0.5 * anticipate(input * 2.0, *tension)
                } else {
                    0.5 * (overshoot(input * 2.0 - 2.0, *tension) + 2.0)
                }
            }
            Interpolator::Bounce => {
                let t = input * 1.1226;
                if t < 0.3535 {
                    bounce(t)
                } else if t < 0.7408 {
                    bounce(t - 0.54719) + 0.7
                } else if t < 0.9644 {
                    bounce(t - 0.8526) + 0.9
                } else {
                    bounce(t - 1.0435) + 0.95
                }
            }
            // (float)(Math.sin(2 * mCycles * Math.PI * input))
            Interpolator::Cycle { cycles } => {
                (2.0 * f64::from(*cycles) * std::f64::consts::PI * f64::from(input)).sin() as f32
            }
            Interpolator::Path(path) => path.get_interpolation(input),
            Interpolator::Easing(easing) => easing.value(input),
            Interpolator::Custom(f) => f.get_interpolation(input),
        }
    }

    /// `AccelerateInterpolator()` (factor 1).
    pub fn accelerate() -> Interpolator {
        Interpolator::Accelerate { factor: 1.0 }
    }

    /// `DecelerateInterpolator()` (factor 1).
    pub fn decelerate() -> Interpolator {
        Interpolator::Decelerate { factor: 1.0 }
    }

    /// `AnticipateInterpolator()` (tension 2).
    pub fn anticipate() -> Interpolator {
        Interpolator::Anticipate { tension: 2.0 }
    }

    /// `OvershootInterpolator()` (tension 2).
    pub fn overshoot() -> Interpolator {
        Interpolator::Overshoot { tension: 2.0 }
    }

    /// `AnticipateOvershootInterpolator()` (tension 2 × extra tension 1.5).
    pub fn anticipate_overshoot() -> Interpolator {
        Interpolator::AnticipateOvershoot { tension: 3.0 }
    }

    /// `new PathInterpolator(x1, y1, x2, y2)`: a cubic Bézier from (0, 0)
    /// to (1, 1) (CSS `cubic-bezier`).
    pub fn cubic(x1: f32, y1: f32, x2: f32, y2: f32) -> Interpolator {
        Interpolator::Path(Arc::new(PathInterpolator::cubic(x1, y1, x2, y2)))
    }

    /// A closure as an interpolator.
    pub fn custom(f: impl Fn(f32) -> f32 + Send + Sync + 'static) -> Interpolator {
        struct FnInterpolator<F>(F);
        impl<F: Fn(f32) -> f32> TimeInterpolator for FnInterpolator<F> {
            fn get_interpolation(&self, input: f32) -> f32 {
                (self.0)(input)
            }
        }
        Interpolator::Custom(Arc::new(FnInterpolator(f)))
    }
}

/// `AnticipateOvershootInterpolator.a`.
fn anticipate(t: f32, s: f32) -> f32 {
    t * t * ((s + 1.0) * t - s)
}

/// `AnticipateOvershootInterpolator.o`.
fn overshoot(t: f32, s: f32) -> f32 {
    t * t * ((s + 1.0) * t + s)
}

/// `BounceInterpolator.bounce`.
fn bounce(t: f32) -> f32 {
    t * t * 8.0
}

impl TimeInterpolator for Interpolator {
    fn get_interpolation(&self, input: f32) -> f32 {
        self.interpolate(input)
    }
}

impl From<Easing> for Interpolator {
    fn from(easing: Easing) -> Interpolator {
        Interpolator::Easing(easing)
    }
}

impl From<PathInterpolator> for Interpolator {
    fn from(path: PathInterpolator) -> Interpolator {
        Interpolator::Path(Arc::new(path))
    }
}

impl fmt::Debug for Interpolator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Interpolator::Linear => f.write_str("Linear"),
            Interpolator::Accelerate { factor } => write!(f, "Accelerate({factor})"),
            Interpolator::Decelerate { factor } => write!(f, "Decelerate({factor})"),
            Interpolator::AccelerateDecelerate => f.write_str("AccelerateDecelerate"),
            Interpolator::Anticipate { tension } => write!(f, "Anticipate({tension})"),
            Interpolator::Overshoot { tension } => write!(f, "Overshoot({tension})"),
            Interpolator::AnticipateOvershoot { tension } => {
                write!(f, "AnticipateOvershoot({tension})")
            }
            Interpolator::Bounce => f.write_str("Bounce"),
            Interpolator::Cycle { cycles } => write!(f, "Cycle({cycles})"),
            Interpolator::Path(_) => f.write_str("Path"),
            Interpolator::Easing(easing) => write!(f, "{easing:?}"),
            Interpolator::Custom(_) => f.write_str("Custom"),
        }
    }
}
