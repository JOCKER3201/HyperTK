//! HyperTK, no upstream counterpart: the QML easing curves.
//!
//! Written from Robert Penner's published easing equations (the formulas,
//! not any code) with the parameter defaults that Qt documents for
//! `QEasingCurve` (overshoot 1.70158, amplitude 1, period 0.3). Qt is LGPL:
//! nothing of its source is used. `Easing.BezierSpline` is not here: it is a
//! [`crate::PathInterpolator::from_qml_bezier_curve`].
//!
//! Every curve maps 0 to 0 and 1 to 1. `In` curves start slowly, `Out`
//! curves end slowly, `InOut` are `In` on the first half and `Out` on the
//! second (each scaled to half), `OutIn` the other way round. A family's
//! `Out` curve is `1 − In(1 − t)`, except Elastic's, which is Penner's
//! `easeOutElastic` (the same curve for amplitudes up to 1; above 1
//! Penner's phase makes the two differ).

use std::f64::consts::{FRAC_PI_2, TAU};

/// A QML easing curve (`easing.type`), with its parameters.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Easing {
    /// `t`.
    Linear,
    /// `t²`.
    InQuad,
    /// `1 − (1 − t)²`.
    OutQuad,
    /// `InQuad` then `OutQuad`.
    InOutQuad,
    /// `OutQuad` then `InQuad`.
    OutInQuad,
    /// `t³`.
    InCubic,
    /// `1 − (1 − t)³` (the shell's most used curve).
    OutCubic,
    /// `InCubic` then `OutCubic`.
    InOutCubic,
    /// `OutCubic` then `InCubic`.
    OutInCubic,
    /// `t⁴`.
    InQuart,
    /// `1 − (1 − t)⁴`.
    OutQuart,
    /// `InQuart` then `OutQuart`.
    InOutQuart,
    /// `OutQuart` then `InQuart`.
    OutInQuart,
    /// `t⁵`.
    InQuint,
    /// `1 − (1 − t)⁵`.
    OutQuint,
    /// `InQuint` then `OutQuint`.
    InOutQuint,
    /// `OutQuint` then `InQuint`.
    OutInQuint,
    /// `1 − cos(t·π/2)`.
    InSine,
    /// `sin(t·π/2)`.
    OutSine,
    /// `(1 − cos(t·π))/2`.
    InOutSine,
    /// `OutSine` then `InSine`.
    OutInSine,
    /// `2^(10(t − 1))`, 0 at 0.
    InExpo,
    /// `1 − 2^(−10t)`, 1 at 1.
    OutExpo,
    /// `InExpo` then `OutExpo`.
    InOutExpo,
    /// `OutExpo` then `InExpo`.
    OutInExpo,
    /// `1 − √(1 − t²)`.
    InCirc,
    /// `√(1 − (t − 1)²)`.
    OutCirc,
    /// `InCirc` then `OutCirc`.
    InOutCirc,
    /// `OutCirc` then `InCirc`.
    OutInCirc,
    /// Penner's elastic in.
    InElastic {
        /// Amplitude (Qt default 1).
        amplitude: f32,
        /// Period (Qt default 0.3).
        period: f32,
    },
    /// Penner's elastic out.
    OutElastic {
        /// Amplitude (Qt default 1).
        amplitude: f32,
        /// Period (Qt default 0.3).
        period: f32,
    },
    /// Elastic in then out.
    InOutElastic {
        /// Amplitude (Qt default 1).
        amplitude: f32,
        /// Period (Qt default 0.3; Penner's InOut uses period × 1.5 when
        /// none is given, Qt does not).
        period: f32,
    },
    /// Elastic out then in.
    OutInElastic {
        /// Amplitude (Qt default 1).
        amplitude: f32,
        /// Period (Qt default 0.3).
        period: f32,
    },
    /// `t²((s + 1)t − s)`.
    InBack {
        /// `s` (Qt default 1.70158).
        overshoot: f32,
    },
    /// `(t − 1)²((s + 1)(t − 1) + s) + 1`.
    OutBack {
        /// `s` (Qt default 1.70158; the dock uses 2.2).
        overshoot: f32,
    },
    /// Back in then out (Penner scales `s` by 1.525 for InOut).
    InOutBack {
        /// `s` (Qt default 1.70158).
        overshoot: f32,
    },
    /// Back out then in.
    OutInBack {
        /// `s` (Qt default 1.70158).
        overshoot: f32,
    },
    /// `1 − OutBounce(1 − t)`.
    InBounce {
        /// Amplitude (Qt default 1; 1 is Penner's curve).
        amplitude: f32,
    },
    /// Penner's bounce out (the 7.5625 parabola pieces at 1/2.75,
    /// 2/2.75, 2.5/2.75), with the bounces scaled by `amplitude`.
    OutBounce {
        /// Amplitude (Qt default 1).
        amplitude: f32,
    },
    /// Bounce in then out.
    InOutBounce {
        /// Amplitude (Qt default 1).
        amplitude: f32,
    },
    /// Bounce out then in.
    OutInBounce {
        /// Amplitude (Qt default 1).
        amplitude: f32,
    },
}

impl Easing {
    /// Qt's default overshoot of the `Back` curves.
    pub const DEFAULT_OVERSHOOT: f32 = 1.70158;
    /// Qt's default amplitude of the `Elastic` and `Bounce` curves.
    pub const DEFAULT_AMPLITUDE: f32 = 1.0;
    /// Qt's default period of the `Elastic` curves.
    pub const DEFAULT_PERIOD: f32 = 0.3;

    /// `Easing.OutBack` with the default overshoot.
    pub const OUT_BACK: Easing = Easing::OutBack {
        overshoot: Easing::DEFAULT_OVERSHOOT,
    };
    /// `Easing.OutBounce` with the default amplitude.
    pub const OUT_BOUNCE: Easing = Easing::OutBounce {
        amplitude: Easing::DEFAULT_AMPLITUDE,
    };

    /// The curve's value at `t` (clamped to 0..=1 first).
    pub fn value(self, t: f32) -> f32 {
        if t.is_nan() {
            return 0.0;
        }
        let t = t.clamp(0.0, 1.0);
        use Easing as E;
        use Family as F;
        let (family, shape) = match self {
            E::Linear => return t,
            E::InQuad => (F::Quad, Shape::In),
            E::OutQuad => (F::Quad, Shape::Out),
            E::InOutQuad => (F::Quad, Shape::InOut),
            E::OutInQuad => (F::Quad, Shape::OutIn),
            E::InCubic => (F::Cubic, Shape::In),
            E::OutCubic => (F::Cubic, Shape::Out),
            E::InOutCubic => (F::Cubic, Shape::InOut),
            E::OutInCubic => (F::Cubic, Shape::OutIn),
            E::InQuart => (F::Quart, Shape::In),
            E::OutQuart => (F::Quart, Shape::Out),
            E::InOutQuart => (F::Quart, Shape::InOut),
            E::OutInQuart => (F::Quart, Shape::OutIn),
            E::InQuint => (F::Quint, Shape::In),
            E::OutQuint => (F::Quint, Shape::Out),
            E::InOutQuint => (F::Quint, Shape::InOut),
            E::OutInQuint => (F::Quint, Shape::OutIn),
            E::InSine => (F::Sine, Shape::In),
            E::OutSine => (F::Sine, Shape::Out),
            E::InOutSine => (F::Sine, Shape::InOut),
            E::OutInSine => (F::Sine, Shape::OutIn),
            E::InExpo => (F::Expo, Shape::In),
            E::OutExpo => (F::Expo, Shape::Out),
            E::InOutExpo => (F::Expo, Shape::InOut),
            E::OutInExpo => (F::Expo, Shape::OutIn),
            E::InCirc => (F::Circ, Shape::In),
            E::OutCirc => (F::Circ, Shape::Out),
            E::InOutCirc => (F::Circ, Shape::InOut),
            E::OutInCirc => (F::Circ, Shape::OutIn),
            E::InElastic { amplitude, period } => (F::Elastic(amplitude, period), Shape::In),
            E::OutElastic { amplitude, period } => (F::Elastic(amplitude, period), Shape::Out),
            E::InOutElastic { amplitude, period } => (F::Elastic(amplitude, period), Shape::InOut),
            E::OutInElastic { amplitude, period } => (F::Elastic(amplitude, period), Shape::OutIn),
            E::InBack { overshoot } => (F::Back(overshoot), Shape::In),
            E::OutBack { overshoot } => (F::Back(overshoot), Shape::Out),
            // Penner's easeInOutBack scales the overshoot by 1.525.
            E::InOutBack { overshoot } => (F::Back(overshoot * 1.525), Shape::InOut),
            E::OutInBack { overshoot } => (F::Back(overshoot), Shape::OutIn),
            E::InBounce { amplitude } => (F::Bounce(amplitude), Shape::In),
            E::OutBounce { amplitude } => (F::Bounce(amplitude), Shape::Out),
            E::InOutBounce { amplitude } => (F::Bounce(amplitude), Shape::InOut),
            E::OutInBounce { amplitude } => (F::Bounce(amplitude), Shape::OutIn),
        };
        let t = f64::from(t);
        let value = match shape {
            Shape::In => family.ease_in(t),
            Shape::Out => family.ease_out(t),
            Shape::InOut => {
                if t < 0.5 {
                    family.ease_in(2.0 * t) / 2.0
                } else {
                    0.5 + family.ease_out(2.0 * t - 1.0) / 2.0
                }
            }
            Shape::OutIn => {
                if t < 0.5 {
                    family.ease_out(2.0 * t) / 2.0
                } else {
                    0.5 + family.ease_in(2.0 * t - 1.0) / 2.0
                }
            }
        };
        value as f32
    }
}

/// How a family's base curve is applied.
#[derive(Clone, Copy)]
enum Shape {
    In,
    Out,
    InOut,
    OutIn,
}

/// A curve family with its parameters.
#[derive(Clone, Copy)]
enum Family {
    Quad,
    Cubic,
    Quart,
    Quint,
    Sine,
    Expo,
    Circ,
    /// Amplitude, period.
    Elastic(f32, f32),
    /// Overshoot.
    Back(f32),
    /// Amplitude.
    Bounce(f32),
}

impl Family {
    /// The family's `In` curve on 0..=1.
    fn ease_in(self, t: f64) -> f64 {
        match self {
            Family::Quad => t * t,
            Family::Cubic => t * t * t,
            Family::Quart => t * t * t * t,
            Family::Quint => t * t * t * t * t,
            Family::Sine => 1.0 - (t * FRAC_PI_2).cos(),
            Family::Expo => {
                if t == 0.0 {
                    0.0
                } else {
                    2.0_f64.powf(10.0 * (t - 1.0))
                }
            }
            Family::Circ => 1.0 - (1.0 - t * t).max(0.0).sqrt(),
            Family::Elastic(amplitude, period) => {
                if t == 0.0 {
                    return 0.0;
                }
                if t == 1.0 {
                    return 1.0;
                }
                let (a, p, s) = elastic_parameters(amplitude, period);
                let t = t - 1.0;
                -(a * 2.0_f64.powf(10.0 * t) * ((t - s) * TAU / p).sin())
            }
            Family::Back(overshoot) => {
                let s = f64::from(overshoot);
                t * t * ((s + 1.0) * t - s)
            }
            Family::Bounce(amplitude) => 1.0 - out_bounce(1.0 - t, f64::from(amplitude)),
        }
    }

    /// The family's `Out` curve on 0..=1: `1 − In(1 − t)`, except Elastic,
    /// which is Penner's `easeOutElastic` (the same curve for amplitudes up
    /// to 1; for larger ones Penner's phase makes the two differ).
    fn ease_out(self, t: f64) -> f64 {
        match self {
            Family::Elastic(amplitude, period) => {
                if t == 0.0 {
                    return 0.0;
                }
                if t == 1.0 {
                    return 1.0;
                }
                let (a, p, s) = elastic_parameters(amplitude, period);
                a * 2.0_f64.powf(-10.0 * t) * ((t - s) * TAU / p).sin() + 1.0
            }
            Family::Bounce(amplitude) => out_bounce(t, f64::from(amplitude)),
            Family::Expo if t == 1.0 => 1.0,
            _ => 1.0 - self.ease_in(1.0 - t),
        }
    }
}

/// Penner's elastic parameters (a, p, s): an amplitude below 1 becomes 1
/// with the phase `p/4`, else the phase is `p/(2π)·asin(1/a)`. A period of 0
/// or less falls back to Qt's default 0.3.
fn elastic_parameters(amplitude: f32, period: f32) -> (f64, f64, f64) {
    let p = if period > 0.0 {
        f64::from(period)
    } else {
        f64::from(Easing::DEFAULT_PERIOD)
    };
    let a = f64::from(amplitude);
    if a < 1.0 {
        (1.0, p, p / 4.0)
    } else {
        (a, p, p / TAU * (1.0 / a).asin())
    }
}

/// Penner's `easeOutBounce`, the bounces after the first fall scaled by
/// `amplitude` (their depth below 1 times the amplitude).
fn out_bounce(t: f64, amplitude: f64) -> f64 {
    if t >= 1.0 {
        return 1.0;
    }
    if t < 1.0 / 2.75 {
        7.5625 * t * t
    } else if t < 2.0 / 2.75 {
        let t = t - 1.5 / 2.75;
        1.0 - amplitude * (1.0 - (7.5625 * t * t + 0.75))
    } else if t < 2.5 / 2.75 {
        let t = t - 2.25 / 2.75;
        1.0 - amplitude * (1.0 - (7.5625 * t * t + 0.9375))
    } else {
        let t = t - 2.625 / 2.75;
        1.0 - amplitude * (1.0 - (7.5625 * t * t + 0.984375))
    }
}
