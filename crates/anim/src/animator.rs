//! HyperTK, no upstream counterpart: a tween animator with explicit time.
//!
//! Written from the documented behaviour of Android's `ValueAnimator`
//! (`android.animation` is not in the local AOSP trees): duration, start
//! delay, interpolator, repeat count and mode, reverse, pause and resume,
//! seeking, and the global duration scale. It produces fractions; the
//! caller maps them to values ([`crate::Animatable::lerp`]).
//!
//! Semantics (each is a test):
//!
//! - `start(now)`: the animation is `Delayed` until `now + start_delay ×
//!   duration_scale`, then `Running`; the first `advance` at or after that
//!   moment reports `started` and fraction `interpolator(0)` (or more, if
//!   time already passed).
//! - The linear fraction of iteration `i` at play time `p` (time since the
//!   delay ended, × 1/duration_scale) is `(p − i·d)/d`; with
//!   `RepeatMode::Reverse` odd iterations run from 1 to 0. Iterations end
//!   exactly on multiples of `d` (frame times between are not rounded).
//! - It finishes when `p >= (repeat_count + 1)·d` (never with
//!   `RepeatCount::Infinite`); the finishing `advance` reports the final
//!   fraction exactly (1, or 0 after an odd number of reversed
//!   iterations) and `ended`.
//! - Duration zero (or `duration_scale` 0): the first `advance` after the
//!   delay jumps to the end and finishes (Android's behaviour with the
//!   animator duration scale off).
//! - `reverse(now)` on a running animator continues from the current
//!   fraction towards 0 (the play time is mirrored), on a stopped one plays
//!   from the end to the start.
//!   With `RepeatCount::Infinite`, a reversed animator plays back to the
//!   start of the first iteration and finishes there; `reverse` while still
//!   delayed makes the play start from the other end.
//! - `cancel` stops where it is (state `Idle`, fraction kept, no `ended`);
//!   `end` jumps to the end fraction and finishes (`ended` reported by its
//!   return value).
//! - `pause(now)`/`resume(now)` shift the start so no time passes while
//!   paused.

use std::time::Duration;

use crate::interpolator::Interpolator;

/// `ValueAnimator.setRepeatCount`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum RepeatCount {
    /// Repeat this many more times after the first play (0: play once).
    Count(u32),
    /// `ValueAnimator.INFINITE`.
    Infinite,
}

impl Default for RepeatCount {
    fn default() -> Self {
        RepeatCount::Count(0)
    }
}

/// `ValueAnimator.setRepeatMode`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum RepeatMode {
    /// `RESTART`: every iteration runs from 0 to 1.
    #[default]
    Restart,
    /// `REVERSE`: odd iterations run from 1 to 0.
    Reverse,
}

/// Where an [`Animator`] is.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum AnimatorState {
    /// Not started, or cancelled.
    #[default]
    Idle,
    /// Started, waiting for the start delay.
    Delayed,
    /// Running.
    Running,
    /// Paused while delayed or running.
    Paused,
    /// Reached its end.
    Finished,
}

/// The result of [`Animator::advance`].
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct AnimatorFrame {
    /// The interpolated fraction (`getAnimatedValue`'s fraction).
    pub fraction: f32,
    /// The linear fraction of the current iteration, after reversal.
    pub linear_fraction: f32,
    /// The current iteration (0 for the first play).
    pub iteration: u32,
    /// The state after this step.
    pub state: AnimatorState,
    /// The delay ended in this step (`onAnimationStart` with a delay).
    pub started: bool,
    /// At least one iteration boundary passed in this step
    /// (`onAnimationRepeat`).
    pub repeated: bool,
    /// The animation finished in this step (`onAnimationEnd`).
    pub ended: bool,
}

/// A `ValueAnimator` over fractions.
#[derive(Clone, Debug)]
pub struct Animator {
    /// One iteration's duration (Android's default is 300 ms).
    pub duration: Duration,
    /// The delay before the first iteration.
    pub start_delay: Duration,
    /// The interpolator (Android's default is `AccelerateDecelerate`;
    /// [`Animator::new`] uses it).
    pub interpolator: Interpolator,
    /// How often to repeat.
    pub repeat_count: RepeatCount,
    /// How to repeat.
    pub repeat_mode: RepeatMode,
    /// `ValueAnimator.sDurationScale` for this animator: durations and
    /// delays are multiplied by it; 0 ends animations at once.
    pub duration_scale: f32,
    state: AnimatorState,
    /// When play time 0 is (the end of the start delay), or was at the last
    /// direction change.
    start_time: Duration,
    pause_time: Option<Duration>,
    reversing: bool,
    last_fraction: f32,
    last_iteration: u32,
    /// The overall linear position (0 to repeat count + 1) at `start_time`.
    origin: f64,
    /// The state a pause interrupted.
    paused_state: AnimatorState,
    /// The latest time seen, so time never runs backwards.
    last_now: Duration,
    /// The last linear fraction (after reversal).
    last_linear: f32,
    /// A seek made while not running, used by the next `start`.
    seek: Option<f64>,
}

impl Animator {
    /// An idle animator with `duration`, no delay, Android's default
    /// interpolator (`AccelerateDecelerate`), no repeat, scale 1.
    pub fn new(duration: Duration) -> Animator {
        Animator {
            duration,
            start_delay: Duration::ZERO,
            interpolator: Interpolator::AccelerateDecelerate,
            repeat_count: RepeatCount::Count(0),
            repeat_mode: RepeatMode::Restart,
            duration_scale: 1.0,
            state: AnimatorState::Idle,
            start_time: Duration::ZERO,
            pause_time: None,
            reversing: false,
            last_fraction: 0.0,
            last_iteration: 0,
            origin: 0.0,
            paused_state: AnimatorState::Idle,
            last_now: Duration::ZERO,
            last_linear: 0.0,
            seek: None,
        }
    }

    /// Starts (or restarts) from the beginning at `now`.
    pub fn start(&mut self, now: Duration) {
        let origin = self.seek.take().unwrap_or(0.0);
        self.start_from(now, origin, false);
    }

    /// `ValueAnimator.reverse()` at `now` (see the module documentation).
    pub fn reverse(&mut self, now: Duration) {
        let now = self.clamp_now(now);
        match self.state {
            AnimatorState::Running => {
                let position = self.position_at(now);
                self.origin = position;
                self.start_time = now;
                self.reversing = !self.reversing;
            }
            AnimatorState::Paused => {
                let at = self.pause_time.unwrap_or(now);
                if self.paused_state == AnimatorState::Running {
                    self.origin = self.position_at(at);
                    self.start_time = at;
                } else {
                    self.origin = self.other_end();
                }
                self.reversing = !self.reversing;
            }
            AnimatorState::Delayed => {
                // Not playing yet: play from the other end once the delay
                // is over.
                self.reversing = !self.reversing;
                self.origin = if self.reversing {
                    self.end_position()
                } else {
                    0.0
                };
            }
            AnimatorState::Idle | AnimatorState::Finished => {
                let origin = self.seek.take().unwrap_or_else(|| self.end_position());
                self.start_from(now, origin, true);
            }
        }
    }

    /// Steps to `now` (monotonic; an earlier `now` than the last one is
    /// treated as the last one).
    pub fn advance(&mut self, now: Duration) -> AnimatorFrame {
        let now = self.clamp_now(now);
        let mut frame = self.frame();
        match self.state {
            AnimatorState::Idle | AnimatorState::Paused | AnimatorState::Finished => {
                return frame;
            }
            AnimatorState::Delayed => {
                if now < self.start_time {
                    return frame;
                }
                self.state = AnimatorState::Running;
                frame.started = true;
            }
            AnimatorState::Running => {}
        }

        let scaled = self.scaled_duration();
        let done = if scaled.is_zero() {
            true
        } else {
            let played = ratio(now - self.start_time, scaled);
            match self.iterations() {
                Some(total) if !self.reversing => self.origin + played >= total,
                _ if self.reversing => self.origin - played <= 0.0,
                _ => false,
            }
        };

        let previous_iteration = self.last_iteration;
        if done {
            let position = if self.reversing {
                0.0
            } else {
                self.end_position()
            };
            self.set_position(position);
            self.state = AnimatorState::Finished;
            frame.ended = true;
        } else {
            let position = self.position_at(now);
            self.set_position(position);
        }
        frame.repeated = self.last_iteration != previous_iteration;
        frame.fraction = self.last_fraction;
        frame.linear_fraction = self.last_linear;
        frame.iteration = self.last_iteration;
        frame.state = self.state;
        frame
    }

    /// Stops where it is.
    pub fn cancel(&mut self) {
        self.state = AnimatorState::Idle;
        self.pause_time = None;
    }

    /// Jumps to the end and finishes.
    pub fn end(&mut self) -> AnimatorFrame {
        // `end()` on an animator that never left its delay (or never
        // started) reports the start too, as Android calls `onAnimationStart`
        // before `onAnimationEnd` then.
        let started = matches!(self.state, AnimatorState::Idle | AnimatorState::Delayed)
            || (self.state == AnimatorState::Paused && self.paused_state == AnimatorState::Delayed);
        let previous_iteration = self.last_iteration;
        let position = if self.reversing {
            0.0
        } else {
            self.end_position()
        };
        self.set_position(position);
        self.state = AnimatorState::Finished;
        self.pause_time = None;
        AnimatorFrame {
            fraction: self.last_fraction,
            linear_fraction: self.last_linear,
            iteration: self.last_iteration,
            state: self.state,
            started,
            repeated: self.last_iteration != previous_iteration,
            ended: true,
        }
    }

    /// Pauses at `now`.
    pub fn pause(&mut self, now: Duration) {
        let now = self.clamp_now(now);
        if self.is_running() {
            self.paused_state = self.state;
            self.state = AnimatorState::Paused;
            self.pause_time = Some(now);
        }
    }

    /// Resumes at `now`.
    pub fn resume(&mut self, now: Duration) {
        let now = self.clamp_now(now);
        if self.state == AnimatorState::Paused {
            if let Some(paused_at) = self.pause_time.take() {
                self.start_time += now.saturating_sub(paused_at);
            }
            self.state = self.paused_state;
        }
    }

    /// `setCurrentFraction`: seeks to a linear fraction (0 to repeat count
    /// + 1) as seen at `now`.
    pub fn set_current_fraction(&mut self, fraction: f32, now: Duration) {
        let now = self.clamp_now(now);
        let mut position = f64::from(fraction.max(0.0));
        if let Some(total) = self.iterations() {
            position = position.min(total);
        }
        match self.state {
            AnimatorState::Running => {
                self.origin = position;
                self.start_time = now;
            }
            AnimatorState::Paused => {
                self.origin = position;
                if self.paused_state == AnimatorState::Running {
                    self.start_time = self.pause_time.unwrap_or(now);
                }
            }
            AnimatorState::Delayed => {
                self.origin = position;
            }
            AnimatorState::Idle | AnimatorState::Finished => {
                self.seek = Some(position);
            }
        }
        self.set_position(position);
    }

    /// The state.
    pub fn state(&self) -> AnimatorState {
        self.state
    }

    /// `isRunning`: delayed or running (not paused).
    pub fn is_running(&self) -> bool {
        matches!(self.state, AnimatorState::Delayed | AnimatorState::Running)
    }

    /// The interpolated fraction of the last step.
    pub fn animated_fraction(&self) -> f32 {
        self.last_fraction
    }

    /// `getTotalDuration`: delay plus all iterations (scaled); `None` when
    /// infinite.
    pub fn total_duration(&self) -> Option<Duration> {
        let total = self.iterations()?;
        let scale = self.scale();
        Some(self.start_delay.mul_f64(scale) + self.duration.mul_f64(scale).mul_f64(total))
    }

    fn start_from(&mut self, now: Duration, origin: f64, reversing: bool) {
        let now = self.clamp_now(now);
        self.state = AnimatorState::Delayed;
        self.start_time = now + self.start_delay.mul_f64(self.scale());
        self.pause_time = None;
        self.reversing = reversing;
        self.origin = origin;
        self.set_position(origin);
    }

    /// `duration_scale` as a usable factor (negative and NaN count as 0).
    fn scale(&self) -> f64 {
        let scale = f64::from(self.duration_scale);
        if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            0.0
        }
    }

    fn scaled_duration(&self) -> Duration {
        self.duration.mul_f64(self.scale())
    }

    /// The number of iterations (`None`: infinite).
    fn iterations(&self) -> Option<f64> {
        match self.repeat_count {
            RepeatCount::Count(count) => Some(f64::from(count) + 1.0),
            RepeatCount::Infinite => None,
        }
    }

    /// The overall position where a forward play ends (1 for infinite).
    fn end_position(&self) -> f64 {
        self.iterations().unwrap_or(1.0)
    }

    /// The end opposite to the current direction.
    fn other_end(&self) -> f64 {
        if self.reversing {
            0.0
        } else {
            self.end_position()
        }
    }

    /// The overall linear position at `now` while playing.
    fn position_at(&self, now: Duration) -> f64 {
        let scaled = self.scaled_duration();
        if scaled.is_zero() {
            return self.origin;
        }
        let played = ratio(now.saturating_sub(self.start_time), scaled);
        if self.reversing {
            self.origin - played
        } else {
            self.origin + played
        }
    }

    /// The iteration and its linear fraction (after reversal) of an
    /// overall position.
    fn split(&self, position: f64) -> (u32, f64) {
        let mut iteration = position.floor();
        let mut fraction = position - iteration;
        // Iterations end exactly on multiples of the duration: the end of
        // the last one belongs to it, not to a following one.
        if let Some(total) = self.iterations()
            && iteration >= total
        {
            iteration = total - 1.0;
            fraction = 1.0;
        }
        if iteration < 0.0 {
            iteration = 0.0;
            fraction = 0.0;
        }
        let index = if iteration >= f64::from(u32::MAX) {
            u32::MAX
        } else {
            iteration as u32
        };
        if self.repeat_mode == RepeatMode::Reverse && index % 2 == 1 {
            fraction = 1.0 - fraction;
        }
        (index, fraction)
    }

    fn set_position(&mut self, position: f64) {
        let (iteration, linear) = self.split(position);
        self.last_iteration = iteration;
        self.last_linear = linear as f32;
        self.last_fraction = self.interpolator.interpolate(self.last_linear);
    }

    fn clamp_now(&mut self, now: Duration) -> Duration {
        if now > self.last_now {
            self.last_now = now;
        }
        self.last_now
    }

    fn frame(&self) -> AnimatorFrame {
        AnimatorFrame {
            fraction: self.last_fraction,
            linear_fraction: self.last_linear,
            iteration: self.last_iteration,
            state: self.state,
            started: false,
            repeated: false,
            ended: false,
        }
    }
}

/// `a / b` from whole nanoseconds, so that multiples of a duration divide
/// to exact integers (`as_secs_f64` rounds 0.3 s and 0.1 s differently).
fn ratio(a: Duration, b: Duration) -> f64 {
    a.as_nanos() as f64 / b.as_nanos() as f64
}
