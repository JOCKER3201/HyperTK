// HyperTK, no upstream counterpart: tests of the Android interpolators,
// `PathInterpolator`, SystemUI's `Interpolators` and the Material 3 tokens.
//
// Expected values are the Java formulas of AOSP android17-qpr2-release
// (`android/view/animation/*Interpolator.java`,
// `animationlib/.../Interpolators.java`) evaluated here independently, and
// cubic Béziers solved exactly by Newton–Raphson with a bisection fallback.

use std::f64::consts::PI;

use hypertk_anim::material::{self, EasingToken};
use hypertk_anim::path::{self, PathError, PathInterpolator, PathSegment};
use hypertk_anim::systemui::{self, SystemUi};
use hypertk_anim::{Interpolator, TimeInterpolator};

const FRACTIONS: [f32; 5] = [0.0, 0.25, 0.5, 0.75, 1.0];

fn assert_close(actual: f32, expected: f64, tolerance: f64, what: &str) {
    let difference = (f64::from(actual) - expected).abs();
    assert!(
        difference <= tolerance,
        "{what}: got {actual}, expected {expected} (difference {difference} > {tolerance})"
    );
}

/// The y of the cubic Bézier (0, 0), (x1, y1), (x2, y2), (1, 1) at x:
/// x(t) = x solved by Newton–Raphson, falling back to bisection.
fn cubic_bezier(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    let bx =
        |t: f64| 3.0 * (1.0 - t) * (1.0 - t) * t * x1 + 3.0 * (1.0 - t) * t * t * x2 + t * t * t;
    let dbx = |t: f64| {
        3.0 * (1.0 - t) * (1.0 - t) * x1
            + 6.0 * (1.0 - t) * t * (x2 - x1)
            + 3.0 * t * t * (1.0 - x2)
    };
    let by =
        |t: f64| 3.0 * (1.0 - t) * (1.0 - t) * t * y1 + 3.0 * (1.0 - t) * t * t * y2 + t * t * t;
    let mut t = x;
    let mut solved = false;
    for _ in 0..50 {
        let error = bx(t) - x;
        if error.abs() < 1e-12 {
            solved = true;
            break;
        }
        let slope = dbx(t);
        if slope.abs() < 1e-9 {
            break;
        }
        t -= error / slope;
        if !(0.0..=1.0).contains(&t) {
            break;
        }
    }
    if !solved {
        let (mut low, mut high) = (0.0, 1.0);
        for _ in 0..200 {
            t = (low + high) / 2.0;
            if bx(t) < x {
                low = t;
            } else {
                high = t;
            }
        }
    }
    by(t)
}

/// The distance of `p` from a curve given as a function of its parameter
/// on 0..=1: dense sampling, then a ternary search around the nearest
/// sample.
fn distance_to_curve(curve: impl Fn(f64) -> (f64, f64), p: (f64, f64)) -> f64 {
    let distance = |t: f64| {
        let (x, y) = curve(t);
        (x - p.0).hypot(y - p.1)
    };
    const SAMPLES: usize = 4000;
    let best = (0..=SAMPLES)
        .min_by(|&a, &b| {
            distance(a as f64 / SAMPLES as f64).total_cmp(&distance(b as f64 / SAMPLES as f64))
        })
        .unwrap_or(0);
    let mut low = (best.saturating_sub(1)) as f64 / SAMPLES as f64;
    let mut high = ((best + 1).min(SAMPLES)) as f64 / SAMPLES as f64;
    for _ in 0..100 {
        let a = low + (high - low) / 3.0;
        let b = high - (high - low) / 3.0;
        if distance(a) < distance(b) {
            high = b;
        } else {
            low = a;
        }
    }
    distance((low + high) / 2.0)
}

/// The cubic Bézier (0, 0), (x1, y1), (x2, y2), (1, 1) at parameter t.
fn cubic_point(x1: f64, y1: f64, x2: f64, y2: f64) -> impl Fn(f64) -> (f64, f64) + Copy {
    move |t| {
        let b = |c1: f64, c2: f64| {
            3.0 * (1.0 - t) * (1.0 - t) * t * c1 + 3.0 * (1.0 - t) * t * t * c2 + t * t * t
        };
        (b(x1, x2), b(y1, y2))
    }
}

/// Asserts that the interpolator's points (x, f(x)) at 101 inputs lie
/// within PRECISION of the curve (PathInterpolator's polyline is within
/// PRECISION of the curve; the vertical difference is larger where the
/// curve is steep).
fn assert_on_curve(
    interpolator: &PathInterpolator,
    curve: impl Fn(f64) -> (f64, f64) + Copy,
    tolerance: f64,
    what: &str,
) {
    for i in 0..=100 {
        let x = f64::from(i) / 100.0;
        let y = f64::from(interpolator.get_interpolation(x as f32));
        let distance = distance_to_curve(curve, (x, y));
        assert!(
            distance <= tolerance,
            "{what} at {x}: ({x}, {y}) is {distance} from the curve"
        );
    }
}

// --- android.view.animation ---

#[test]
fn linear_is_identity_and_default() {
    let linear = Interpolator::default();
    for t in [-0.5_f32, 0.0, 0.3, 1.0, 1.7] {
        assert_eq!(linear.interpolate(t), t);
    }
}

#[test]
fn accelerate_matches_java() {
    for t in FRACTIONS {
        let x = f64::from(t);
        assert_close(
            Interpolator::accelerate().interpolate(t),
            x * x,
            1e-7,
            "Accelerate(1)",
        );
        assert_close(
            Interpolator::Accelerate { factor: 1.5 }.interpolate(t),
            x.powf(3.0),
            1e-6,
            "Accelerate(1.5)",
        );
    }
    assert_eq!(Interpolator::accelerate().interpolate(0.5), 0.25);
}

#[test]
fn decelerate_matches_java() {
    for t in FRACTIONS {
        let x = f64::from(t);
        assert_close(
            Interpolator::decelerate().interpolate(t),
            1.0 - (1.0 - x) * (1.0 - x),
            1e-7,
            "Decelerate(1)",
        );
        assert_close(
            Interpolator::Decelerate { factor: 2.5 }.interpolate(t),
            1.0 - (1.0 - x).powf(5.0),
            1e-6,
            "Decelerate(2.5)",
        );
    }
    assert_eq!(Interpolator::decelerate().interpolate(0.5), 0.75);
}

#[test]
fn accelerate_decelerate_matches_java() {
    for t in FRACTIONS {
        let x = f64::from(t);
        assert_close(
            Interpolator::AccelerateDecelerate.interpolate(t),
            ((x + 1.0) * PI).cos() / 2.0 + 0.5,
            1e-7,
            "AccelerateDecelerate",
        );
    }
    assert_eq!(Interpolator::AccelerateDecelerate.interpolate(0.5), 0.5);
}

#[test]
fn anticipate_and_overshoot_match_java() {
    for t in FRACTIONS {
        let x = f64::from(t);
        assert_close(
            Interpolator::anticipate().interpolate(t),
            x * x * (3.0 * x - 2.0),
            1e-6,
            "Anticipate(2)",
        );
        let u = x - 1.0;
        assert_close(
            Interpolator::overshoot().interpolate(t),
            u * u * (3.0 * u + 2.0) + 1.0,
            1e-6,
            "Overshoot(2)",
        );
    }
    assert_eq!(Interpolator::overshoot().interpolate(0.5), 1.125);
    assert_eq!(Interpolator::anticipate().interpolate(0.5), -0.125);
}

#[test]
fn anticipate_overshoot_matches_java() {
    // f(t) = 0.5 a(2t, 3) for t < 0.5, else 0.5 (o(2t − 2, 3) + 2).
    let a = |t: f64, s: f64| t * t * ((s + 1.0) * t - s);
    let o = |t: f64, s: f64| t * t * ((s + 1.0) * t + s);
    for t in FRACTIONS {
        let x = f64::from(t);
        let expected = if x < 0.5 {
            0.5 * a(2.0 * x, 3.0)
        } else {
            0.5 * (o(2.0 * x - 2.0, 3.0) + 2.0)
        };
        assert_close(
            Interpolator::anticipate_overshoot().interpolate(t),
            expected,
            1e-6,
            "AnticipateOvershoot",
        );
    }
    assert_eq!(Interpolator::anticipate_overshoot().interpolate(0.0), 0.0);
    assert_eq!(Interpolator::anticipate_overshoot().interpolate(1.0), 1.0);
}

/// `BounceInterpolator`'s pieces in f64.
fn bounce_expected(t: f64) -> f64 {
    let b = |t: f64| t * t * 8.0;
    let t = t * 1.1226;
    if t < 0.3535 {
        b(t)
    } else if t < 0.7408 {
        b(t - 0.54719) + 0.7
    } else if t < 0.9644 {
        b(t - 0.8526) + 0.9
    } else {
        b(t - 1.0435) + 0.95
    }
}

#[test]
fn bounce_matches_java_at_its_piece_boundaries() {
    for t in FRACTIONS {
        assert_close(
            Interpolator::Bounce.interpolate(t),
            bounce_expected(f64::from(t)),
            1e-5,
            "Bounce",
        );
    }
    // Just below and above each boundary of the scaled input.
    for boundary in [0.3535_f64, 0.7408, 0.9644] {
        for offset in [-1e-3, 1e-3] {
            let t = boundary / 1.1226 + offset;
            assert_close(
                Interpolator::Bounce.interpolate(t as f32),
                bounce_expected(t),
                1e-4,
                "Bounce near a boundary",
            );
        }
    }
    // The pieces meet the next one's start closely (Java's constants).
    assert_close(Interpolator::Bounce.interpolate(0.0), 0.0, 0.0, "Bounce(0)");
    assert_close(
        Interpolator::Bounce.interpolate(1.0),
        1.0,
        1e-3,
        "Bounce(1)",
    );
}

#[test]
fn cycle_matches_java() {
    let cycle = Interpolator::Cycle { cycles: 1.0 };
    assert_close(cycle.interpolate(0.25), 1.0, 1e-7, "Cycle(1)(0.25)");
    for t in FRACTIONS {
        assert_close(
            Interpolator::Cycle { cycles: 2.0 }.interpolate(t),
            (4.0 * PI * f64::from(t)).sin(),
            1e-6,
            "Cycle(2)",
        );
    }
}

#[test]
fn inputs_outside_the_unit_range_pass_through() {
    // Android does not clamp: Overshoot's formula at 1.2.
    let u = 0.2_f64;
    assert_close(
        Interpolator::overshoot().interpolate(1.2),
        u * u * (3.0 * u + 2.0) + 1.0,
        1e-6,
        "Overshoot(1.2)",
    );
    assert_close(
        Interpolator::accelerate().interpolate(-0.5),
        0.25,
        1e-7,
        "Accelerate(-0.5)",
    );
    // Paths and easing curves clamp.
    assert_eq!(
        Interpolator::cubic(0.2, 0.0, 0.0, 1.0).interpolate(1.5),
        1.0
    );
    assert_eq!(
        Interpolator::cubic(0.2, 0.0, 0.0, 1.0).interpolate(-0.5),
        0.0
    );
}

#[test]
fn custom_and_trait_object() {
    let custom = Interpolator::custom(|t| t * 0.5);
    assert_eq!(custom.interpolate(0.5), 0.25);
    let as_trait: &dyn TimeInterpolator = &custom;
    assert_eq!(as_trait.get_interpolation(1.0), 0.5);
}

#[test]
fn interpolators_are_send_and_sync() {
    fn check<T: Send + Sync>() {}
    check::<Interpolator>();
    check::<PathInterpolator>();
}

// --- PathInterpolator ---

#[test]
fn standard_cubic_is_within_precision_of_the_exact_bezier() {
    let standard = PathInterpolator::cubic(0.2, 0.0, 0.0, 1.0);
    assert_on_curve(
        &standard,
        cubic_point(0.2, 0.0, 0.0, 1.0),
        0.002 + 1e-6,
        "STANDARD",
    );
    // Where the curve is flat enough the vertical difference is within
    // PRECISION too (the slope of STANDARD stays below 1 from x = 0.25 on).
    for i in 25..=100 {
        let x = f64::from(i) / 100.0;
        assert_close(
            standard.get_interpolation(x as f32),
            cubic_bezier(0.2, 0.0, 0.0, 1.0, x),
            0.002 * 2.0_f64.sqrt(),
            &format!("STANDARD at {x}"),
        );
    }
}

#[test]
fn every_cubic_of_interpolators_java_is_within_precision() {
    let curves: [(f64, f64, f64, f64); 6] = [
        (0.3, 0.0, 0.8, 0.15),
        (0.05, 0.7, 0.1, 1.0),
        (0.4, 0.0, 0.2, 1.0),
        (0.0, 0.0, 0.2, 1.0),
        (0.4, 0.0, 0.2, 1.4),
        (0.1, 0.1, 0.0, 1.0),
    ];
    for (x1, y1, x2, y2) in curves {
        let path = PathInterpolator::cubic(x1 as f32, y1 as f32, x2 as f32, y2 as f32);
        assert_on_curve(
            &path,
            cubic_point(x1, y1, x2, y2),
            0.002 + 1e-6,
            &format!("cubic({x1}, {y1}, {x2}, {y2})"),
        );
    }
}

#[test]
fn quad_is_within_precision_of_the_exact_curve() {
    // x(t) = 2t(1 − t)cx + t², solved for t with the quadratic formula.
    let (cx, cy) = (0.8_f64, 0.1_f64);
    let quad = PathInterpolator::quad(cx as f32, cy as f32);
    let curve = move |t: f64| {
        (
            2.0 * t * (1.0 - t) * cx + t * t,
            2.0 * t * (1.0 - t) * cy + t * t,
        )
    };
    assert_on_curve(&quad, curve, 0.002 + 1e-6, "quad");
    // The exact y at x (quadratic formula) agrees within PRECISION over
    // the part where the slope stays below 1.
    for i in 0..=60 {
        let x = f64::from(i) / 100.0;
        let a = 1.0 - 2.0 * cx;
        let b = 2.0 * cx;
        let t = if a.abs() < 1e-12 {
            x / b
        } else {
            (-b + (b * b + 4.0 * a * x).sqrt()) / (2.0 * a)
        };
        let expected = 2.0 * t * (1.0 - t) * cy + t * t;
        assert_close(
            quad.get_interpolation(x as f32),
            expected,
            0.002 * 2.0_f64.sqrt(),
            &format!("quad at {x}"),
        );
    }
}

#[test]
fn flattened_points_lie_on_the_curve_and_the_curve_near_the_polyline() {
    let path = [
        PathSegment::MoveTo(0.0, 0.0),
        PathSegment::CubicTo(0.2, 0.0, 0.0, 1.0, 1.0, 1.0),
    ];
    let points = path::flatten(&path, path::PRECISION);
    assert_eq!(points.first(), Some(&(0.0, 0.0)));
    assert_eq!(points.last(), Some(&(1.0, 1.0)));
    let curve = |t: f64| {
        let x = 3.0 * (1.0 - t) * (1.0 - t) * t * 0.2 + t * t * t;
        let y = 3.0 * (1.0 - t) * t * t + t * t * t;
        (x, y)
    };
    let distance_to_polyline = |p: (f64, f64)| {
        points
            .windows(2)
            .map(|w| {
                let a = (f64::from(w[0].0), f64::from(w[0].1));
                let b = (f64::from(w[1].0), f64::from(w[1].1));
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let len = dx * dx + dy * dy;
                let s = if len == 0.0 {
                    0.0
                } else {
                    (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len).clamp(0.0, 1.0)
                };
                (p.0 - a.0 - s * dx).hypot(p.1 - a.1 - s * dy)
            })
            .fold(f64::INFINITY, f64::min)
    };
    for i in 0..=1000 {
        let p = curve(f64::from(i) / 1000.0);
        assert!(
            distance_to_polyline(p) <= f64::from(path::PRECISION) + 1e-6,
            "curve point {p:?} is farther than PRECISION from the polyline"
        );
    }
}

#[test]
fn emphasized_from_svg_equals_the_two_segment_path() {
    let from_svg = PathInterpolator::from_svg_path_data(
        "M 0,0 C 0.05, 0, 0.133333, 0.06, 0.166666, 0.4 C 0.208333, 0.82, 0.25, 1, 1, 1",
    )
    .unwrap();
    let from_path = PathInterpolator::from_path(&[
        PathSegment::MoveTo(0.0, 0.0),
        PathSegment::CubicTo(0.05, 0.0, 0.133333, 0.06, 0.166666, 0.4),
        PathSegment::CubicTo(0.208333, 0.82, 0.25, 1.0, 1.0, 1.0),
    ])
    .unwrap();
    let a: Vec<_> = from_svg.points().collect();
    let b: Vec<_> = from_path.points().collect();
    assert_eq!(a.len(), b.len());
    for (p, q) in a.iter().zip(&b) {
        assert!((p.0 - q.0).abs() <= 1e-6 && (p.1 - q.1).abs() <= 1e-6);
    }
    for i in 0..=100 {
        let t = i as f32 / 100.0;
        assert!((from_svg.get_interpolation(t) - from_path.get_interpolation(t)).abs() <= 1e-6);
    }
}

#[test]
fn svg_relative_commands_and_shorthands_resolve() {
    let segments = path::parse_svg_path_data("m0 0 l.5.25 h.25 v.25 L1 1 z").unwrap();
    assert_eq!(
        segments,
        vec![
            PathSegment::MoveTo(0.0, 0.0),
            PathSegment::LineTo(0.5, 0.25),
            PathSegment::LineTo(0.75, 0.25),
            PathSegment::LineTo(0.75, 0.5),
            PathSegment::LineTo(1.0, 1.0),
            PathSegment::Close,
        ]
    );
    // S reflects the previous second control point, T the previous control.
    let segments = path::parse_svg_path_data("M0,0 C0.1,0 0.2,0.3 0.5,0.5 S0.9,1 1,1").unwrap();
    assert_eq!(
        segments[2],
        PathSegment::CubicTo(0.8, 0.7, 0.9, 1.0, 1.0, 1.0)
    );
    let segments = path::parse_svg_path_data("M0 0 Q0.25 0 0.5 0.5 T1 1").unwrap();
    assert_eq!(segments[2], PathSegment::QuadTo(0.75, 1.0, 1.0, 1.0));
    // Implicit line-tos after a move; exponents; signs as separators.
    let segments = path::parse_svg_path_data("M0,0 0.5,0.5 1e0-0").unwrap();
    assert_eq!(
        segments,
        vec![
            PathSegment::MoveTo(0.0, 0.0),
            PathSegment::LineTo(0.5, 0.5),
            PathSegment::LineTo(1.0, 0.0),
        ]
    );
}

#[test]
fn svg_arc_follows_the_circle() {
    // A quarter circle of radius 1 around (0, 1): y = 1 − √(1 − x²).
    let arc = PathInterpolator::from_svg_path_data("M0,0 A1,1 0 0,1 1,1").unwrap();
    for i in 0..=100 {
        let x = f64::from(i) / 100.0;
        // Near x = 1 the circle is vertical: compare by distance instead.
        let y = f64::from(arc.get_interpolation(x as f32));
        let distance = ((x * x + (y - 1.0) * (y - 1.0)).sqrt() - 1.0).abs();
        assert!(
            distance <= 0.003,
            "arc at {x}: ({x}, {y}) is {distance} off the circle"
        );
    }
    // Compact flags without separators.
    assert_eq!(
        path::parse_svg_path_data("M0,0 A1,1 0 011,1").unwrap(),
        path::parse_svg_path_data("M0,0 A1,1 0 0,1 1,1").unwrap()
    );
}

#[test]
fn path_errors_as_init_path_throws() {
    let ends_elsewhere = [PathSegment::MoveTo(0.0, 0.0), PathSegment::LineTo(1.0, 0.5)];
    assert_eq!(
        PathInterpolator::from_path(&ends_elsewhere),
        Err(PathError::Endpoints)
    );
    let starts_elsewhere = [PathSegment::MoveTo(0.1, 0.0), PathSegment::LineTo(1.0, 1.0)];
    assert_eq!(
        PathInterpolator::from_path(&starts_elsewhere),
        Err(PathError::Endpoints)
    );

    let loops_back = [
        PathSegment::MoveTo(0.0, 0.0),
        PathSegment::LineTo(0.5, 0.5),
        PathSegment::LineTo(0.3, 0.6),
        PathSegment::LineTo(1.0, 1.0),
    ];
    assert_eq!(
        PathInterpolator::from_path(&loops_back),
        Err(PathError::LoopsBack)
    );

    let jumps = [
        PathSegment::MoveTo(0.0, 0.0),
        PathSegment::LineTo(0.5, 0.5),
        PathSegment::MoveTo(0.6, 0.5),
        PathSegment::LineTo(1.0, 1.0),
    ];
    assert_eq!(
        PathInterpolator::from_path(&jumps),
        Err(PathError::Discontinuous)
    );
    assert_eq!(PathInterpolator::from_path(&[]), Err(PathError::Endpoints));
}

#[test]
fn qml_bezier_curve_equals_the_cubic() {
    let qml = PathInterpolator::from_qml_bezier_curve(&[0.05, 0.7, 0.1, 1.0, 1.0, 1.0]).unwrap();
    assert_eq!(qml, PathInterpolator::cubic(0.05, 0.7, 0.1, 1.0));
    // Two segments.
    let two = PathInterpolator::from_qml_bezier_curve(&[
        0.05, 0.0, 0.133333, 0.06, 0.166666, 0.4, 0.208333, 0.82, 0.25, 1.0, 1.0, 1.0,
    ])
    .unwrap();
    assert_eq!(
        two,
        PathInterpolator::from_svg_path_data(
            "M 0,0 C 0.05, 0, 0.133333, 0.06, 0.166666, 0.4 C 0.208333, 0.82, 0.25, 1, 1, 1"
        )
        .unwrap()
    );
}

#[test]
fn malformed_input_is_an_error() {
    for data in [
        "",
        "   ",
        "L 1 1",
        "M 0",
        "M 0,0 X 1 1",
        "M 0 0 C 1",
        "M 0 0 L 1,",
        "M 0 0 A 1 1 0 2 1 1 1",
        "M . 0",
    ] {
        assert!(
            matches!(path::parse_svg_path_data(data), Err(PathError::Parse(_))),
            "{data:?} parsed"
        );
    }
    assert!(matches!(
        PathInterpolator::from_qml_bezier_curve(&[1.0, 2.0, 3.0]),
        Err(PathError::Parse(_))
    ));
    assert!(matches!(
        PathInterpolator::from_qml_bezier_curve(&[]),
        Err(PathError::Parse(_))
    ));
    assert!(matches!(
        PathInterpolator::from_qml_bezier_curve(&[0.5, 0.5, 0.5, 0.5, 0.5, f32::NAN]),
        Err(PathError::Parse(_))
    ));
    // Not ending at (1, 1).
    assert_eq!(
        PathInterpolator::from_qml_bezier_curve(&[0.1, 0.1, 0.2, 0.2, 0.5, 0.5]),
        Err(PathError::Endpoints)
    );
}

// --- SystemUI ---

#[test]
fn every_systemui_constant_is_constructible() {
    assert_eq!(SystemUi::ALL.len(), 54);
    for constant in SystemUi::ALL {
        let interpolator = constant.interpolator();
        for t in FRACTIONS {
            assert!(
                interpolator.interpolate(t).is_finite(),
                "{constant:?} at {t}"
            );
        }
        let end = interpolator.interpolate(1.0);
        assert!((end - 1.0).abs() < 1e-3, "{constant:?}(1) = {end}");
    }
}

#[test]
fn systemui_lambdas_match_java() {
    let instant = SystemUi::Instant.interpolator();
    let final_frame = SystemUi::FinalFrame.interpolator();
    for t in [0.0_f32, 0.5, 0.999] {
        assert_eq!(instant.interpolate(t), 1.0);
        assert_eq!(final_frame.interpolate(t), 0.0);
    }
    assert_eq!(final_frame.interpolate(1.0), 1.0);

    let scroll = SystemUi::Scroll.interpolator();
    let scroll_cubic = SystemUi::ScrollCubic.interpolator();
    for t in FRACTIONS {
        let u = f64::from(t) - 1.0;
        assert_close(scroll.interpolate(t), u.powi(5) + 1.0, 1e-6, "SCROLL");
        assert_close(
            scroll_cubic.interpolate(t),
            u.powi(3) + 1.0,
            1e-6,
            "SCROLL_CUBIC",
        );
    }

    // ZOOM_OUT: (1 − f/(f + t)) / (1 − f/(f + 1)), f = 0.35;
    // ZOOM_IN(v) = DECELERATE_3(1 − ZOOM_OUT(1 − v)), DECELERATE_3(x) = 1 − (1 − x)⁶.
    let z = |t: f64| (1.0 - 0.35 / (0.35 + t)) / (1.0 - 0.35 / 1.35);
    let zoom_out = SystemUi::ZoomOut.interpolator();
    let zoom_in = SystemUi::ZoomIn.interpolator();
    for t in FRACTIONS {
        let v = f64::from(t);
        assert_close(zoom_out.interpolate(t), z(v), 1e-6, "ZOOM_OUT");
        let x = 1.0 - z(1.0 - v);
        assert_close(
            zoom_in.interpolate(t),
            1.0 - (1.0 - x).powi(6),
            1e-5,
            "ZOOM_IN",
        );
    }

    // TOUCH_RESPONSE_ACCEL_DEACCEL(v) = ACCELERATE_DECELERATE(TOUCH_RESPONSE(v)).
    let accel_deaccel = SystemUi::TouchResponseAccelDeaccel.interpolator();
    let touch_response = cubic_point(0.3, 0.0, 0.1, 1.0);
    for i in 0..=20 {
        let v = f64::from(i) / 20.0;
        // Undo ACCELERATE_DECELERATE (u = 1 − acos(2y − 1)/π on 0..=1) and
        // check that (v, u) lies on TOUCH_RESPONSE's curve.
        let y = f64::from(accel_deaccel.interpolate(v as f32));
        let u = 1.0 - (2.0 * y - 1.0).clamp(-1.0, 1.0).acos() / PI;
        let distance = distance_to_curve(touch_response, (v, u));
        assert!(
            distance <= 0.002 + 1e-5,
            "TOUCH_RESPONSE_ACCEL_DEACCEL at {v}: {distance}"
        );
        // And it is ACCELERATE_DECELERATE of TOUCH_RESPONSE.
        let touch = SystemUi::TouchResponse.interpolator().interpolate(v as f32);
        assert_close(
            accel_deaccel.interpolate(v as f32),
            ((f64::from(touch) + 1.0) * PI).cos() / 2.0 + 0.5,
            1e-6,
            "TOUCH_RESPONSE_ACCEL_DEACCEL composition",
        );
    }
}

#[test]
fn systemui_aliases_equal_their_targets() {
    let pairs = [
        (SystemUi::FastOutSlowIn, SystemUi::Legacy),
        (SystemUi::FastOutLinearIn, SystemUi::LegacyAccelerate),
        (SystemUi::LinearOutSlowIn, SystemUi::LegacyDecelerate),
    ];
    for (alias, target) in pairs {
        for i in 0..=100 {
            let t = i as f32 / 100.0;
            assert_eq!(
                alias.interpolator().interpolate(t),
                target.interpolator().interpolate(t)
            );
        }
    }
}

#[test]
fn systemui_helpers_match_java() {
    // scrollInterpolatorForVelocity: SCROLL above 10 px/ms.
    let fast = systemui::scroll_interpolator_for_velocity(-11.0);
    let slow = systemui::scroll_interpolator_for_velocity(10.0);
    assert_close(
        fast.interpolate(0.5),
        1.0 - 0.5_f64.powi(5),
        1e-6,
        "fast fling",
    );
    assert_close(
        slow.interpolate(0.5),
        1.0 - 0.5_f64.powi(3),
        1e-6,
        "slow fling",
    );

    // overshootInterpolatorForVelocity: tension min(|v|, 3).
    let overshoot = systemui::overshoot_interpolator_for_velocity(-5.0);
    let u = -0.5_f64;
    assert_close(
        overshoot.interpolate(0.5),
        u * u * (4.0 * u + 3.0) + 1.0,
        1e-6,
        "overshoot(3)",
    );

    // getOvershootInterpolation: reaches 1 at overshootStart.
    assert_eq!(systemui::get_overshoot_interpolation(0.5, 0.0, 0.3), None);
    assert_eq!(systemui::get_overshoot_interpolation(0.5, 0.5, 0.0), None);
    let b = (1.5_f64 / 0.5).ln() / 0.3;
    for progress in [0.0_f32, 0.1, 0.3, 0.6] {
        let expected = ((1.0 - (-b * f64::from(progress)).exp()) * 1.5).max(0.0);
        assert_close(
            systemui::get_overshoot_interpolation(progress, 0.5, 0.3).unwrap(),
            expected,
            1e-6,
            "getOvershootInterpolation",
        );
    }
    assert_close(
        systemui::get_overshoot_interpolation(0.3, 0.5, 0.3).unwrap(),
        1.0,
        1e-6,
        "overshoot at its start",
    );
    assert_close(
        systemui::get_overshoot_interpolation_default(0.25),
        1.0 - (-1.0_f64).exp(),
        1e-6,
        "getOvershootInterpolation(progress)",
    );
    assert_eq!(systemui::get_overshoot_interpolation_default(-1.0), 0.0);

    // clampToProgress.
    let accelerate = Interpolator::accelerate();
    assert_eq!(
        systemui::clamp_to_progress_value(&accelerate, 0.1, 0.2, 0.6),
        0.0
    );
    assert_eq!(
        systemui::clamp_to_progress_value(&accelerate, 0.7, 0.2, 0.6),
        1.0
    );
    assert_close(
        systemui::clamp_to_progress_value(&accelerate, 0.4, 0.2, 0.6),
        0.25,
        1e-6,
        "clampToProgress inside",
    );
    // Equal bounds: 0 at progress 0, else 1.
    assert_eq!(
        systemui::clamp_to_progress_value(&accelerate, 0.0, 0.0, 0.0),
        0.0
    );
    assert_eq!(
        systemui::clamp_to_progress_value(&accelerate, 0.5, 0.5, 0.5),
        1.0
    );
    let clamped = systemui::clamp_to_progress(Interpolator::accelerate(), 0.2, 0.6);
    assert_close(
        clamped.interpolate(0.4),
        0.25,
        1e-6,
        "clampToProgress(interpolator)",
    );
    assert_close(
        systemui::clamp_progress(0.4, 0.2, 0.6),
        0.5,
        1e-6,
        "clampToProgress linear",
    );

    // mapToProgress and reverse.
    let mapped = systemui::map_to_progress(Interpolator::Linear, 0.2, 0.6);
    assert_close(mapped.interpolate(0.5), 0.4, 1e-6, "mapToProgress");
    let reversed = systemui::reverse(Interpolator::accelerate());
    assert_close(
        reversed.interpolate(0.25),
        1.0 - 0.75 * 0.75,
        1e-6,
        "reverse",
    );
}

#[test]
#[should_panic(expected = "must be greater than lowerBound")]
fn clamp_to_progress_rejects_inverted_bounds() {
    systemui::clamp_to_progress_value(&Interpolator::Linear, 0.5, 0.6, 0.2);
}

#[test]
#[should_panic(expected = "must be greater than lowerBound")]
fn clamp_to_progress_interpolator_rejects_inverted_bounds() {
    let _ = systemui::clamp_to_progress(Interpolator::Linear, 0.6, 0.2);
}

// --- Material 3 ---

#[test]
fn easing_tokens_equal_their_systemui_counterparts() {
    let pairs = [
        (EasingToken::Linear, SystemUi::Linear),
        (EasingToken::Standard, SystemUi::Standard),
        (
            EasingToken::StandardAccelerate,
            SystemUi::StandardAccelerate,
        ),
        (
            EasingToken::StandardDecelerate,
            SystemUi::StandardDecelerate,
        ),
        (EasingToken::Emphasized, SystemUi::Emphasized),
        (
            EasingToken::EmphasizedAccelerate,
            SystemUi::EmphasizedAccelerate,
        ),
        (
            EasingToken::EmphasizedDecelerate,
            SystemUi::EmphasizedDecelerate,
        ),
        (EasingToken::Legacy, SystemUi::Legacy),
        (EasingToken::LegacyAccelerate, SystemUi::LegacyAccelerate),
        (EasingToken::LegacyDecelerate, SystemUi::LegacyDecelerate),
    ];
    for (token, constant) in pairs {
        let a = token.interpolator();
        let b = constant.interpolator();
        for i in 0..=100 {
            let t = i as f32 / 100.0;
            assert_eq!(a.interpolate(t), b.interpolate(t), "{token:?} at {t}");
        }
    }
}

#[test]
fn duration_tokens_are_the_published_values() {
    let expected_ms = [
        50, 100, 150, 200, 250, 300, 350, 400, 450, 500, 550, 600, 700, 800, 900, 1000,
    ];
    let tokens = [
        material::DURATION_SHORT1,
        material::DURATION_SHORT2,
        material::DURATION_SHORT3,
        material::DURATION_SHORT4,
        material::DURATION_MEDIUM1,
        material::DURATION_MEDIUM2,
        material::DURATION_MEDIUM3,
        material::DURATION_MEDIUM4,
        material::DURATION_LONG1,
        material::DURATION_LONG2,
        material::DURATION_LONG3,
        material::DURATION_LONG4,
        material::DURATION_EXTRA_LONG1,
        material::DURATION_EXTRA_LONG2,
        material::DURATION_EXTRA_LONG3,
        material::DURATION_EXTRA_LONG4,
    ];
    for (token, ms) in tokens.iter().zip(expected_ms) {
        assert_eq!(token.as_millis(), ms);
    }
}
