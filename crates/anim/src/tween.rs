//! HyperTK, no upstream counterpart: a toolkit-free tween stepped by explicit time.
//!
//! [`Tween`] is the value-to-value motion of `hypertk`'s `PropertyAnimation` for a program that has no toolkit and no
//! frame clock (the compositor's overview, a foreign event loop): the caller passes the current time
//! (`CLOCK_MONOTONIC` as a [`Duration`]) to every call. It has the same timing rules:
//!
//! - The first [`Tween::step`] starts the clock and returns `from` (Android's Choreographer: the first frame shows the
//!   start value), also when the time of that call is long after the tween was made. A tween of zero duration is the
//!   exception: its first step returns `to`, as `PropertyAnimation`'s jump.
//! - [`Tween::retarget`] on a running tween starts a new motion from the value the tween shows at that time, to the new
//!   end, over the full duration, beginning at that time (a Behavior's restart). The next step at the same time returns
//!   the shown value again; the motion moves from the step after.
//! - [`Tween::retarget`] on a finished tween is a new motion: its clock starts at the next step, which returns the
//!   shown value. Retargeting to the end a tween already runs towards changes nothing.
//! - The motion ends exactly on `to`.
//! - Time never runs backwards: a `now` earlier than the start counts as the start.

use std::time::Duration;

use crate::animatable::Animatable;
use crate::interpolator::{Interpolator, TimeInterpolator};

/// A motion of a value from one end to the other with a duration and an easing, stepped by explicit time.
#[derive(Clone)]
pub struct Tween<T: Animatable> {
    from: T,
    to: T,
    duration: Duration,
    easing: Interpolator,
    /// The time of the first step (or of the last retarget), `None` before the first step.
    start: Option<Duration>,
    /// The value of the latest step, or `from` before one.
    current: T,
}

impl<T: Animatable> Tween<T> {
    /// A tween from `from` to `to` over `duration` with `easing` (an [`Interpolator`], or anything that converts into
    /// one, such as [`crate::Easing`]). It starts at its first [`Tween::step`].
    pub fn new(from: T, to: T, duration: Duration, easing: impl Into<Interpolator>) -> Tween<T> {
        Tween {
            current: from.clone(),
            from,
            to,
            duration,
            easing: easing.into(),
            start: None,
        }
    }

    /// The value at `now`. The first call starts the clock at `now` and returns `from`.
    pub fn step(&mut self, now: Duration) -> T {
        let start = *self.start.get_or_insert(now);
        self.current = self.value_at(start, now);
        self.current.clone()
    }

    /// The value the latest [`Tween::step`] returned (`from` before the first).
    pub fn value(&self) -> &T {
        &self.current
    }

    /// Moves the end to `to`.
    ///
    /// - A tween that already runs towards `to` is left alone (a caller may retarget every frame to an unchanged end).
    /// - A running tween starts again from its current value (the latest step's) at `now` and runs the full duration.
    /// - A finished tween starts a new motion from its shown value whose clock starts at the next step (a first tick,
    ///   as a finished `PropertyAnimation` is no running motion).
    /// - One that has not stepped yet only gets the new end.
    pub fn retarget(&mut self, to: T, now: Duration) {
        if self.start.is_some() {
            if self.to == to {
                return;
            }
            self.from = self.current.clone();
            self.start = if self.finished(now) { None } else { Some(now) };
        }
        self.to = to;
    }

    /// Whether the motion has reached its end at `now`: false before the first step (a zero-duration tween excepted).
    pub fn finished(&self, now: Duration) -> bool {
        if self.duration.is_zero() {
            return true;
        }
        match self.start {
            Some(start) => now.saturating_sub(start) >= self.duration,
            None => false,
        }
    }

    /// The end value.
    pub fn target(&self) -> &T {
        &self.to
    }

    fn value_at(&self, start: Duration, now: Duration) -> T {
        if self.duration.is_zero() {
            return self.to.clone();
        }
        let played = now.saturating_sub(start);
        if played >= self.duration {
            return self.to.clone();
        }
        if played.is_zero() {
            return self.from.clone();
        }
        let linear = (played.as_secs_f64() / self.duration.as_secs_f64()) as f32;
        let fraction = self.easing.get_interpolation(linear);
        self.from.lerp(&self.to, f64::from(fraction))
    }
}

impl<T: Animatable + std::fmt::Debug> std::fmt::Debug for Tween<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tween")
            .field("from", &self.from)
            .field("to", &self.to)
            .field("duration", &self.duration)
            .field("start", &self.start)
            .field("current", &self.current)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::easing::Easing;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn linear(from: f32, to: f32, duration: u64) -> Tween<f32> {
        Tween::new(from, to, ms(duration), Interpolator::Linear)
    }

    #[test]
    fn the_first_step_returns_from_and_starts_the_clock() {
        let mut tween = linear(10.0, 20.0, 100);
        assert!(!tween.finished(ms(5_000)));
        assert_eq!(tween.step(ms(5_000)), 10.0);
        assert_eq!(tween.step(ms(5_050)), 15.0);
        assert!(!tween.finished(ms(5_099)));
        assert_eq!(tween.step(ms(5_100)), 20.0);
        assert!(tween.finished(ms(5_100)));
    }

    #[test]
    fn it_ends_exactly_on_the_target_and_stays_there() {
        let mut tween = linear(0.0, 1.0, 100);
        tween.step(ms(0));
        assert_eq!(tween.step(ms(100)), 1.0);
        assert_eq!(tween.step(ms(10_000)), 1.0);
        assert!(tween.finished(ms(10_000)));
    }

    #[test]
    fn easing_shapes_the_motion() {
        let mut tween = Tween::new(0.0f32, 100.0, ms(100), Easing::InQuad);
        tween.step(ms(0));
        let middle = tween.step(ms(50));
        assert!((middle - 25.0).abs() < 1e-3, "{middle}");
    }

    #[test]
    fn a_zero_duration_tween_jumps_on_the_first_step() {
        let mut tween = linear(1.0, 2.0, 0);
        assert!(tween.finished(ms(0)));
        assert_eq!(tween.step(ms(0)), 2.0);
    }

    #[test]
    fn time_never_runs_backwards() {
        let mut tween = linear(0.0, 10.0, 100);
        tween.step(ms(1_000));
        assert_eq!(tween.step(ms(900)), 0.0);
        assert_eq!(tween.step(ms(1_050)), 5.0);
    }

    #[test]
    fn retarget_restarts_from_the_current_value_with_the_full_duration() {
        let mut tween = linear(0.0, 10.0, 100);
        tween.step(ms(0));
        assert_eq!(tween.step(ms(50)), 5.0);
        tween.retarget(0.0, ms(60));
        assert_eq!(*tween.target(), 0.0);
        // The shown value is the one of the last step; the motion starts at the retarget's time.
        assert_eq!(tween.step(ms(60)), 5.0);
        assert_eq!(tween.step(ms(110)), 2.5);
        assert!(!tween.finished(ms(159)));
        assert_eq!(tween.step(ms(160)), 0.0);
        assert!(tween.finished(ms(160)));
    }

    #[test]
    fn retarget_after_the_end_starts_at_the_next_step() {
        let mut tween = linear(0.0, 10.0, 100);
        tween.step(ms(0));
        tween.step(ms(100));
        tween.retarget(0.0, ms(200));
        assert!(!tween.finished(ms(200)));
        // The first tick of the new motion shows its start; the clock runs from there.
        assert_eq!(tween.step(ms(250)), 10.0);
        assert_eq!(tween.step(ms(300)), 5.0);
        assert_eq!(tween.step(ms(350)), 0.0);
    }

    #[test]
    fn retarget_to_the_running_end_changes_nothing() {
        let mut tween = linear(0.0, 10.0, 100);
        tween.step(ms(0));
        assert!((tween.step(ms(30)) - 3.0).abs() < 1e-4);
        for now in [40, 50, 60, 70] {
            tween.retarget(10.0, ms(now));
            assert!((tween.step(ms(now)) - now as f32 / 10.0).abs() < 1e-4);
        }
        assert_eq!(tween.step(ms(100)), 10.0);
        assert!(tween.finished(ms(100)));
        tween.retarget(10.0, ms(200));
        assert!(tween.finished(ms(200)));
        assert_eq!(tween.step(ms(210)), 10.0);
    }

    #[test]
    fn retarget_before_the_first_step_only_moves_the_end() {
        let mut tween = linear(0.0, 10.0, 100);
        tween.retarget(20.0, ms(50));
        assert_eq!(tween.step(ms(1_000)), 0.0);
        assert_eq!(tween.step(ms(1_050)), 10.0);
        assert_eq!(tween.step(ms(1_100)), 20.0);
    }

    #[test]
    fn it_animates_every_component() {
        use hypertk_core::geom::Point;
        let mut tween = Tween::new(
            Point::new(0.0, 10.0),
            Point::new(10.0, 20.0),
            ms(100),
            Interpolator::Linear,
        );
        tween.step(ms(0));
        assert_eq!(tween.step(ms(50)), Point::new(5.0, 15.0));
        assert_eq!(*tween.value(), Point::new(5.0, 15.0));
    }
}
