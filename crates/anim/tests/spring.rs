// HyperTK, no upstream counterpart: tests of the springs.
//
// Expected values: the closed-form solution of x'' = −k(x − x₁) − 2ζ√k x'
// evaluated here, a 4th-order Runge–Kutta integration of the same equation,
// androidx's documented constants and thresholds, and the cases of
// hyper-shell-rust's motion tests (the port of hyper-shell's motion.js).

use std::time::Duration;

use hypertk_anim::spring::{self, SpringAnimation, SpringForce, SpringState};

/// The closed form for x0 = value − target after t seconds.
fn closed_form(value: f64, velocity: f64, target: f64, k: f64, zeta: f64, t: f64) -> (f64, f64) {
    let w = k.sqrt();
    let x0 = value - target;
    let v0 = velocity;
    if zeta > 1.0 {
        let r1 = -zeta * w + w * (zeta * zeta - 1.0).sqrt();
        let r2 = -zeta * w - w * (zeta * zeta - 1.0).sqrt();
        // x = c1 e^(r1 t) + c2 e^(r2 t), c1 + c2 = x0, r1 c1 + r2 c2 = v0.
        let c1 = (v0 - r2 * x0) / (r1 - r2);
        let c2 = x0 - c1;
        (
            target + c1 * (r1 * t).exp() + c2 * (r2 * t).exp(),
            c1 * r1 * (r1 * t).exp() + c2 * r2 * (r2 * t).exp(),
        )
    } else if zeta == 1.0 {
        let c2 = v0 + w * x0;
        let e = (-w * t).exp();
        (target + (x0 + c2 * t) * e, (c2 - w * (x0 + c2 * t)) * e)
    } else {
        let wd = w * (1.0 - zeta * zeta).sqrt();
        let a = x0;
        let b = (v0 + zeta * w * x0) / wd;
        let e = (-zeta * w * t).exp();
        let (s, c) = (wd * t).sin_cos();
        let x = e * (a * c + b * s);
        let dx = -zeta * w * x + e * (-a * wd * s + b * wd * c);
        (target + x, dx)
    }
}

/// RK4 of x'' = −k(x − x₁) − 2ζ√k x' with steps of `h` seconds.
fn runge_kutta(
    value: f64,
    velocity: f64,
    target: f64,
    k: f64,
    zeta: f64,
    t: f64,
    h: f64,
) -> (f64, f64) {
    let c = 2.0 * zeta * k.sqrt();
    let acceleration = |x: f64, v: f64| -k * (x - target) - c * v;
    let (mut x, mut v) = (value, velocity);
    let steps = (t / h).round() as usize;
    for _ in 0..steps {
        let (k1x, k1v) = (v, acceleration(x, v));
        let (k2x, k2v) = (
            v + h / 2.0 * k1v,
            acceleration(x + h / 2.0 * k1x, v + h / 2.0 * k1v),
        );
        let (k3x, k3v) = (
            v + h / 2.0 * k2v,
            acceleration(x + h / 2.0 * k2x, v + h / 2.0 * k2v),
        );
        let (k4x, k4v) = (v + h * k3v, acceleration(x + h * k3x, v + h * k3v));
        x += h / 6.0 * (k1x + 2.0 * k2x + 2.0 * k3x + k4x);
        v += h / 6.0 * (k1v + 2.0 * k2v + 2.0 * k3v + k4v);
    }
    (x, v)
}

const CASES: [(f64, f64); 3] = [(850.0, 0.65), (1600.0, 1.0), (200.0, 1.5)];

#[test]
fn step_equals_the_closed_form() {
    for (k, zeta) in CASES {
        for (value, velocity) in [(0.0, 0.0), (20.0, -300.0), (150.0, 800.0)] {
            for dt_ms in [1.0, 16.0, 64.0, 250.0] {
                let state = spring::step(value, velocity, 100.0, k, zeta, dt_ms);
                let (x, v) = closed_form(value, velocity, 100.0, k, zeta, dt_ms / 1000.0);
                assert!(
                    (state.value - x).abs() < 1e-9,
                    "k {k} ζ {zeta}: {} vs {x}",
                    state.value
                );
                assert!(
                    (state.velocity - v).abs() < 1e-8,
                    "k {k} ζ {zeta}: {} vs {v}",
                    state.velocity
                );
            }
        }
    }
}

#[test]
fn step_agrees_with_runge_kutta() {
    for (k, zeta) in CASES {
        let state = spring::step(0.0, 500.0, 100.0, k, zeta, 100.0);
        let (x, v) = runge_kutta(0.0, 500.0, 100.0, k, zeta, 0.1, 1e-6);
        assert!(
            (state.value - x).abs() < 1e-6,
            "k {k} ζ {zeta}: {} vs {x}",
            state.value
        );
        assert!(
            (state.velocity - v).abs() < 1e-6,
            "k {k} ζ {zeta}: {} vs {v}",
            state.velocity
        );
    }
}

#[test]
fn step_is_frame_rate_independent() {
    for (k, zeta) in CASES {
        let coarse = spring::step(0.0, 500.0, 100.0, k, zeta, 64.0);
        let mut fine = SpringState {
            value: 0.0,
            velocity: 500.0,
        };
        for _ in 0..64 {
            fine = spring::step(fine.value, fine.velocity, 100.0, k, zeta, 1.0);
        }
        assert!((coarse.value - fine.value).abs() < 1e-9);
        assert!((coarse.velocity - fine.velocity).abs() < 1e-9);
    }
}

#[test]
fn negative_dt_counts_as_zero_and_parameters_are_clamped() {
    let state = spring::step(10.0, 5.0, 100.0, 850.0, 0.65, -16.0);
    assert_eq!(
        state,
        SpringState {
            value: 10.0,
            velocity: 5.0
        }
    );
    // Negative damping counts as 0, stiffness at least 1e-6.
    let undamped = spring::step(
        0.0,
        0.0,
        1.0,
        100.0,
        -1.0,
        1000.0 * std::f64::consts::PI / 10.0,
    );
    assert!(
        (undamped.value - 2.0).abs() < 1e-9,
        "half a period of an undamped spring"
    );
    let limp = spring::step(0.0, 0.0, 1.0, -5.0, 1.0, 16.0);
    assert!(limp.value.abs() < 1e-9);
}

/// hyper-shell-rust's motion tests: `run` steps by 16 ms.
fn run(stiffness: f64, damping_ratio: f64, from: f64, to: f64, ms: f64) -> SpringState {
    let mut state = SpringState {
        value: from,
        velocity: 0.0,
    };
    let mut t = 0.0;
    while t < ms {
        state = spring::step(
            state.value,
            state.velocity,
            to,
            stiffness,
            damping_ratio,
            16.0,
        );
        t += 16.0;
    }
    state
}

#[test]
fn motion_springs_settle_at_the_target() {
    for (k, zeta) in [
        (850.0, 0.65),
        (2800.0, 0.8),
        (1600.0, 1.0),
        (300.0, 1.0),
        (200.0, 1.5),
    ] {
        let end = run(k, zeta, 0.0, 100.0, 3000.0);
        assert!((end.value - 100.0).abs() < 0.01);
        assert!(spring::settled(end.value, end.velocity, 100.0, 0.5));
    }
}

#[test]
fn motion_underdamped_spring_overshoots() {
    let mut state = SpringState::default();
    let mut peak = 0.0_f64;
    let mut t = 0.0;
    while t < 1000.0 {
        state = spring::step(state.value, state.velocity, 100.0, 850.0, 0.65, 4.0);
        peak = peak.max(state.value);
        t += 4.0;
    }
    assert!(peak > 100.0);
}

#[test]
fn motion_critical_spring_does_not_overshoot() {
    let mut state = SpringState::default();
    let mut t = 0.0;
    while t < 1000.0 {
        state = spring::step(state.value, state.velocity, 100.0, 1600.0, 1.0, 4.0);
        assert!(state.value <= 100.0001);
        t += 4.0;
    }
}

#[test]
fn settled_thresholds() {
    assert!(spring::settled(100.4, 4.9, 100.0, 0.5));
    assert!(!spring::settled(100.6, 0.0, 100.0, 0.5));
    assert!(!spring::settled(100.0, 5.0, 100.0, 0.5));
}

#[test]
fn spring_force_update_values_is_step() {
    let force = SpringForce::with(850.0, 0.65, 100.0);
    let state = force.update_values(0.0, 250.0, Duration::from_millis(16));
    assert_eq!(state, spring::step(0.0, 250.0, 100.0, 850.0, 0.65, 16.0));
    let defaults = SpringForce::new(3.0);
    assert_eq!(defaults.stiffness, SpringForce::STIFFNESS_MEDIUM);
    assert_eq!(
        defaults.damping_ratio,
        SpringForce::DAMPING_RATIO_MEDIUM_BOUNCY
    );
    assert_eq!(spring::VELOCITY_THRESHOLD_MULTIPLIER, 62.5);
}

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

#[test]
fn spring_animation_takes_no_step_on_the_first_frame() {
    let mut animation = SpringAnimation::new(0.0, SpringForce::with(850.0, 0.65, 100.0));
    animation.start(ms(1000));
    let frame = animation.advance(ms(1000));
    assert_eq!(frame.value, 0.0);
    assert!(frame.running);
    let frame = animation.advance(ms(1016));
    let expected = spring::step(0.0, 0.0, 100.0, 850.0, 0.65, 16.0);
    assert_eq!(frame.value, expected.value);
    assert_eq!(frame.velocity, expected.velocity);
}

/// A spring so soft that a 1 ms step barely changes anything, to probe the
/// equilibrium thresholds.
fn probe(offset: f64, velocity: f64, change: f64) -> bool {
    let mut animation = SpringAnimation::new(100.0 + offset, SpringForce::with(1e-6, 0.0, 100.0));
    animation.set_min_visible_change(change);
    animation.set_velocity(velocity);
    animation.start(ms(0));
    !animation.advance(ms(1)).running
}

#[test]
fn spring_animation_thresholds_from_min_visible_change() {
    // 1 px: value threshold 0.75, velocity threshold 46.875.
    assert!(probe(0.7, 0.0, 1.0));
    assert!(!probe(0.8, 0.0, 1.0));
    assert!(probe(0.0, 46.0, 1.0));
    assert!(!probe(0.0, 47.5, 1.0));
    // The default is MIN_VISIBLE_CHANGE_PIXELS.
    let mut animation = SpringAnimation::new(100.7, SpringForce::with(1e-6, 0.0, 100.0));
    animation.start(ms(0));
    assert!(!animation.advance(ms(1)).running);
    // Alpha: 1/256 × 0.75.
    assert!(probe(0.002, 0.0, spring::MIN_VISIBLE_CHANGE_ALPHA));
    assert!(!probe(0.003, 0.0, spring::MIN_VISIBLE_CHANGE_ALPHA));
}

#[test]
fn spring_animation_clamps_and_snaps_at_the_end() {
    let mut animation = SpringAnimation::new(0.0, SpringForce::with(850.0, 0.65, 100.0));
    animation.max_value = 90.0;
    animation.start(ms(0));
    for i in 1..=50 {
        let frame = animation.advance(ms(i * 16));
        assert!(frame.value <= 90.0);
    }

    let mut animation = SpringAnimation::new(0.0, SpringForce::with(850.0, 0.65, 100.0));
    animation.start(ms(0));
    let mut now = 0;
    let frame = loop {
        now += 16;
        let frame = animation.advance(ms(now));
        if !frame.running {
            break frame;
        }
        assert!(now < 10_000, "the spring never settled");
    };
    assert_eq!(frame.value, 100.0);
    assert_eq!(frame.velocity, 0.0);
    assert!(!animation.is_running());
}

#[test]
fn spring_animation_retarget_keeps_velocity() {
    let mut animation = SpringAnimation::new(0.0, SpringForce::with(850.0, 0.65, 100.0));
    animation.start(ms(0));
    animation.advance(ms(16));
    let frame = animation.advance(ms(32));
    animation.animate_to_final_position(200.0, ms(32));
    assert_eq!(animation.velocity(), frame.velocity);
    assert!(animation.is_running());
    let next = animation.advance(ms(48));
    let expected = spring::step(frame.value, frame.velocity, 200.0, 850.0, 0.65, 16.0);
    assert_eq!(next.value, expected.value);

    // From idle, it starts.
    let mut animation = SpringAnimation::new(5.0, SpringForce::new(0.0));
    animation.animate_to_final_position(10.0, ms(0));
    assert!(animation.is_running());
}

#[test]
fn spring_animation_max_frame_delta() {
    let mut animation = SpringAnimation::new(0.0, SpringForce::with(850.0, 0.65, 100.0));
    animation.max_frame_delta = Some(ms(64));
    animation.start(ms(0));
    let frame = animation.advance(ms(1000));
    let expected = spring::step(0.0, 0.0, 100.0, 850.0, 0.65, 64.0);
    assert_eq!(frame.value, expected.value);
}

#[test]
fn spring_animation_skip_cancel_and_set_value() {
    let mut animation = SpringAnimation::new(0.0, SpringForce::with(850.0, 0.65, 100.0));
    animation.start(ms(0));
    animation.advance(ms(16));
    animation.set_value(42.0);
    assert_ne!(
        animation.value(),
        42.0,
        "set_value while running is ignored"
    );
    animation.skip_to_end();
    let frame = animation.advance(ms(32));
    assert_eq!(frame.value, 100.0);
    assert!(!frame.running);

    // Without damping skip_to_end is ignored.
    let mut animation = SpringAnimation::new(0.0, SpringForce::with(850.0, 0.0, 100.0));
    animation.start(ms(0));
    animation.skip_to_end();
    assert!(animation.advance(ms(16)).running);

    // cancel stops where it is.
    let mut animation = SpringAnimation::new(0.0, SpringForce::with(850.0, 0.65, 100.0));
    animation.start(ms(0));
    let frame = animation.advance(ms(16));
    animation.cancel();
    let after = animation.advance(ms(32));
    assert!(!after.running);
    assert_eq!(after.value, frame.value);
    animation.set_value(7.0);
    assert_eq!(animation.value(), 7.0);
}

#[test]
fn spring_types_are_send_and_sync() {
    fn check<T: Send + Sync>() {}
    check::<SpringForce>();
    check::<SpringAnimation>();
}
