//! HyperTK, no upstream counterpart: springs.
//!
//! Written from the description of androidx's `SpringForce`,
//! `SpringAnimation` and `DynamicAnimation` (androidx is not local): a
//! damped harmonic oscillator of mass 1 with a stiffness and a damping
//! ratio, solved exactly for the time step (so the motion does not depend
//! on the frame rate), with androidx's constants and thresholds. It
//! matches hyper-shell's `Modules/Recents/motion.js` (Apache-2.0) and its
//! Rust port in hyper-shell-rust (`hyper-shell-logic/src/recents/motion.rs`)
//! where they overlap: [`step`] and [`settled`] are those functions with
//! the same arguments (time in milliseconds) and the same results;
//! [`SpringForce::update_values`] is the same solution.
//!
//! The solution for x0 = value − final position, v0 = velocity,
//! ω = √stiffness, ζ = damping ratio, after t seconds:
//! - ζ > 1: x = a·e^(γ₋t) + b·e^(γ₊t), γ± = −ζω ± ω√(ζ² − 1),
//!   b = (γ₋x0 − v0)/(γ₋ − γ₊), a = x0 − b;
//! - ζ = 1: x = (x0 + (v0 + ωx0)t)·e^(−ωt);
//! - ζ < 1: x = e^(−ζωt)(x0·cos(ωd·t) + ((v0 + ζωx0)/ωd)·sin(ωd·t)),
//!   ωd = ω√(1 − ζ²);
//!
//! and the velocity is the derivative. Stiffness is clamped to at least
//! 1e-6 and the damping ratio to at least 0, as motion.js does.

use std::time::Duration;

/// `DynamicAnimation.MIN_VISIBLE_CHANGE_PIXELS`.
pub const MIN_VISIBLE_CHANGE_PIXELS: f64 = 1.0;
/// `DynamicAnimation.MIN_VISIBLE_CHANGE_ROTATION_DEGREES`.
pub const MIN_VISIBLE_CHANGE_ROTATION_DEGREES: f64 = 1.0 / 10.0;
/// `DynamicAnimation.MIN_VISIBLE_CHANGE_ALPHA`.
pub const MIN_VISIBLE_CHANGE_ALPHA: f64 = 1.0 / 256.0;
/// `DynamicAnimation.MIN_VISIBLE_CHANGE_SCALE`.
pub const MIN_VISIBLE_CHANGE_SCALE: f64 = 1.0 / 500.0;
/// `SpringForce`'s value threshold = minimum visible change × this.
pub const THRESHOLD_MULTIPLIER: f64 = 0.75;
/// `SpringForce.VELOCITY_THRESHOLD_MULTIPLIER`: velocity threshold = value
/// threshold × 1000 / 16.
pub const VELOCITY_THRESHOLD_MULTIPLIER: f64 = 1000.0 / 16.0;

/// A spring's value and velocity (velocity in units per second).
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct SpringState {
    /// The value.
    pub value: f64,
    /// The velocity (units per second).
    pub velocity: f64,
}

/// androidx `SpringForce`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct SpringForce {
    /// Stiffness (mass 1).
    pub stiffness: f64,
    /// Damping ratio (1: critical).
    pub damping_ratio: f64,
    /// The rest position.
    pub final_position: f64,
}

impl SpringForce {
    /// `STIFFNESS_HIGH`.
    pub const STIFFNESS_HIGH: f64 = 10_000.0;
    /// `STIFFNESS_MEDIUM` (the default).
    pub const STIFFNESS_MEDIUM: f64 = 1500.0;
    /// `STIFFNESS_LOW`.
    pub const STIFFNESS_LOW: f64 = 200.0;
    /// `STIFFNESS_VERY_LOW`.
    pub const STIFFNESS_VERY_LOW: f64 = 50.0;
    /// `DAMPING_RATIO_HIGH_BOUNCY`.
    pub const DAMPING_RATIO_HIGH_BOUNCY: f64 = 0.2;
    /// `DAMPING_RATIO_MEDIUM_BOUNCY` (the default).
    pub const DAMPING_RATIO_MEDIUM_BOUNCY: f64 = 0.5;
    /// `DAMPING_RATIO_LOW_BOUNCY`.
    pub const DAMPING_RATIO_LOW_BOUNCY: f64 = 0.75;
    /// `DAMPING_RATIO_NO_BOUNCY`.
    pub const DAMPING_RATIO_NO_BOUNCY: f64 = 1.0;

    /// A spring with androidx's defaults (medium stiffness, medium bouncy)
    /// resting at `final_position`.
    pub fn new(final_position: f64) -> SpringForce {
        SpringForce {
            stiffness: SpringForce::STIFFNESS_MEDIUM,
            damping_ratio: SpringForce::DAMPING_RATIO_MEDIUM_BOUNCY,
            final_position,
        }
    }

    /// A spring of the given stiffness and damping ratio resting at
    /// `final_position`.
    pub fn with(stiffness: f64, damping_ratio: f64, final_position: f64) -> SpringForce {
        SpringForce {
            stiffness,
            damping_ratio,
            final_position,
        }
    }

    /// The state after `dt` from `value` moving at `velocity` (the exact
    /// solution above).
    pub fn update_values(&self, value: f64, velocity: f64, dt: Duration) -> SpringState {
        step(
            value,
            velocity,
            self.final_position,
            self.stiffness,
            self.damping_ratio,
            dt.as_secs_f64() * 1000.0,
        )
    }

    /// androidx `isAtEquilibrium`: `|velocity| < velocity_threshold` and
    /// `|value − final_position| < value_threshold`.
    pub fn is_at_equilibrium(
        &self,
        value: f64,
        velocity: f64,
        value_threshold: f64,
        velocity_threshold: f64,
    ) -> bool {
        velocity.abs() < velocity_threshold && (value - self.final_position).abs() < value_threshold
    }
}

/// motion.js `step(value, velocity, target, stiffness, dampingRatio, dt)`:
/// the state after `dt_ms` milliseconds (negative dt counts as 0).
pub fn step(
    value: f64,
    velocity: f64,
    target: f64,
    stiffness: f64,
    damping_ratio: f64,
    dt_ms: f64,
) -> SpringState {
    let t = 0.0_f64.max(dt_ms) / 1000.0;
    let w = 1e-6_f64.max(stiffness).sqrt();
    let z = 0.0_f64.max(damping_ratio);
    let x0 = value - target;
    let v0 = velocity;
    let (x, v);
    if z > 1.0 {
        let root = w * (z * z - 1.0).sqrt();
        let g_plus = -z * w + root;
        let g_minus = -z * w - root;
        let b = (g_minus * x0 - v0) / (g_minus - g_plus);
        let a = x0 - b;
        x = a * (g_minus * t).exp() + b * (g_plus * t).exp();
        v = a * g_minus * (g_minus * t).exp() + b * g_plus * (g_plus * t).exp();
    } else if z == 1.0 {
        let a = x0;
        let b = v0 + w * x0;
        let e = (-w * t).exp();
        x = (a + b * t) * e;
        v = (b - w * (a + b * t)) * e;
    } else {
        let wd = w * (1.0 - z * z).sqrt();
        let e = (-z * w * t).exp();
        let c = (v0 + z * w * x0) / wd;
        let cos = (wd * t).cos();
        let sin = (wd * t).sin();
        x = e * (x0 * cos + c * sin);
        v = -z * w * x + e * (-x0 * wd * sin + c * wd * cos);
    }
    SpringState {
        value: target + x,
        velocity: v,
    }
}

/// motion.js `settled(value, velocity, target, threshold)`:
/// `|value − target| < threshold` and `|velocity| < 10 × threshold`.
pub fn settled(value: f64, velocity: f64, target: f64, threshold: f64) -> bool {
    (value - target).abs() < threshold && velocity.abs() < threshold * 10.0
}

/// The result of [`SpringAnimation::advance`].
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct SpringFrame {
    /// The value after the step (clamped to the min and max values).
    pub value: f64,
    /// The velocity after the step (units per second).
    pub velocity: f64,
    /// The animation still runs after this step.
    pub running: bool,
}

/// androidx `SpringAnimation` over one `f64`, with explicit time.
///
/// Semantics: `start(now)` records `now` and performs no step (androidx's
/// first frame only records the frame time); each later `advance(now)`
/// steps by `now − last` (limited to `max_frame_delta` when set), clamps
/// the value to `min_value..=max_value`, and ends when the spring is at
/// equilibrium with the thresholds, snapping to the final position with
/// velocity 0. `animate_to_final_position` while running changes the
/// target at once and keeps the velocity (androidx applies a pending
/// position on the next frame, between two half steps). `skip_to_end` ends at the final position
/// on the next `advance` (only for damping ratio > 0; androidx throws
/// otherwise: here it is ignored and logged).
#[derive(Clone, Debug)]
pub struct SpringAnimation {
    /// The spring (its `final_position` is the target).
    pub spring: SpringForce,
    /// The lower clamp of the value (androidx default: −f64::MAX).
    pub min_value: f64,
    /// The upper clamp of the value (androidx default: f64::MAX).
    pub max_value: f64,
    /// The longest step; `None` (androidx) steps by the whole frame delta;
    /// hyper-shell's `Spring.qml` uses 64 ms.
    pub max_frame_delta: Option<Duration>,
    value: f64,
    velocity: f64,
    value_threshold: f64,
    velocity_threshold: f64,
    running: bool,
    last_time: Option<Duration>,
    end_requested: bool,
}

impl SpringAnimation {
    /// An idle animation at `value` with `spring`; thresholds from
    /// [`MIN_VISIBLE_CHANGE_PIXELS`].
    pub fn new(value: f64, spring: SpringForce) -> SpringAnimation {
        let value_threshold = MIN_VISIBLE_CHANGE_PIXELS * THRESHOLD_MULTIPLIER;
        SpringAnimation {
            spring,
            min_value: -f64::MAX,
            max_value: f64::MAX,
            max_frame_delta: None,
            value,
            velocity: 0.0,
            value_threshold,
            velocity_threshold: value_threshold * VELOCITY_THRESHOLD_MULTIPLIER,
            running: false,
            last_time: None,
            end_requested: false,
        }
    }

    /// `setMinimumVisibleChange`: value threshold = change × 0.75, velocity
    /// threshold = value threshold × 62.5.
    pub fn set_min_visible_change(&mut self, change: f64) {
        let change = change.abs();
        self.value_threshold = change * THRESHOLD_MULTIPLIER;
        self.velocity_threshold = self.value_threshold * VELOCITY_THRESHOLD_MULTIPLIER;
    }

    /// Sets explicit thresholds (motion.js: value `threshold`, velocity
    /// `10 × threshold`).
    pub fn set_thresholds(&mut self, value_threshold: f64, velocity_threshold: f64) {
        self.value_threshold = value_threshold;
        self.velocity_threshold = velocity_threshold;
    }

    /// `setStartValue` (only while idle; logged and ignored while running).
    pub fn set_value(&mut self, value: f64) {
        if self.running {
            log::warn!("SpringAnimation::set_value while running: ignored");
            return;
        }
        self.value = value;
    }

    /// `setStartVelocity` (units per second).
    pub fn set_velocity(&mut self, velocity: f64) {
        self.velocity = velocity;
    }

    /// `start()` at `now`.
    pub fn start(&mut self, now: Duration) {
        if self.running {
            return;
        }
        self.running = true;
        self.end_requested = false;
        self.last_time = Some(now);
    }

    /// `animateToFinalPosition(position)`: starts if idle.
    pub fn animate_to_final_position(&mut self, position: f64, now: Duration) {
        self.spring.final_position = position;
        if !self.running {
            self.start(now);
        }
    }

    /// `skipToEnd()`.
    pub fn skip_to_end(&mut self) {
        if self.spring.damping_ratio <= 0.0 {
            log::warn!(
                "SpringAnimation::skip_to_end without damping: a spring without damping never ends; ignored"
            );
            return;
        }
        if self.running {
            self.end_requested = true;
        }
    }

    /// `cancel()`: stops where it is.
    pub fn cancel(&mut self) {
        self.running = false;
        self.end_requested = false;
        self.last_time = None;
    }

    /// Steps to `now`.
    pub fn advance(&mut self, now: Duration) -> SpringFrame {
        if !self.running {
            return self.frame();
        }
        let Some(last) = self.last_time else {
            self.last_time = Some(now);
            return self.frame();
        };
        let mut delta = now.saturating_sub(last);
        self.last_time = Some(now.max(last));
        if let Some(max) = self.max_frame_delta {
            delta = delta.min(max);
        }

        let finished = self.update_value_and_velocity(delta);
        self.value = self.value.min(self.max_value).max(self.min_value);
        if finished {
            self.running = false;
            self.last_time = None;
        }
        self.frame()
    }

    /// `SpringAnimation.updateValueAndVelocity`: whether it finished.
    fn update_value_and_velocity(&mut self, delta: Duration) -> bool {
        if self.end_requested {
            self.value = self.spring.final_position;
            self.velocity = 0.0;
            self.end_requested = false;
            return true;
        }
        let state = self.spring.update_values(self.value, self.velocity, delta);
        self.value = state.value.max(self.min_value).min(self.max_value);
        self.velocity = state.velocity;
        if self.spring.is_at_equilibrium(
            self.value,
            self.velocity,
            self.value_threshold,
            self.velocity_threshold,
        ) {
            self.value = self.spring.final_position;
            self.velocity = 0.0;
            return true;
        }
        false
    }

    fn frame(&self) -> SpringFrame {
        SpringFrame {
            value: self.value,
            velocity: self.velocity,
            running: self.running,
        }
    }

    /// The current value.
    pub fn value(&self) -> f64 {
        self.value
    }

    /// The current velocity (units per second).
    pub fn velocity(&self) -> f64 {
        self.velocity
    }

    /// Whether it runs.
    pub fn is_running(&self) -> bool {
        self.running
    }
}
