// HyperTK, no upstream counterpart: tests of the QML easing curves.
//
// Expected values are Robert Penner's published easing equations, written
// here in their original (t, b, c, d) form with b = 0, c = 1, d = 1, and
// evaluated independently of the crate's reduction to In/Out/InOut/OutIn.

use std::f64::consts::PI;

use hypertk_anim::{Easing, Interpolator};

const FRACTIONS: [f64; 5] = [0.0, 0.25, 0.5, 0.75, 1.0];

fn assert_curve(easing: Easing, expected: impl Fn(f64) -> f64) {
    for t in FRACTIONS {
        let actual = f64::from(easing.value(t as f32));
        let want = expected(t);
        assert!(
            (actual - want).abs() <= 2e-6,
            "{easing:?} at {t}: got {actual}, expected {want}"
        );
    }
}

fn penner_out_bounce(mut t: f64) -> f64 {
    if t < 1.0 / 2.75 {
        7.5625 * t * t
    } else if t < 2.0 / 2.75 {
        t -= 1.5 / 2.75;
        7.5625 * t * t + 0.75
    } else if t < 2.5 / 2.75 {
        t -= 2.25 / 2.75;
        7.5625 * t * t + 0.9375
    } else {
        t -= 2.625 / 2.75;
        7.5625 * t * t + 0.984375
    }
}

#[test]
fn polynomial_curves() {
    assert_curve(Easing::Linear, |t| t);
    assert_curve(Easing::InQuad, |t| t * t);
    assert_curve(Easing::OutQuad, |t| -t * (t - 2.0));
    assert_curve(Easing::InOutQuad, |t| {
        let t = t * 2.0;
        if t < 1.0 {
            0.5 * t * t
        } else {
            let t = t - 1.0;
            -0.5 * (t * (t - 2.0) - 1.0)
        }
    });
    assert_curve(Easing::InCubic, |t| t * t * t);
    assert_curve(Easing::OutCubic, |t| {
        let t = t - 1.0;
        t * t * t + 1.0
    });
    assert_curve(Easing::InOutCubic, |t| {
        let t = t * 2.0;
        if t < 1.0 {
            0.5 * t * t * t
        } else {
            let t = t - 2.0;
            0.5 * (t * t * t + 2.0)
        }
    });
    assert_curve(Easing::InQuart, |t| t.powi(4));
    assert_curve(Easing::OutQuart, |t| {
        let t = t - 1.0;
        -(t.powi(4) - 1.0)
    });
    assert_curve(Easing::InOutQuart, |t| {
        let t = t * 2.0;
        if t < 1.0 {
            0.5 * t.powi(4)
        } else {
            let t = t - 2.0;
            -0.5 * (t.powi(4) - 2.0)
        }
    });
    assert_curve(Easing::InQuint, |t| t.powi(5));
    assert_curve(Easing::OutQuint, |t| {
        let t = t - 1.0;
        t.powi(5) + 1.0
    });
    assert_curve(Easing::InOutQuint, |t| {
        let t = t * 2.0;
        if t < 1.0 {
            0.5 * t.powi(5)
        } else {
            let t = t - 2.0;
            0.5 * (t.powi(5) + 2.0)
        }
    });
    assert_eq!(Easing::OutCubic.value(0.5), 0.875);
    assert_eq!(Easing::InOutQuad.value(0.25), 0.125);
}

#[test]
fn out_in_curves() {
    // OutIn: the Out curve on the first half, the In curve on the second.
    assert_curve(Easing::OutInQuad, |t| {
        if t < 0.5 {
            let u = 2.0 * t;
            -u * (u - 2.0) / 2.0
        } else {
            let u = 2.0 * t - 1.0;
            0.5 + u * u / 2.0
        }
    });
    assert_curve(Easing::OutInCubic, |t| {
        if t < 0.5 {
            let u = 2.0 * t - 1.0;
            (u * u * u + 1.0) / 2.0
        } else {
            let u = 2.0 * t - 1.0;
            0.5 + u * u * u / 2.0
        }
    });
    assert_curve(Easing::OutInSine, |t| {
        if t < 0.5 {
            (2.0 * t * PI / 2.0).sin() / 2.0
        } else {
            0.5 + (1.0 - ((2.0 * t - 1.0) * PI / 2.0).cos()) / 2.0
        }
    });
}

#[test]
fn sine_expo_circ() {
    assert_curve(Easing::InSine, |t| -(t * PI / 2.0).cos() + 1.0);
    assert_curve(Easing::OutSine, |t| (t * PI / 2.0).sin());
    assert_curve(Easing::InOutSine, |t| -0.5 * ((PI * t).cos() - 1.0));
    assert_eq!(Easing::InOutSine.value(0.5), 0.5);
    assert_curve(Easing::InExpo, |t| {
        if t == 0.0 {
            0.0
        } else {
            2.0_f64.powf(10.0 * (t - 1.0))
        }
    });
    assert_curve(Easing::OutExpo, |t| {
        if t == 1.0 {
            1.0
        } else {
            -(2.0_f64.powf(-10.0 * t)) + 1.0
        }
    });
    assert_curve(Easing::InOutExpo, |t| {
        if t == 0.0 {
            return 0.0;
        }
        if t == 1.0 {
            return 1.0;
        }
        let t = t * 2.0;
        if t < 1.0 {
            0.5 * 2.0_f64.powf(10.0 * (t - 1.0))
        } else {
            0.5 * (-(2.0_f64.powf(-10.0 * (t - 1.0))) + 2.0)
        }
    });
    assert_curve(Easing::InCirc, |t| -((1.0 - t * t).sqrt() - 1.0));
    assert_curve(Easing::OutCirc, |t| {
        let t = t - 1.0;
        (1.0 - t * t).sqrt()
    });
    assert_curve(Easing::InOutCirc, |t| {
        let t = t * 2.0;
        if t < 1.0 {
            -0.5 * ((1.0 - t * t).sqrt() - 1.0)
        } else {
            let t = t - 2.0;
            0.5 * ((1.0 - t * t).sqrt() + 1.0)
        }
    });
}

#[test]
fn back_curves() {
    let s = f64::from(Easing::DEFAULT_OVERSHOOT);
    assert_curve(
        Easing::InBack {
            overshoot: Easing::DEFAULT_OVERSHOOT,
        },
        |t| t * t * ((s + 1.0) * t - s),
    );
    assert_curve(Easing::OUT_BACK, |t| {
        let t = t - 1.0;
        t * t * ((s + 1.0) * t + s) + 1.0
    });
    assert_curve(
        Easing::InOutBack {
            overshoot: Easing::DEFAULT_OVERSHOOT,
        },
        |t| {
            let s = s * 1.525;
            let t = t * 2.0;
            if t < 1.0 {
                0.5 * (t * t * ((s + 1.0) * t - s))
            } else {
                let t = t - 2.0;
                0.5 * (t * t * ((s + 1.0) * t + s) + 2.0)
            }
        },
    );
    assert_curve(
        Easing::OutInBack {
            overshoot: Easing::DEFAULT_OVERSHOOT,
        },
        |t| {
            if t < 0.5 {
                let u = 2.0 * t - 1.0;
                (u * u * ((s + 1.0) * u + s) + 1.0) / 2.0
            } else {
                let u = 2.0 * t - 1.0;
                0.5 + u * u * ((s + 1.0) * u - s) / 2.0
            }
        },
    );
    let value = Easing::OUT_BACK.value(0.5);
    assert!((value - 1.087_697_5).abs() < 1e-6, "OutBack(0.5) = {value}");
    // The dock's overshoot.
    assert_curve(Easing::OutBack { overshoot: 2.2 }, |t| {
        let s = f64::from(2.2_f32);
        let t = t - 1.0;
        t * t * ((s + 1.0) * t + s) + 1.0
    });
}

#[test]
fn bounce_curves() {
    assert_curve(Easing::OUT_BOUNCE, penner_out_bounce);
    assert_curve(Easing::InBounce { amplitude: 1.0 }, |t| {
        1.0 - penner_out_bounce(1.0 - t)
    });
    assert_curve(Easing::InOutBounce { amplitude: 1.0 }, |t| {
        if t < 0.5 {
            (1.0 - penner_out_bounce(1.0 - 2.0 * t)) * 0.5
        } else {
            penner_out_bounce(t * 2.0 - 1.0) * 0.5 + 0.5
        }
    });
    assert_eq!(Easing::OUT_BOUNCE.value(0.5), 0.765625);
    // Amplitude 0.5 halves the depth of the second bounce below 1.
    let half = Easing::OutBounce { amplitude: 0.5 }.value(0.5);
    assert!((f64::from(half) - (1.0 - 0.5 * (1.0 - 0.765625))).abs() < 1e-6);
}

#[test]
fn elastic_curves() {
    // Penner with amplitude 1 (s = p/4) and period 0.3.
    let p = 0.3_f64;
    let s = p / 4.0;
    let ease_in = |t: f64| {
        if t == 0.0 || t == 1.0 {
            return t;
        }
        let t = t - 1.0;
        -(2.0_f64.powf(10.0 * t) * ((t - s) * (2.0 * PI) / p).sin())
    };
    let ease_out = |t: f64| {
        if t == 0.0 || t == 1.0 {
            return t;
        }
        2.0_f64.powf(-10.0 * t) * ((t - s) * (2.0 * PI) / p).sin() + 1.0
    };
    let (a, pp) = (1.0_f32, 0.3_f32);
    assert_curve(
        Easing::InElastic {
            amplitude: a,
            period: pp,
        },
        ease_in,
    );
    assert_curve(
        Easing::OutElastic {
            amplitude: a,
            period: pp,
        },
        ease_out,
    );
    assert_curve(
        Easing::InOutElastic {
            amplitude: a,
            period: pp,
        },
        |t| {
            if t < 0.5 {
                ease_in(2.0 * t) / 2.0
            } else {
                0.5 + ease_out(2.0 * t - 1.0) / 2.0
            }
        },
    );
    // An amplitude below 1 counts as 1 (Penner's rule).
    assert_curve(
        Easing::OutElastic {
            amplitude: 0.5,
            period: pp,
        },
        ease_out,
    );
    // An amplitude above 1 uses the phase p/(2π)·asin(1/a).
    let a2 = 2.0_f64;
    let s2 = p / (2.0 * PI) * (1.0 / a2).asin();
    assert_curve(
        Easing::OutElastic {
            amplitude: 2.0,
            period: pp,
        },
        |t| {
            if t == 0.0 || t == 1.0 {
                return t;
            }
            a2 * 2.0_f64.powf(-10.0 * t) * ((t - s2) * (2.0 * PI) / p).sin() + 1.0
        },
    );
}

#[test]
fn every_curve_maps_0_to_0_and_1_to_1() {
    let (a, p, s) = (
        Easing::DEFAULT_AMPLITUDE,
        Easing::DEFAULT_PERIOD,
        Easing::DEFAULT_OVERSHOOT,
    );
    let all = [
        Easing::Linear,
        Easing::InQuad,
        Easing::OutQuad,
        Easing::InOutQuad,
        Easing::OutInQuad,
        Easing::InCubic,
        Easing::OutCubic,
        Easing::InOutCubic,
        Easing::OutInCubic,
        Easing::InQuart,
        Easing::OutQuart,
        Easing::InOutQuart,
        Easing::OutInQuart,
        Easing::InQuint,
        Easing::OutQuint,
        Easing::InOutQuint,
        Easing::OutInQuint,
        Easing::InSine,
        Easing::OutSine,
        Easing::InOutSine,
        Easing::OutInSine,
        Easing::InExpo,
        Easing::OutExpo,
        Easing::InOutExpo,
        Easing::OutInExpo,
        Easing::InCirc,
        Easing::OutCirc,
        Easing::InOutCirc,
        Easing::OutInCirc,
        Easing::InElastic {
            amplitude: a,
            period: p,
        },
        Easing::OutElastic {
            amplitude: a,
            period: p,
        },
        Easing::InOutElastic {
            amplitude: a,
            period: p,
        },
        Easing::OutInElastic {
            amplitude: a,
            period: p,
        },
        Easing::InBack { overshoot: s },
        Easing::OutBack { overshoot: s },
        Easing::InOutBack { overshoot: s },
        Easing::OutInBack { overshoot: s },
        Easing::InBounce { amplitude: a },
        Easing::OutBounce { amplitude: a },
        Easing::InOutBounce { amplitude: a },
        Easing::OutInBounce { amplitude: a },
    ];
    for easing in all {
        assert!(
            easing.value(0.0).abs() < 1e-6,
            "{easing:?}(0) = {}",
            easing.value(0.0)
        );
        assert!(
            (easing.value(1.0) - 1.0).abs() < 1e-6,
            "{easing:?}(1) = {}",
            easing.value(1.0)
        );
        // Clamped outside 0..=1.
        assert_eq!(easing.value(-1.0), easing.value(0.0));
        assert_eq!(easing.value(2.0), easing.value(1.0));
        // As an interpolator.
        assert_eq!(
            Interpolator::from(easing).interpolate(0.3),
            easing.value(0.3)
        );
    }
}
