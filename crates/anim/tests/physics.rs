// HyperTK, no upstream counterpart: tests of Launcher3's FlingAnimation and
// resistance curves, and of the OverScroller and Scroller.
//
// Expected values: `initFlingUpDuration`/`initFlingLeftDuration`,
// `AnimatorControllerWithResistance`, `TaskViewDismissTouchController` and
// `Utilities` (Launcher3, android17-qpr2-release) computed by hand here, and
// the published formulas and constants of Android's OverScroller.

use std::time::Duration;

use hypertk_anim::fling::{self, FlingAnimation};
use hypertk_anim::resistance::{self, RecentsResistance, ScaleResistance};
use hypertk_anim::scroller::{self, OverScroller, Scroller};
use hypertk_anim::{Interpolator, TimeInterpolator};
use hypertk_core::geom::{Point, Rect};

fn close(actual: f64, expected: f64, relative: f64) -> bool {
    (actual - expected).abs() <= relative * expected.abs().max(1.0)
}

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

// --- FlingAnimation ---

#[test]
fn fling_up_reaching_the_edge_with_max_acceleration() {
    // From (100, 500, 50×50), velocity (2000, −35000) px/s, target (300, 40):
    // u = (2, −35) px/ms, sY = −550, d = 35² − 550 = 675 ≥ 0 → aY = 0.5,
    // t = (35 − √675)/0.5, sX = −125 + 300 = 175, aX = (sX − 2t)·2/t².
    let fling = FlingAnimation::new(
        Rect::new(100.0, 500.0, 50.0, 50.0),
        Point::new(2000.0, -35000.0),
        Point::new(300.0, 40.0),
    );
    let t = (35.0 - 675.0_f64.sqrt()) / 0.5;
    assert!((t - 18.038_475_77).abs() < 1e-6);
    let ax = (175.0 - 2.0 * t) * 2.0 / (t * t);
    assert_eq!(fling.velocity, Point::new(2.0, -35.0));
    assert_eq!(fling.acceleration.y, fling::MAX_ACCELERATION);
    assert!(
        close(f64::from(fling.acceleration.x), ax, 1e-5),
        "{:?}",
        fling.acceleration
    );
    assert_eq!(fling.duration_ms, 18);
    assert_eq!(fling.total_duration(), ms(318));
    assert!((fling.animation_time_fraction() - 18.0 / 318.0).abs() < 1e-7);

    // update at 0, at the time fraction and at 1.
    let (position, alpha) = fling.update(0.0);
    assert_eq!(position, Point::new(100.0, 500.0));
    assert_eq!(alpha, 1.0);
    let expected_x = 18.0 * 2.0 + 100.0 + ax * 18.0 * 18.0 / 2.0;
    let expected_y = 18.0 * -35.0 + 500.0 + 0.5 * 18.0 * 18.0 / 2.0;
    for t in [fling.animation_time_fraction(), 1.0] {
        let (position, alpha) = fling.update(t);
        assert!(
            close(f64::from(position.x), expected_x, 1e-5),
            "{position:?}"
        );
        assert!(
            close(f64::from(position.y), expected_y, 1e-5),
            "{position:?}"
        );
        assert_eq!(alpha, 0.0);
    }
    // Half of the time fraction: t = 0.5, alpha = 1 − Decelerate(0.75)(0.5).
    let (_, alpha) = fling.update(fling.animation_time_fraction() / 2.0);
    let expected_alpha = 0.5_f64.powf(1.5);
    assert!((f64::from(alpha) - expected_alpha).abs() < 1e-6);
}

#[test]
fn fling_up_with_reduced_acceleration() {
    // Velocity (1000, −3000): u = (1, −3), d = 9 − 550 < 0 → aY = 9/1100,
    // t = 3/aY = 366.67 → 367 ms; aX = (175 − t)·2/t².
    let fling = FlingAnimation::new(
        Rect::new(100.0, 500.0, 50.0, 50.0),
        Point::new(1000.0, -3000.0),
        Point::new(300.0, 40.0),
    );
    let ay = 9.0 / 1100.0;
    let t = 3.0 / ay;
    assert!(close(f64::from(fling.acceleration.y), ay, 1e-6));
    assert!(close(
        f64::from(fling.acceleration.x),
        (175.0 - t) * 2.0 / (t * t),
        1e-4
    ));
    assert_eq!(fling.duration_ms, 367);
}

#[test]
fn fling_left() {
    // From (400, 300, 60×60), velocity (−30000, 1000), target (20, 100):
    // u = (−30, 1), sX = −460, d = 900 − 460 = 440 → aX = 0.5,
    // t = (30 − √440)/0.5, sY = −330 + 100, aY = (sY − t)·2/t².
    let fling = FlingAnimation::new(
        Rect::new(400.0, 300.0, 60.0, 60.0),
        Point::new(-30000.0, 1000.0),
        Point::new(20.0, 100.0),
    );
    let t = (30.0 - 440.0_f64.sqrt()) / 0.5;
    assert_eq!(fling.acceleration.x, 0.5);
    assert!(close(
        f64::from(fling.acceleration.y),
        (-230.0 - t) * 2.0 / (t * t),
        1e-5
    ));
    assert_eq!(fling.duration_ms, 18);
}

#[test]
fn fling_first_frame_offset() {
    let fling = FlingAnimation::new(
        Rect::new(100.0, 500.0, 50.0, 50.0),
        Point::new(2000.0, -35000.0),
        Point::new(300.0, 40.0),
    );
    assert!((fling.fraction_offset(ms(50)) - 50.0 / 318.0).abs() < 1e-7);
    assert_eq!(fling.fraction_offset(ms(500)), 0.5);
    assert_eq!(fling::DRAG_END_DELAY, ms(300));
}

// --- resistance ---

#[test]
fn recents_resistance_parameters_equal_the_java_enum() {
    let expected = [
        (RecentsResistance::FromApp, (0.75, 0.5, 1.0, false, 1.0)),
        (RecentsResistance::FromAppTablet, (1.0, 0.7, 1.0, true, 1.0)),
        (
            RecentsResistance::FromAppTrackpad,
            (1.0, 0.95, 0.0, true, 0.03),
        ),
        (
            RecentsResistance::FromOverview,
            (1.0, 0.75, 0.5, false, 1.0),
        ),
        (
            RecentsResistance::FromOverviewDesktop,
            (1.0, 0.95, 0.15, false, 1.0),
        ),
        (RecentsResistance::FromHome, (1.0, 0.85, 0.5, false, 1.0)),
    ];
    for (constant, (start, max, translation, stop, damping)) in expected {
        let params = constant.params();
        assert_eq!(params.scale_start_resist, start);
        assert_eq!(params.scale_max_resist, max);
        assert_eq!(params.translation_factor, translation);
        assert_eq!(params.stop_scaling_at_top, stop);
        assert_eq!(params.damping_multiplier, damping);
    }
}

#[test]
fn resist_progress_matches_set_progress() {
    assert_eq!(resistance::resist_progress(0.5, 2.0, 1.0), 0.0);
    assert_eq!(resistance::resist_progress(1.0, 2.0, 1.0), 0.0);
    assert!((resistance::resist_progress(1.5, 2.0, 1.0) - 0.5).abs() < 1e-7);
    assert!((resistance::resist_progress(1.5, 2.0, 0.03) - 0.015).abs() < 1e-7);
    assert_eq!(resistance::resist_progress(1.5, 1.0, 1.0), 0.0);
}

#[test]
fn scale_resistance_matches_create_recents_resistance_anim() {
    // FROM_APP from scale 1 to an unresisted end scale 0.2:
    // startResist = |0.75 − 1|/|0.2 − 1| = 0.3125, maxResist = 0.5/0.8 = 0.625.
    let scale = ScaleResistance::new(RecentsResistance::FromApp.params(), 1.0, 0.2, 1.0);
    assert!((scale.start_resist - 0.3125).abs() < 1e-7);
    assert!((scale.max_resist - 0.625).abs() < 1e-7);
    assert_eq!(scale.get_interpolation(0.2), 0.2);
    assert_eq!(scale.get_interpolation(1.0), 0.625);
    // Between: start + DECELERATE(progress) × (max − start).
    let p = (0.65 - 0.3125) / (1.0 - 0.3125);
    let expected = 0.3125 + (1.0 - (1.0 - p) * (1.0 - p)) * (0.625 - 0.3125);
    assert!((f64::from(scale.get_interpolation(0.65)) - expected).abs() < 1e-6);
    // stop_resist below 1.
    let scale = ScaleResistance::new(RecentsResistance::FromAppTablet.params(), 1.0, 0.2, 0.8);
    assert_eq!(scale.get_interpolation(0.9), scale.max_resist);
}

#[test]
fn bounded_displacement_decelerates_to_the_maximum() {
    let max = resistance::TASK_DISMISS_MAX_UNDERSHOOT_DP * 2.0;
    assert_eq!(resistance::bounded_displacement(0.0, 400.0, max), 0.0);
    assert!((resistance::bounded_displacement(200.0, 400.0, max) - 0.75 * max).abs() < 1e-5);
    assert!((resistance::bounded_displacement(400.0, 400.0, max) - max).abs() < 1e-5);
}

#[test]
fn utilities() {
    assert_eq!(resistance::get_progress(3.0, 1.0, 5.0), 0.5);
    assert_eq!(resistance::get_progress(3.0, 5.0, 1.0), 0.5);
    let decelerate = Interpolator::decelerate();
    assert_eq!(
        resistance::map_to_range(5.0, 0.0, 10.0, 0.0, 100.0, &decelerate),
        75.0
    );
    // A zero-length range gives toMin.
    assert_eq!(
        resistance::map_to_range(5.0, 1.0, 1.0, 7.0, 9.0, &decelerate),
        7.0
    );
    assert_eq!(
        resistance::map_to_range(5.0, 0.0, 1.0, 7.0, 7.0, &decelerate),
        7.0
    );
    assert_eq!(resistance::bound_to_range(5.0, 0.0, 1.0), 1.0);
    assert_eq!(resistance::bound_to_range(-5.0, 0.0, 1.0), 0.0);
}

// --- OverScroller and Scroller ---

/// The published spline formulas: coeff = 9.80665 × 39.37 × 160·dp × 0.84,
/// l = ln(0.35·|v| / (0.015·coeff)), rate = ln(0.78)/ln(0.9).
fn published(velocity: f64, px_per_dp: f64) -> (f64, f64) {
    let coeff = 9.80665 * 39.37 * 160.0 * px_per_dp * 0.84;
    let rate = 0.78_f64.ln() / 0.9_f64.ln();
    let l = (0.35 * velocity.abs() / (0.015 * coeff)).ln();
    let duration_ms = 1000.0 * (l / (rate - 1.0)).exp();
    let distance = 0.015 * coeff * (rate / (rate - 1.0) * l).exp();
    (distance, duration_ms)
}

#[test]
fn spline_fling_distance_and_duration_follow_the_published_formulas() {
    assert!((scroller::deceleration_rate() - 2.358_201_815_9).abs() < 1e-9);
    for px_per_dp in [1.0_f32, 2.0] {
        let scroller = OverScroller::new(px_per_dp);
        for velocity in [500.0, 2000.0, 8000.0, -2000.0] {
            let (distance, duration_ms) = published(velocity, f64::from(px_per_dp));
            assert!(close(
                scroller.spline_fling_distance(velocity),
                distance,
                1e-12
            ));
            let duration = scroller.spline_fling_duration(velocity).as_secs_f64() * 1000.0;
            assert!(
                close(duration, duration_ms, 1e-6),
                "{duration} vs {duration_ms}"
            );
        }
        assert_eq!(scroller.spline_fling_distance(0.0), 0.0);
        assert_eq!(scroller.spline_fling_duration(0.0), Duration::ZERO);
    }
    // A plain number for orientation: 2000 px/s at 1 px/dp flies about 647.4 px in about 924.9 ms.
    let (distance, duration_ms) = published(2000.0, 1.0);
    assert!((distance - 647.4).abs() < 0.1 && (duration_ms - 924.9).abs() < 0.1);
}

const FAR: (f64, f64) = (-1e9, -1e9);
const FAR_MAX: (f64, f64) = (1e9, 1e9);

#[test]
fn fling_is_monotonic_and_ends_exactly_at_the_final_position() {
    let mut scroller = OverScroller::new(1.0);
    scroller.fling(
        ms(1000),
        (10.0, 0.0),
        (2000.0, 0.0),
        FAR,
        FAR_MAX,
        (0.0, 0.0),
    );
    let (distance, duration_ms) = published(2000.0, 1.0);
    assert!(close(scroller.final_position().0, 10.0 + distance, 1e-9));
    assert!(!scroller.is_finished());

    let mut previous = 10.0;
    let mut finished_at = None;
    for t in 1..=2000_u64 {
        assert!(scroller.compute_scroll_offset(ms(1000 + t)) || scroller.is_finished());
        let x = scroller.current().0;
        assert!(x >= previous, "the fling went back at {t} ms");
        previous = x;
        if scroller.is_finished() {
            finished_at = Some(t);
            break;
        }
    }
    let finished_at = finished_at.expect("the fling never finished") as f64;
    // It finishes on the first frame after its duration.
    assert!(finished_at > duration_ms && finished_at <= duration_ms + 1.0);
    assert_eq!(scroller.current().0, scroller.final_position().0);
    assert!(!scroller.compute_scroll_offset(ms(5000)));
}

#[test]
fn velocity_decreases_during_a_fling() {
    let mut scroller = OverScroller::new(2.0);
    scroller.fling(ms(0), (0.0, 0.0), (0.0, -4000.0), FAR, FAR_MAX, (0.0, 0.0));
    scroller.compute_scroll_offset(ms(16));
    let early = scroller.current_velocity();
    scroller.compute_scroll_offset(ms(400));
    let late = scroller.current_velocity();
    assert!(early > late && late > 0.0, "{early} then {late}");
    assert!(scroller.current().1 < 0.0);
}

#[test]
fn fling_past_the_edge_overshoots_at_most_over_and_returns() {
    let mut scroller = OverScroller::new(1.0);
    scroller.fling(
        ms(0),
        (0.0, 0.0),
        (5000.0, 0.0),
        (0.0, 0.0),
        (300.0, 0.0),
        (50.0, 0.0),
    );
    assert_eq!(scroller.final_position().0, 300.0);
    let mut peak = 0.0_f64;
    let mut over_scrolled = false;
    let mut t = 0;
    while !scroller.is_finished() {
        t += 1;
        assert!(t < 10_000, "the fling never finished");
        scroller.compute_scroll_offset(ms(t));
        peak = peak.max(scroller.current().0);
        over_scrolled |= scroller.is_over_scrolled();
    }
    assert!(peak > 300.0, "no overshoot: peak {peak}");
    assert!(peak <= 350.0 + 1e-9, "overshoot past over: {peak}");
    assert!(over_scrolled);
    assert_eq!(scroller.current().0, 300.0);
}

#[test]
fn spring_back_from_outside_the_bounds() {
    let mut scroller = OverScroller::new(1.0);
    assert!(!scroller.spring_back(ms(0), (100.0, 50.0), (0.0, 0.0), (300.0, 300.0)));
    assert!(scroller.is_finished());

    assert!(scroller.spring_back(ms(0), (400.0, 50.0), (0.0, 0.0), (300.0, 300.0)));
    assert_eq!(scroller.final_position(), (300.0, 50.0));
    assert!(scroller.is_over_scrolled());
    // The cubic takes 1000·√(2·100/2000) ms.
    let duration_ms = 1000.0 * (2.0_f64 * 100.0 / 2000.0).sqrt();
    let mut previous = 400.0;
    let mut t = 0;
    while !scroller.is_finished() {
        t += 1;
        scroller.compute_scroll_offset(ms(t));
        let x = scroller.current().0;
        assert!(x <= previous && x >= 300.0);
        previous = x;
        assert!(t < 1000);
    }
    assert!((t as f64) > duration_ms && (t as f64) <= duration_ms + 1.0);
    assert_eq!(scroller.current(), (300.0, 50.0));
}

/// `viscousFluid` written out: x·8, below 1: x − (1 − e^(−x)), else
/// 1/e + (1 − e^(1 − x))(1 − 1/e); normalised to reach 1 at 1.
fn viscous_expected(t: f64) -> f64 {
    let raw = |x: f64| {
        let x = x * 8.0;
        if x < 1.0 {
            x - (1.0 - (-x).exp())
        } else {
            let start = (-1.0_f64).exp();
            start + (1.0 - (1.0 - x).exp()) * (1.0 - start)
        }
    };
    let normalize = 1.0 / raw(1.0);
    let value = normalize * raw(t);
    if value > 0.0 {
        value + (1.0 - normalize * raw(1.0))
    } else {
        value
    }
}

#[test]
fn start_scroll_follows_the_viscous_fluid_curve() {
    assert_eq!(scroller::viscous_fluid(0.0), 0.0);
    assert!((scroller::viscous_fluid(1.0) - 1.0).abs() < 1e-12);
    let mut previous = 0.0;
    for i in 0..=100 {
        let t = f64::from(i) / 100.0;
        let value = scroller::viscous_fluid(t);
        assert!((value - viscous_expected(t)).abs() < 1e-7, "viscous at {t}");
        assert!(value >= previous);
        previous = value;
    }

    let mut scroller = OverScroller::new(1.0);
    scroller.start_scroll(
        ms(0),
        (0.0, 100.0),
        (200.0, -100.0),
        scroller::DEFAULT_DURATION,
    );
    scroller.compute_scroll_offset(ms(100));
    let q = viscous_expected(0.4);
    let (x, y) = scroller.current();
    assert!((x - 200.0 * q).abs() < 1e-6 && (y - (100.0 - 100.0 * q)).abs() < 1e-6);
    scroller.compute_scroll_offset(ms(250));
    assert!(scroller.is_finished());
    assert_eq!(scroller.current(), (200.0, 0.0));

    let mut old = Scroller::new(1.0, false);
    old.start_scroll(ms(0), (0.0, 0.0), (100.0, 0.0), ms(200));
    old.compute_scroll_offset(ms(50));
    assert!((old.current().0 - 100.0 * viscous_expected(0.25)).abs() < 1e-6);
    old.compute_scroll_offset(ms(200));
    assert!(old.is_finished());
    assert_eq!(old.current(), (100.0, 0.0));
}

#[test]
fn scroller_fling_clamps_and_ends_at_the_final_position() {
    let mut scroller = Scroller::new(1.0, false);
    scroller.fling(
        ms(0),
        (0.0, 0.0),
        (3000.0, 4000.0),
        (0.0, 0.0),
        (1e6, 100.0),
    );
    let (distance, duration_ms) = published(5000.0, 1.0);
    assert!(close(scroller.final_position().0, distance * 0.6, 1e-9));
    assert_eq!(scroller.final_position().1, 100.0);
    let mut t = 0;
    while !scroller.is_finished() {
        t += 1;
        scroller.compute_scroll_offset(ms(t));
        assert!(scroller.current().1 <= 100.0);
        assert!(t < 10_000);
    }
    assert!((t as f64) <= duration_ms + 1.0);
    assert_eq!(scroller.current(), scroller.final_position());
}

#[test]
fn scroller_flywheel_adds_velocity_in_the_same_direction_only() {
    let fresh = |velocity: f64| {
        let mut scroller = Scroller::new(1.0, true);
        scroller.fling(ms(100), (0.0, 0.0), (velocity, 0.0), FAR, FAR_MAX);
        scroller.final_position().0
    };

    let mut scroller = Scroller::new(1.0, true);
    scroller.fling(ms(0), (0.0, 0.0), (2000.0, 0.0), FAR, FAR_MAX);
    scroller.compute_scroll_offset(ms(100));
    let carried = scroller.current_velocity(ms(100));
    assert!(carried > 0.0);
    scroller.fling(ms(100), (0.0, 0.0), (1000.0, 0.0), FAR, FAR_MAX);
    let (expected, _) = published(1000.0 + carried, 1.0);
    assert!(close(scroller.final_position().0, expected, 1e-9));
    assert!(scroller.final_position().0 > fresh(1000.0));

    // The other direction: nothing is added.
    let mut scroller = Scroller::new(1.0, true);
    scroller.fling(ms(0), (0.0, 0.0), (2000.0, 0.0), FAR, FAR_MAX);
    scroller.compute_scroll_offset(ms(100));
    scroller.fling(ms(100), (0.0, 0.0), (-1000.0, 0.0), FAR, FAR_MAX);
    assert!(close(scroller.final_position().0, fresh(-1000.0), 1e-12));

    // Without the flywheel nothing is added either.
    let mut scroller = Scroller::new(1.0, false);
    scroller.fling(ms(0), (0.0, 0.0), (2000.0, 0.0), FAR, FAR_MAX);
    scroller.compute_scroll_offset(ms(100));
    scroller.fling(ms(100), (0.0, 0.0), (1000.0, 0.0), FAR, FAR_MAX);
    assert!(close(scroller.final_position().0, fresh(1000.0), 1e-12));
}

#[test]
fn abort_force_finish_and_extend() {
    let mut scroller = OverScroller::new(1.0);
    scroller.fling(ms(0), (0.0, 0.0), (2000.0, 0.0), FAR, FAR_MAX, (0.0, 0.0));
    scroller.abort_animation();
    assert!(scroller.is_finished());
    assert_eq!(scroller.current(), scroller.final_position());

    let mut scroller = OverScroller::new(1.0);
    scroller.fling(ms(0), (0.0, 0.0), (2000.0, 0.0), FAR, FAR_MAX, (0.0, 0.0));
    scroller.force_finished(true);
    assert!(scroller.is_finished());
    assert_eq!(scroller.current(), (0.0, 0.0));

    let mut old = Scroller::new(1.0, false);
    old.start_scroll(ms(0), (0.0, 0.0), (100.0, 0.0), ms(100));
    old.extend_duration(ms(50), ms(150));
    old.compute_scroll_offset(ms(100));
    assert!((old.current().0 - 100.0 * viscous_expected(0.5)).abs() < 1e-6);
    old.abort_animation();
    assert_eq!(old.current(), (100.0, 0.0));
}

#[test]
fn edge_notification_turns_a_fling_into_an_overshoot() {
    let mut scroller = OverScroller::new(1.0);
    scroller.fling(ms(0), (0.0, 0.0), (3000.0, 0.0), FAR, FAR_MAX, (0.0, 0.0));
    scroller.compute_scroll_offset(ms(50));
    let at = scroller.current().0;
    scroller.notify_horizontal_edge_reached(ms(50), at, at, 40.0);
    assert!(scroller.is_over_scrolled());
    let mut peak = at;
    let mut t = 50;
    while !scroller.is_finished() {
        t += 1;
        scroller.compute_scroll_offset(ms(t));
        peak = peak.max(scroller.current().0);
        assert!(t < 10_000);
    }
    assert!(peak > at && peak <= at + 40.0 + 1e-9);
    assert!((scroller.current().0 - at).abs() < 1e-9);
}

#[test]
fn scroller_types_are_send_and_sync() {
    fn check<T: Send + Sync>() {}
    check::<OverScroller>();
    check::<Scroller>();
    check::<FlingAnimation>();
}
