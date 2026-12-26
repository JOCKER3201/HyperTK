// HyperTK, no upstream counterpart: tests of `Animator`, one per bullet of
// its module documentation (the documented behaviour of Android's
// `ValueAnimator`).

use std::f64::consts::PI;
use std::time::Duration;

use hypertk_anim::{Animator, AnimatorState, Interpolator, RepeatCount, RepeatMode};

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

fn linear(duration_ms: u64) -> Animator {
    let mut animator = Animator::new(ms(duration_ms));
    animator.interpolator = Interpolator::Linear;
    animator
}

fn assert_fraction(actual: f32, expected: f32) {
    assert!(
        (actual - expected).abs() < 1e-6,
        "fraction {actual}, expected {expected}"
    );
}

#[test]
fn defaults_follow_value_animator() {
    let animator = Animator::new(ms(300));
    assert_eq!(animator.state(), AnimatorState::Idle);
    assert!(!animator.is_running());
    assert!(matches!(
        animator.interpolator,
        Interpolator::AccelerateDecelerate
    ));
    assert_eq!(animator.repeat_count, RepeatCount::Count(0));
    assert_eq!(animator.repeat_mode, RepeatMode::Restart);
    assert_eq!(animator.duration_scale, 1.0);
}

#[test]
fn start_delay_and_first_frame() {
    let mut animator = linear(100);
    animator.start_delay = ms(50);
    animator.start(ms(1000));
    assert_eq!(animator.state(), AnimatorState::Delayed);
    assert!(animator.is_running());

    let frame = animator.advance(ms(1040));
    assert_eq!(frame.state, AnimatorState::Delayed);
    assert!(!frame.started);
    assert_eq!(frame.fraction, 0.0);

    // The first frame at the end of the delay: started, fraction f(0).
    let frame = animator.advance(ms(1050));
    assert!(frame.started);
    assert_eq!(frame.state, AnimatorState::Running);
    assert_eq!(frame.fraction, 0.0);

    let frame = animator.advance(ms(1060));
    assert!(!frame.started);
    assert_fraction(frame.fraction, 0.1);
}

#[test]
fn first_frame_after_the_delay_reports_elapsed_time() {
    let mut animator = Animator::new(ms(100));
    animator.start_delay = ms(50);
    animator.start(ms(0));
    let frame = animator.advance(ms(75));
    assert!(frame.started);
    assert_fraction(frame.linear_fraction, 0.25);
    // AccelerateDecelerate of the linear fraction.
    let expected = (((0.25_f64 + 1.0) * PI).cos() / 2.0 + 0.5) as f32;
    assert_fraction(frame.fraction, expected);
}

#[test]
fn iterations_end_exactly_on_multiples_of_the_duration() {
    let mut animator = linear(100);
    animator.repeat_count = RepeatCount::Count(2);
    animator.start(ms(0));
    animator.advance(ms(0));

    let frame = animator.advance(ms(99));
    assert_eq!(frame.iteration, 0);
    assert!(!frame.repeated);
    assert_fraction(frame.fraction, 0.99);

    let frame = animator.advance(ms(100));
    assert_eq!(frame.iteration, 1);
    assert!(frame.repeated);
    assert_eq!(frame.fraction, 0.0);

    let frame = animator.advance(ms(150));
    assert_eq!(frame.iteration, 1);
    assert!(!frame.repeated);
    assert_fraction(frame.fraction, 0.5);

    let frame = animator.advance(ms(250));
    assert_eq!(frame.iteration, 2);
    assert!(frame.repeated);
    assert_fraction(frame.fraction, 0.5);

    let frame = animator.advance(ms(300));
    assert!(frame.ended);
    assert_eq!(frame.state, AnimatorState::Finished);
    assert_eq!(frame.iteration, 2);
    assert_eq!(frame.fraction, 1.0);

    // Nothing more after the end.
    let frame = animator.advance(ms(400));
    assert!(!frame.ended);
    assert_eq!(frame.fraction, 1.0);
}

#[test]
fn reverse_mode_runs_odd_iterations_backwards() {
    let mut animator = linear(100);
    animator.repeat_count = RepeatCount::Count(1);
    animator.repeat_mode = RepeatMode::Reverse;
    animator.start(ms(0));
    assert_fraction(animator.advance(ms(50)).fraction, 0.5);
    let frame = animator.advance(ms(125));
    assert_eq!(frame.iteration, 1);
    assert!(frame.repeated);
    assert_fraction(frame.fraction, 0.75);
    assert_fraction(frame.linear_fraction, 0.75);
    // An odd number of reversed iterations finishes at 0, exactly.
    let frame = animator.advance(ms(230));
    assert!(frame.ended);
    assert_eq!(frame.fraction, 0.0);

    // Three iterations finish at 1.
    let mut animator = linear(100);
    animator.repeat_count = RepeatCount::Count(2);
    animator.repeat_mode = RepeatMode::Reverse;
    animator.start(ms(0));
    assert_fraction(animator.advance(ms(150)).fraction, 0.5);
    assert_fraction(animator.advance(ms(210)).fraction, 0.1);
    let frame = animator.advance(ms(300));
    assert!(frame.ended);
    assert_eq!(frame.fraction, 1.0);
}

#[test]
fn the_finishing_step_reports_the_final_fraction_exactly() {
    let mut animator = Animator::new(ms(100));
    animator.start(ms(0));
    let frame = animator.advance(ms(97));
    assert!(frame.fraction < 1.0);
    let frame = animator.advance(ms(116));
    assert!(frame.ended);
    assert_eq!(frame.fraction, 1.0);
    assert_eq!(frame.linear_fraction, 1.0);
    assert_eq!(animator.animated_fraction(), 1.0);
    assert!(!animator.is_running());
}

#[test]
fn infinite_repeat_never_finishes() {
    let mut animator = linear(100);
    animator.repeat_count = RepeatCount::Infinite;
    animator.start(ms(0));
    let frame = animator.advance(ms(10_050));
    assert_eq!(frame.state, AnimatorState::Running);
    assert_eq!(frame.iteration, 100);
    assert_fraction(frame.fraction, 0.5);
    assert_eq!(animator.total_duration(), None);
}

#[test]
fn zero_duration_jumps_to_the_end() {
    let mut animator = linear(0);
    animator.start(ms(5));
    let frame = animator.advance(ms(5));
    assert!(frame.started);
    assert!(frame.ended);
    assert_eq!(frame.fraction, 1.0);
    assert_eq!(frame.state, AnimatorState::Finished);
}

#[test]
fn duration_scale_zero_ends_at_once_and_skips_the_delay() {
    let mut animator = linear(100);
    animator.start_delay = ms(50);
    animator.duration_scale = 0.0;
    animator.start(ms(10));
    let frame = animator.advance(ms(10));
    assert!(frame.started);
    assert!(frame.ended);
    assert_eq!(frame.fraction, 1.0);
}

#[test]
fn duration_scale_stretches_time() {
    let mut animator = linear(100);
    animator.start_delay = ms(10);
    animator.duration_scale = 2.0;
    animator.start(ms(0));
    assert_eq!(animator.advance(ms(19)).state, AnimatorState::Delayed);
    assert_fraction(animator.advance(ms(120)).fraction, 0.5);
}

#[test]
fn reverse_while_running_continues_from_the_current_fraction() {
    let mut animator = linear(100);
    animator.start(ms(0));
    assert_fraction(animator.advance(ms(30)).fraction, 0.3);
    animator.reverse(ms(30));
    assert_fraction(animator.advance(ms(40)).fraction, 0.2);
    let frame = animator.advance(ms(60));
    assert!(frame.ended);
    assert_eq!(frame.fraction, 0.0);
}

#[test]
fn reverse_when_stopped_plays_from_the_end() {
    let mut animator = linear(100);
    animator.reverse(ms(0));
    let frame = animator.advance(ms(0));
    assert!(frame.started);
    assert_eq!(frame.fraction, 1.0);
    assert_fraction(animator.advance(ms(25)).fraction, 0.75);
    let frame = animator.advance(ms(100));
    assert!(frame.ended);
    assert_eq!(frame.fraction, 0.0);
}

#[test]
fn cancel_stops_where_it_is_and_end_jumps_to_the_end() {
    let mut animator = linear(100);
    animator.start(ms(0));
    animator.advance(ms(30));
    animator.cancel();
    assert_eq!(animator.state(), AnimatorState::Idle);
    assert_fraction(animator.animated_fraction(), 0.3);
    let frame = animator.advance(ms(80));
    assert!(!frame.ended);
    assert_fraction(frame.fraction, 0.3);

    let mut animator = linear(100);
    animator.start(ms(0));
    animator.advance(ms(30));
    let frame = animator.end();
    assert!(frame.ended);
    assert!(!frame.started);
    assert_eq!(frame.fraction, 1.0);
    assert_eq!(animator.state(), AnimatorState::Finished);

    // end() on a reversed animator ends at the start.
    let mut animator = linear(100);
    animator.reverse(ms(0));
    animator.advance(ms(10));
    assert_eq!(animator.end().fraction, 0.0);

    // end() during the delay reports the start too.
    let mut animator = linear(100);
    animator.start_delay = ms(50);
    animator.start(ms(0));
    let frame = animator.end();
    assert!(frame.started && frame.ended);
}

#[test]
fn pause_and_resume_let_no_time_pass() {
    let mut animator = linear(100);
    animator.start(ms(0));
    assert_fraction(animator.advance(ms(30)).fraction, 0.3);
    animator.pause(ms(30));
    assert_eq!(animator.state(), AnimatorState::Paused);
    assert!(!animator.is_running());
    let frame = animator.advance(ms(80));
    assert_eq!(frame.state, AnimatorState::Paused);
    assert_fraction(frame.fraction, 0.3);
    animator.resume(ms(80));
    assert_eq!(animator.state(), AnimatorState::Running);
    assert_fraction(animator.advance(ms(90)).fraction, 0.4);

    // Paused during the delay: the delay is shifted as well.
    let mut animator = linear(100);
    animator.start_delay = ms(50);
    animator.start(ms(0));
    animator.pause(ms(20));
    animator.resume(ms(120));
    assert_eq!(animator.advance(ms(140)).state, AnimatorState::Delayed);
    let frame = animator.advance(ms(160));
    assert!(frame.started);
    assert_fraction(frame.fraction, 0.1);
}

#[test]
fn seeking() {
    let mut animator = linear(100);
    animator.start(ms(0));
    animator.advance(ms(10));
    animator.set_current_fraction(0.5, ms(10));
    assert_fraction(animator.animated_fraction(), 0.5);
    assert_fraction(animator.advance(ms(20)).fraction, 0.6);

    // A seek before start is where the next start begins.
    let mut animator = linear(100);
    animator.set_current_fraction(0.25, ms(0));
    animator.start(ms(0));
    assert_fraction(animator.advance(ms(10)).fraction, 0.35);
}

#[test]
fn time_never_runs_backwards() {
    let mut animator = linear(100);
    animator.start(ms(0));
    assert_fraction(animator.advance(ms(50)).fraction, 0.5);
    assert_fraction(animator.advance(ms(40)).fraction, 0.5);
}

#[test]
fn total_duration_scales_delay_and_iterations() {
    let mut animator = linear(100);
    animator.start_delay = ms(50);
    animator.repeat_count = RepeatCount::Count(2);
    assert_eq!(animator.total_duration(), Some(ms(350)));
    animator.duration_scale = 2.0;
    assert_eq!(animator.total_duration(), Some(ms(700)));
}
