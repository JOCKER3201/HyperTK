//! HyperTK, no upstream counterpart: Android's `OverScroller` and
//! `Scroller`, written from their published description and constants
//! (`android.widget.OverScroller` and `Scroller` are not in the local AOSP
//! trees).
//!
//! The spline fling: with `INFLEXION = 0.35`,
//! `DECELERATION_RATE = ln(0.78)/ln(0.9)`, `START_TENSION = 0.5`,
//! `END_TENSION = 1.0`, `P1 = START_TENSION × INFLEXION`,
//! `P2 = 1 − END_TENSION × (1 − INFLEXION)`, `NB_SAMPLES = 100` samples of
//! the spline position and time tables (the cubic of the Java static
//! initialiser, solved by bisection), the physical coefficient
//! `GRAVITY_EARTH (9.80665) × 39.37 × ppi × 0.84` with `ppi = 160 ×
//! px_per_dp`, and the friction `ViewConfiguration.getScrollFriction()`
//! (0.015):
//! - `spline_deceleration(v) = ln(INFLEXION × |v| / (friction × coeff))`,
//! - `spline_fling_duration(v) = 1000 × e^(l / (DECELERATION_RATE − 1))` ms,
//! - `spline_fling_distance(v) = friction × coeff ×
//!   e^(DECELERATION_RATE / (DECELERATION_RATE − 1) × l)`,
//!
//! and the position at time t of a fling is the distance times the
//! interpolated spline position table at t / duration. Edges: a fling that
//! crosses `min`/`max` continues by the overscroll distance and springs
//! back (`SplineOverScroller.onEdgeReached`, `startBounceAfterEdge`,
//! `startSpringback` with the spring's deceleration `-SPRING_BACK`, the
//! cubic spring-back of the published code); `spring_back` returns an
//! out-of-bounds position to the nearest bound. Positions are `f64`
//! logical pixels and are not rounded to integers (Android rounds to
//! `int`); velocities in px/s; time is explicit.
//!
//! Where this differs from Android's published code: durations keep
//! fractions of a millisecond (Android truncates them to `int`); the
//! spring back's velocity is the derivative of its cubic in px/s (Android's
//! `mCurrVelocity` there has the opposite sign and no time scale); an edge
//! reached with no overscroll room (`over` 0) stops there instead of
//! dividing by zero. `OverScroller` keeps Android's default flywheel: a
//! fling started while one runs in the same direction on both axes adds the
//! current velocity.
//!
//! `Scroller.startScroll` uses the viscous fluid interpolator
//! (`VISCOUS_FLUID_SCALE = 8`, normalised so it reaches 1 at 1) with the
//! default duration 250 ms; `Scroller.fling` uses the same spline; with
//! `flywheel` a fling in the same direction adds the current velocity.

use std::sync::OnceLock;
use std::time::Duration;

/// `ViewConfiguration.SCROLL_FRICTION`.
pub const SCROLL_FRICTION: f64 = 0.015;
/// `SensorManager.GRAVITY_EARTH`.
pub const GRAVITY_EARTH: f64 = 9.80665;
/// `INFLEXION`.
pub const INFLEXION: f64 = 0.35;
/// `START_TENSION`.
pub const START_TENSION: f64 = 0.5;
/// `END_TENSION`.
pub const END_TENSION: f64 = 1.0;
/// `NB_SAMPLES`.
pub const NB_SAMPLES: usize = 100;
/// `Scroller.DEFAULT_DURATION`.
pub const DEFAULT_DURATION: Duration = Duration::from_millis(250);
/// `VISCOUS_FLUID_SCALE`.
pub const VISCOUS_FLUID_SCALE: f64 = 8.0;

/// `DECELERATION_RATE = ln(0.78) / ln(0.9)`.
pub fn deceleration_rate() -> f64 {
    0.78_f64.ln() / 0.9_f64.ln()
}

/// `OverScroller.GRAVITY`: the deceleration (px/s²) past an edge and of
/// the spring back.
const GRAVITY: f64 = 2000.0;

/// The physical coefficient `computeDeceleration(0.84f)`:
/// `GRAVITY_EARTH × 39.37 (inch/meter) × ppi × 0.84`.
fn physical_coeff(px_per_dp: f64) -> f64 {
    let ppi = px_per_dp * 160.0;
    GRAVITY_EARTH * 39.37 * ppi * 0.84
}

/// `getSplineDeceleration(velocity)`.
fn spline_deceleration(velocity: f64, friction: f64, coeff: f64) -> f64 {
    (INFLEXION * velocity.abs() / (friction * coeff)).ln()
}

/// `getSplineFlingDistance(velocity)` in px.
fn spline_fling_distance(velocity: f64, friction: f64, coeff: f64) -> f64 {
    let l = spline_deceleration(velocity, friction, coeff);
    let decel_minus_one = deceleration_rate() - 1.0;
    friction * coeff * (deceleration_rate() / decel_minus_one * l).exp()
}

/// `getSplineFlingDuration(velocity)` in ms (not truncated to an `int`).
fn spline_fling_duration_ms(velocity: f64, friction: f64, coeff: f64) -> f64 {
    let l = spline_deceleration(velocity, friction, coeff);
    let decel_minus_one = deceleration_rate() - 1.0;
    1000.0 * (l / decel_minus_one).exp()
}

/// `SPLINE_POSITION` and `SPLINE_TIME` (`NB_SAMPLES + 1` entries each).
struct SplineTables {
    position: [f64; NB_SAMPLES + 1],
    time: [f64; NB_SAMPLES + 1],
}

/// The tables of the static initialiser, computed in `float` as it does:
/// for each sample `alpha = i / NB_SAMPLES`, bisection finds the parameter
/// of the cubic whose time (position) is `alpha` and stores the position
/// (time) there.
fn spline_tables() -> &'static SplineTables {
    static TABLES: OnceLock<SplineTables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let start_tension = START_TENSION as f32;
        let p1 = (START_TENSION * INFLEXION) as f32;
        let p2 = (1.0 - END_TENSION * (1.0 - INFLEXION)) as f32;
        let mut position = [0.0; NB_SAMPLES + 1];
        let mut time = [0.0; NB_SAMPLES + 1];
        let mut x_min = 0.0_f32;
        let mut y_min = 0.0_f32;
        for i in 0..NB_SAMPLES {
            let alpha = i as f32 / NB_SAMPLES as f32;

            let mut x_max = 1.0_f32;
            let mut x;
            let mut coef;
            // The loop ends within 30 halvings in float; the bound only
            // guards against a non-terminating bisection.
            let mut rounds = 0;
            loop {
                x = x_min + (x_max - x_min) / 2.0;
                coef = 3.0 * x * (1.0 - x);
                let tx = coef * ((1.0 - x) * p1 + x * p2) + x * x * x;
                rounds += 1;
                if (tx - alpha).abs() < 1e-5 || rounds > 100 {
                    break;
                }
                if tx > alpha {
                    x_max = x;
                } else {
                    x_min = x;
                }
            }
            position[i] = f64::from(coef * ((1.0 - x) * start_tension + x) + x * x * x);

            let mut y_max = 1.0_f32;
            let mut y;
            let mut rounds = 0;
            loop {
                y = y_min + (y_max - y_min) / 2.0;
                coef = 3.0 * y * (1.0 - y);
                let dy = coef * ((1.0 - y) * start_tension + y) + y * y * y;
                rounds += 1;
                if (dy - alpha).abs() < 1e-5 || rounds > 100 {
                    break;
                }
                if dy > alpha {
                    y_max = y;
                } else {
                    y_min = y;
                }
            }
            time[i] = f64::from(coef * ((1.0 - y) * p1 + y * p2) + y * y * y);
        }
        position[NB_SAMPLES] = 1.0;
        time[NB_SAMPLES] = 1.0;
        SplineTables { position, time }
    })
}

/// `Scroller.ViscousFluidInterpolator.viscousFluid` (not normalised).
fn viscous_fluid_raw(x: f64) -> f64 {
    let mut x = x * VISCOUS_FLUID_SCALE;
    if x < 1.0 {
        x -= 1.0 - (-x).exp();
    } else {
        let start = 0.367_879_441_17; // 1/e == exp(-1)
        x = 1.0 - (1.0 - x).exp();
        x = start + x * (1.0 - start);
    }
    x
}

/// The viscous fluid curve of `Scroller` (normalised: 0 → 0, 1 → 1).
pub fn viscous_fluid(t: f64) -> f64 {
    let normalize = 1.0 / viscous_fluid_raw(1.0);
    let offset = 1.0 - normalize * viscous_fluid_raw(1.0);
    let interpolated = normalize * viscous_fluid_raw(t);
    if interpolated > 0.0 {
        interpolated + offset
    } else {
        interpolated
    }
}

/// The stage of a `SplineOverScroller`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Stage {
    /// `SPLINE`: the fling (or a scroll).
    #[default]
    Spline,
    /// `CUBIC`: the spring back to an edge.
    Cubic,
    /// `BALLISTIC`: the overshoot past an edge.
    Ballistic,
}

/// `OverScroller`'s mode.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Mode {
    /// `SCROLL_MODE`: `startScroll`.
    #[default]
    Scroll,
    /// `FLING_MODE`: `fling` and `springBack`.
    Fling,
}

/// Android's `OverScroller` (two `SplineOverScroller`s, x and y).
///
/// As `new OverScroller(context)`, the flywheel is on: a fling started
/// while one runs in the same direction on both axes adds the current
/// velocity.
#[derive(Clone, Debug)]
pub struct OverScroller {
    px_per_dp: f64,
    friction: f64,
    state: [AxisState; 2],
    mode: Mode,
    flywheel: bool,
}

/// One axis's state (`SplineOverScroller`); times in milliseconds.
#[derive(Clone, Debug)]
struct AxisState {
    /// `mStart`.
    start: f64,
    /// `mCurrentPosition`.
    current: f64,
    /// `mFinal`.
    final_position: f64,
    /// `mVelocity` (px/s).
    velocity: f64,
    /// `mCurrVelocity` (px/s).
    current_velocity: f64,
    /// `mDeceleration` (px/s²).
    deceleration: f64,
    /// `mStartTime` (ms of the caller's clock; may lie before its zero).
    start_time: f64,
    /// `mDuration` (ms).
    duration: f64,
    /// `mSplineDuration` (ms).
    spline_duration: f64,
    /// `mSplineDistance`.
    spline_distance: f64,
    /// `mOver`.
    over: f64,
    /// `mFinished`.
    finished: bool,
    /// `mState`.
    stage: Stage,
}

impl Default for AxisState {
    fn default() -> AxisState {
        AxisState {
            start: 0.0,
            current: 0.0,
            final_position: 0.0,
            velocity: 0.0,
            current_velocity: 0.0,
            deceleration: 0.0,
            start_time: 0.0,
            duration: 0.0,
            spline_duration: 0.0,
            spline_distance: 0.0,
            over: 0.0,
            finished: true,
            stage: Stage::Spline,
        }
    }
}

/// `getDeceleration(velocity)`: against the motion.
fn edge_deceleration(velocity: f64) -> f64 {
    if velocity > 0.0 { -GRAVITY } else { GRAVITY }
}

/// Java's `Math.signum`: 0 for 0 (Rust's `signum` gives ±1).
trait JavaSignum {
    fn java_signum(self) -> f64;
}

impl JavaSignum for f64 {
    fn java_signum(self) -> f64 {
        if self == 0.0 || self.is_nan() {
            self
        } else {
            self.signum()
        }
    }
}

fn millis(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

/// The physics an axis needs from its scroller.
#[derive(Clone, Copy)]
struct Physics {
    friction: f64,
    coeff: f64,
}

impl Physics {
    fn distance(self, velocity: f64) -> f64 {
        spline_fling_distance(velocity, self.friction, self.coeff)
    }

    fn duration_ms(self, velocity: f64) -> f64 {
        spline_fling_duration_ms(velocity, self.friction, self.coeff)
    }
}

impl AxisState {
    fn start_scroll(&mut self, now: f64, start: f64, distance: f64, duration: f64) {
        self.finished = false;
        self.start = start;
        self.current = start;
        self.final_position = start + distance;
        self.start_time = now;
        self.duration = duration;
        self.deceleration = 0.0;
        self.velocity = 0.0;
        self.current_velocity = 0.0;
        self.stage = Stage::Spline;
    }

    fn finish(&mut self) {
        self.current = self.final_position;
        self.finished = true;
    }

    fn springback(&mut self, now: f64, start: f64, min: f64, max: f64) -> bool {
        self.finished = true;
        self.start = start;
        self.current = start;
        self.final_position = start;
        self.velocity = 0.0;
        self.current_velocity = 0.0;
        self.start_time = now;
        self.duration = 0.0;
        if start < min {
            self.start_springback(start, min);
        } else if start > max {
            self.start_springback(start, max);
        }
        !self.finished
    }

    /// `startSpringback(start, end, velocity)` (the velocity is unused, as
    /// in Android): the cubic from `start` to `end`.
    fn start_springback(&mut self, start: f64, end: f64) {
        // start_time has been set.
        self.finished = false;
        self.stage = Stage::Cubic;
        self.start = start;
        self.current = start;
        self.final_position = end;
        let delta = start - end;
        self.deceleration = edge_deceleration(delta);
        // Only the sign is used.
        self.velocity = -delta;
        self.over = delta.abs();
        self.duration = 1000.0 * (-2.0 * delta / self.deceleration).max(0.0).sqrt();
    }

    #[allow(clippy::too_many_arguments)]
    fn fling(
        &mut self,
        physics: Physics,
        now: f64,
        start: f64,
        velocity: f64,
        min: f64,
        max: f64,
        over: f64,
    ) {
        self.over = over;
        self.finished = false;
        self.velocity = velocity;
        self.current_velocity = velocity;
        self.duration = 0.0;
        self.spline_duration = 0.0;
        self.start_time = now;
        self.start = start;
        self.current = start;

        if start > max || start < min {
            self.start_after_edge(physics, now, start, min, max, velocity);
            return;
        }

        self.stage = Stage::Spline;
        let mut total_distance = 0.0;
        if velocity != 0.0 {
            self.duration = physics.duration_ms(velocity);
            self.spline_duration = self.duration;
            total_distance = physics.distance(velocity);
        }

        self.spline_distance = total_distance * velocity.java_signum();
        self.final_position = start + self.spline_distance;

        // Clamp to a valid final position.
        if self.final_position < min {
            self.adjust_duration(self.start, self.final_position, min);
            self.final_position = min;
        }
        if self.final_position > max {
            self.adjust_duration(self.start, self.final_position, max);
            self.final_position = max;
        }
    }

    /// `adjustDuration`: the time the spline takes to cover the clamped
    /// distance.
    fn adjust_duration(&mut self, start: f64, old_final: f64, new_final: f64) {
        let old_distance = old_final - start;
        let new_distance = new_final - start;
        if old_distance == 0.0 {
            return;
        }
        let x = (new_distance / old_distance).abs();
        let index = (NB_SAMPLES as f64 * x) as usize;
        if index < NB_SAMPLES {
            let tables = spline_tables();
            let x_inf = index as f64 / NB_SAMPLES as f64;
            let x_sup = (index + 1) as f64 / NB_SAMPLES as f64;
            let t_inf = tables.time[index];
            let t_sup = tables.time[index + 1];
            let time_coef = t_inf + (x - x_inf) / (x_sup - x_inf) * (t_sup - t_inf);
            self.duration *= time_coef;
        }
    }

    /// `fitOnBounceCurve`: starts the ballistic motion as if it had left the
    /// edge earlier.
    fn fit_on_bounce_curve(&mut self, start: f64, end: f64, velocity: f64) {
        // Simulate a bounce that started from the edge.
        let duration_to_apex = -velocity / self.deceleration;
        let velocity_squared = velocity * velocity;
        let distance_to_apex = velocity_squared / 2.0 / self.deceleration.abs();
        let distance_to_edge = (end - start).abs();
        let total_duration =
            (2.0 * (distance_to_apex + distance_to_edge) / self.deceleration.abs()).sqrt();
        self.start_time -= 1000.0 * (total_duration - duration_to_apex);
        self.start = end;
        self.current = end;
        self.velocity = -self.deceleration * total_duration;
    }

    fn start_bounce_after_edge(&mut self, start: f64, end: f64, velocity: f64) {
        self.deceleration = edge_deceleration(if velocity == 0.0 {
            start - end
        } else {
            velocity
        });
        self.fit_on_bounce_curve(start, end, velocity);
        self.on_edge_reached();
    }

    fn start_after_edge(
        &mut self,
        physics: Physics,
        now: f64,
        start: f64,
        min: f64,
        max: f64,
        velocity: f64,
    ) {
        if start > min && start < max {
            log::error!("OverScroller: start_after_edge called from a valid position");
            self.finished = true;
            return;
        }
        let positive = start > max;
        let edge = if positive { max } else { min };
        let over_distance = start - edge;
        let keep_increasing = over_distance * velocity >= 0.0;
        if keep_increasing {
            // A bounce or a return to the boundary, depending on velocity.
            self.start_bounce_after_edge(start, edge, velocity);
        } else {
            let total_distance = physics.distance(velocity);
            if total_distance > over_distance.abs() {
                let (min, max) = if positive { (min, start) } else { (start, max) };
                let over = self.over;
                self.fling(physics, now, start, velocity, min, max, over);
            } else {
                self.start_springback(start, edge);
            }
        }
    }

    fn notify_edge_reached(&mut self, physics: Physics, now: f64, start: f64, end: f64, over: f64) {
        // The stage detects successive notifications.
        if self.stage == Stage::Spline {
            self.over = over;
            self.start_time = now;
            // The current velocity makes the distance to the edge grow, so
            // start_after_edge does not start a new fling.
            let velocity = self.current_velocity;
            self.start_after_edge(physics, now, start, end, end, velocity);
        }
    }

    /// `onEdgeReached`: start, velocity and start time are those at the
    /// edge; overshoot by at most `over` with the edge deceleration (or a
    /// stronger one), then come back.
    fn on_edge_reached(&mut self) {
        let velocity_squared = self.velocity * self.velocity;
        let mut distance = velocity_squared / (2.0 * self.deceleration.abs());
        let sign = self.velocity.java_signum();

        if distance > self.over {
            if self.over > 0.0 {
                // The default deceleration does not stop the motion within
                // the overscroll distance.
                self.deceleration = -sign * velocity_squared / (2.0 * self.over);
                distance = self.over;
            } else {
                // No room to overshoot: stop at the edge at once.
                distance = 0.0;
                self.velocity = 0.0;
            }
        }

        self.over = distance;
        self.stage = Stage::Ballistic;
        self.final_position = self.start
            + if self.velocity > 0.0 {
                distance
            } else {
                -distance
            };
        self.duration = if self.velocity == 0.0 {
            0.0
        } else {
            -(1000.0 * self.velocity / self.deceleration)
        };
    }

    /// `continueWhenFinished`: the next stage, or false at the end.
    fn continue_when_finished(&mut self, now: f64) -> bool {
        match self.stage {
            Stage::Spline => {
                // Duration from start to null velocity.
                if self.duration < self.spline_duration {
                    // The animation was clamped: the edge is reached.
                    self.start = self.final_position;
                    self.current = self.final_position;
                    self.velocity = self.current_velocity;
                    self.deceleration = edge_deceleration(self.velocity);
                    self.start_time += self.duration;
                    self.on_edge_reached();
                } else {
                    // A normal stop.
                    return false;
                }
            }
            Stage::Ballistic => {
                self.start_time += self.duration;
                let (from, to) = (self.final_position, self.start);
                self.start_springback(from, to);
            }
            Stage::Cubic => return false,
        }
        self.update(now);
        true
    }

    /// `update()`: false once the stage's time is over.
    fn update(&mut self, now: f64) -> bool {
        let current_time = now - self.start_time;

        if current_time == 0.0 {
            // Still going if the duration is not zero.
            return self.duration > 0.0;
        }
        if current_time > self.duration {
            return false;
        }

        let distance = match self.stage {
            Stage::Spline => {
                let t = (current_time / self.spline_duration).max(0.0);
                let index = (NB_SAMPLES as f64 * t) as usize;
                let mut distance_coef = 1.0;
                let mut velocity_coef = 0.0;
                if index < NB_SAMPLES {
                    let tables = spline_tables();
                    let t_inf = index as f64 / NB_SAMPLES as f64;
                    let t_sup = (index + 1) as f64 / NB_SAMPLES as f64;
                    let d_inf = tables.position[index];
                    let d_sup = tables.position[index + 1];
                    velocity_coef = (d_sup - d_inf) / (t_sup - t_inf);
                    distance_coef = d_inf + (t - t_inf) * velocity_coef;
                }
                self.current_velocity =
                    velocity_coef * self.spline_distance / self.spline_duration * 1000.0;
                distance_coef * self.spline_distance
            }
            Stage::Ballistic => {
                let t = current_time / 1000.0;
                self.current_velocity = self.velocity + self.deceleration * t;
                self.velocity * t + self.deceleration * t * t / 2.0
            }
            Stage::Cubic => {
                let t = current_time / self.duration;
                let t2 = t * t;
                let sign = self.velocity.java_signum();
                // The derivative of the position, in px/s.
                self.current_velocity = sign * self.over * 6.0 * (t - t2) * 1000.0 / self.duration;
                sign * self.over * (3.0 * t2 - 2.0 * t * t2)
            }
        };

        self.current = self.start + distance;
        true
    }

    fn update_scroll(&mut self, q: f64) {
        self.current = self.start + q * (self.final_position - self.start);
    }
}

impl OverScroller {
    /// A finished scroller for a screen with `px_per_dp` logical pixels per
    /// dp (the physical coefficient's ppi is `160 × px_per_dp`).
    pub fn new(px_per_dp: f32) -> OverScroller {
        OverScroller {
            px_per_dp: f64::from(px_per_dp),
            friction: SCROLL_FRICTION,
            state: [AxisState::default(), AxisState::default()],
            mode: Mode::Scroll,
            flywheel: true,
        }
    }

    /// `setFriction` (default [`SCROLL_FRICTION`]).
    pub fn set_friction(&mut self, friction: f64) {
        self.friction = friction;
    }

    fn physics(&self) -> Physics {
        Physics {
            friction: self.friction,
            coeff: physical_coeff(self.px_per_dp),
        }
    }

    /// `fling(startX, startY, velocityX, velocityY, minX, maxX, minY, maxY,
    /// overX, overY)` at `now`; velocities in px/s.
    pub fn fling(
        &mut self,
        now: Duration,
        start: (f64, f64),
        velocity: (f64, f64),
        min: (f64, f64),
        max: (f64, f64),
        over: (f64, f64),
    ) {
        let (mut velocity_x, mut velocity_y) = velocity;
        // Continue a fling in the same direction.
        if self.flywheel && !self.is_finished() {
            let old_velocity_x = self.state[0].current_velocity;
            let old_velocity_y = self.state[1].current_velocity;
            if velocity_x.java_signum() == old_velocity_x.java_signum()
                && velocity_y.java_signum() == old_velocity_y.java_signum()
            {
                velocity_x += old_velocity_x;
                velocity_y += old_velocity_y;
            }
        }
        self.mode = Mode::Fling;
        let physics = self.physics();
        let now = millis(now);
        self.state[0].fling(physics, now, start.0, velocity_x, min.0, max.0, over.0);
        self.state[1].fling(physics, now, start.1, velocity_y, min.1, max.1, over.1);
    }

    /// `startScroll(startX, startY, dx, dy, duration)` at `now` (the
    /// viscous fluid interpolator).
    pub fn start_scroll(
        &mut self,
        now: Duration,
        start: (f64, f64),
        delta: (f64, f64),
        duration: Duration,
    ) {
        self.mode = Mode::Scroll;
        let now = millis(now);
        let duration = millis(duration);
        self.state[0].start_scroll(now, start.0, delta.0, duration);
        self.state[1].start_scroll(now, start.1, delta.1, duration);
    }

    /// `springBack(startX, startY, minX, maxX, minY, maxY)` at `now`:
    /// whether a spring-back started (the start was out of bounds).
    pub fn spring_back(
        &mut self,
        now: Duration,
        start: (f64, f64),
        min: (f64, f64),
        max: (f64, f64),
    ) -> bool {
        self.mode = Mode::Fling;
        let now = millis(now);
        // Both axes, no short-circuit.
        let x = self.state[0].springback(now, start.0, min.0, max.0);
        let y = self.state[1].springback(now, start.1, min.1, max.1);
        x || y
    }

    /// `computeScrollOffset()` at `now`: updates the current position;
    /// false once finished.
    pub fn compute_scroll_offset(&mut self, now: Duration) -> bool {
        if self.is_finished() {
            return false;
        }
        let now = millis(now);
        match self.mode {
            Mode::Scroll => {
                let elapsed = now - self.state[0].start_time;
                let duration = self.state[0].duration;
                if elapsed < duration {
                    let q = viscous_fluid((elapsed / duration).max(0.0));
                    self.state[0].update_scroll(q);
                    self.state[1].update_scroll(q);
                } else {
                    self.abort_animation();
                }
            }
            Mode::Fling => {
                for axis in 0..2 {
                    let state = &mut self.state[axis];
                    if !state.finished && !state.update(now) && !state.continue_when_finished(now) {
                        state.finish();
                    }
                }
            }
        }
        true
    }

    /// `getCurrX`, `getCurrY`.
    pub fn current(&self) -> (f64, f64) {
        (self.state[0].current, self.state[1].current)
    }

    /// `getFinalX`, `getFinalY`.
    pub fn final_position(&self) -> (f64, f64) {
        (self.state[0].final_position, self.state[1].final_position)
    }

    /// `getCurrVelocity`: the magnitude of the current velocity (px/s).
    pub fn current_velocity(&self) -> f64 {
        self.state[0]
            .current_velocity
            .hypot(self.state[1].current_velocity)
    }

    /// `isFinished`.
    pub fn is_finished(&self) -> bool {
        self.state[0].finished && self.state[1].finished
    }

    /// `forceFinished(finished)`.
    pub fn force_finished(&mut self, finished: bool) {
        self.state[0].finished = finished;
        self.state[1].finished = finished;
    }

    /// `abortAnimation`: jumps to the final position and finishes.
    pub fn abort_animation(&mut self) {
        self.state[0].finish();
        self.state[1].finish();
    }

    /// `isOverScrolled`.
    pub fn is_over_scrolled(&self) -> bool {
        self.state
            .iter()
            .any(|axis| !axis.finished && axis.stage != Stage::Spline)
    }

    /// `notifyHorizontalEdgeReached(startX, finalX, overX)`.
    pub fn notify_horizontal_edge_reached(
        &mut self,
        now: Duration,
        start: f64,
        end: f64,
        over: f64,
    ) {
        let physics = self.physics();
        self.state[0].notify_edge_reached(physics, millis(now), start, end, over);
    }

    /// `notifyVerticalEdgeReached(startY, finalY, overY)`.
    pub fn notify_vertical_edge_reached(&mut self, now: Duration, start: f64, end: f64, over: f64) {
        let physics = self.physics();
        self.state[1].notify_edge_reached(physics, millis(now), start, end, over);
    }

    /// The distance a fling at `velocity` (px/s) travels without edges.
    pub fn spline_fling_distance(&self, velocity: f64) -> f64 {
        if velocity == 0.0 {
            return 0.0;
        }
        self.physics().distance(velocity)
    }

    /// The duration of a fling at `velocity` (px/s) without edges.
    pub fn spline_fling_duration(&self, velocity: f64) -> Duration {
        if velocity == 0.0 {
            return Duration::ZERO;
        }
        duration_from_ms(self.physics().duration_ms(velocity))
    }
}

/// A non-negative, finite number of milliseconds as a `Duration`.
fn duration_from_ms(ms: f64) -> Duration {
    if ms.is_finite() && ms > 0.0 {
        Duration::from_secs_f64(ms / 1000.0)
    } else {
        Duration::ZERO
    }
}

/// `Scroller`'s mode.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ScrollerMode {
    Scroll,
    Fling,
}

/// Android's `Scroller`.
#[derive(Clone, Debug)]
pub struct Scroller {
    px_per_dp: f64,
    friction: f64,
    flywheel: bool,
    start: (f64, f64),
    current: (f64, f64),
    final_position: (f64, f64),
    /// `mStartTime` (ms).
    start_time: f64,
    /// `mDuration` (ms).
    duration: f64,
    /// `mVelocity` (px/s).
    velocity: f64,
    /// `mCurrVelocity` (px/s).
    current_velocity: f64,
    /// `mDistance`.
    distance: f64,
    min: (f64, f64),
    max: (f64, f64),
    mode: ScrollerMode,
    finished: bool,
}

impl Scroller {
    /// A finished scroller (`new Scroller(context, null, flywheel)`).
    pub fn new(px_per_dp: f32, flywheel: bool) -> Scroller {
        Scroller {
            px_per_dp: f64::from(px_per_dp),
            friction: SCROLL_FRICTION,
            flywheel,
            start: (0.0, 0.0),
            current: (0.0, 0.0),
            final_position: (0.0, 0.0),
            start_time: 0.0,
            duration: 0.0,
            velocity: 0.0,
            current_velocity: 0.0,
            distance: 0.0,
            min: (f64::MIN, f64::MIN),
            max: (f64::MAX, f64::MAX),
            mode: ScrollerMode::Scroll,
            finished: true,
        }
    }

    fn physics(&self) -> Physics {
        Physics {
            friction: self.friction,
            coeff: physical_coeff(self.px_per_dp),
        }
    }

    /// `mDeceleration = computeDeceleration(ViewConfiguration.getScrollFriction())`.
    fn deceleration(&self) -> f64 {
        GRAVITY_EARTH * 39.37 * self.px_per_dp * 160.0 * self.friction
    }

    /// `startScroll(startX, startY, dx, dy, duration)` at `now`.
    pub fn start_scroll(
        &mut self,
        now: Duration,
        start: (f64, f64),
        delta: (f64, f64),
        duration: Duration,
    ) {
        self.mode = ScrollerMode::Scroll;
        self.finished = false;
        self.duration = millis(duration);
        self.start_time = millis(now);
        self.start = start;
        self.final_position = (start.0 + delta.0, start.1 + delta.1);
    }

    /// `fling(startX, startY, velocityX, velocityY, minX, maxX, minY, maxY)`
    /// at `now` (velocities in px/s; the end clamped to the bounds).
    pub fn fling(
        &mut self,
        now: Duration,
        start: (f64, f64),
        velocity: (f64, f64),
        min: (f64, f64),
        max: (f64, f64),
    ) {
        let (mut velocity_x, mut velocity_y) = velocity;
        // Continue a scroll or fling in progress.
        if self.flywheel && !self.finished {
            let old_velocity = self.current_velocity(now);
            let dx = self.final_position.0 - self.start.0;
            let dy = self.final_position.1 - self.start.1;
            let hyp = dx.hypot(dy);
            if hyp > 0.0 {
                let old_velocity_x = dx / hyp * old_velocity;
                let old_velocity_y = dy / hyp * old_velocity;
                if velocity_x.java_signum() == old_velocity_x.java_signum()
                    && velocity_y.java_signum() == old_velocity_y.java_signum()
                {
                    velocity_x += old_velocity_x;
                    velocity_y += old_velocity_y;
                }
            }
        }

        self.mode = ScrollerMode::Fling;
        self.finished = false;

        let physics = self.physics();
        let velocity = velocity_x.hypot(velocity_y);
        self.velocity = velocity;
        self.current_velocity = velocity;
        self.duration = if velocity == 0.0 {
            0.0
        } else {
            physics.duration_ms(velocity)
        };
        self.start_time = millis(now);
        self.start = start;

        let coeff_x = if velocity == 0.0 {
            1.0
        } else {
            velocity_x / velocity
        };
        let coeff_y = if velocity == 0.0 {
            1.0
        } else {
            velocity_y / velocity
        };

        let total_distance = if velocity == 0.0 {
            0.0
        } else {
            physics.distance(velocity)
        };
        self.distance = total_distance * velocity.java_signum();
        self.min = min;
        self.max = max;

        let final_x = start.0 + total_distance * coeff_x;
        let final_y = start.1 + total_distance * coeff_y;
        // Clamp to the bounds (max first, then min, as Java does).
        self.final_position = (final_x.min(max.0).max(min.0), final_y.min(max.1).max(min.1));
    }

    /// `computeScrollOffset()` at `now`.
    pub fn compute_scroll_offset(&mut self, now: Duration) -> bool {
        if self.finished {
            return false;
        }
        let time_passed = millis(now) - self.start_time;
        if time_passed < self.duration {
            match self.mode {
                ScrollerMode::Scroll => {
                    let x = viscous_fluid((time_passed / self.duration).max(0.0));
                    self.current = (
                        self.start.0 + x * (self.final_position.0 - self.start.0),
                        self.start.1 + x * (self.final_position.1 - self.start.1),
                    );
                }
                ScrollerMode::Fling => {
                    let t = (time_passed / self.duration).max(0.0);
                    let index = (NB_SAMPLES as f64 * t) as usize;
                    let mut distance_coef = 1.0;
                    let mut velocity_coef = 0.0;
                    if index < NB_SAMPLES {
                        let tables = spline_tables();
                        let t_inf = index as f64 / NB_SAMPLES as f64;
                        let t_sup = (index + 1) as f64 / NB_SAMPLES as f64;
                        let d_inf = tables.position[index];
                        let d_sup = tables.position[index + 1];
                        velocity_coef = (d_sup - d_inf) / (t_sup - t_inf);
                        distance_coef = d_inf + (t - t_inf) * velocity_coef;
                    }
                    self.current_velocity = velocity_coef * self.distance / self.duration * 1000.0;

                    let x = self.start.0 + distance_coef * (self.final_position.0 - self.start.0);
                    let y = self.start.1 + distance_coef * (self.final_position.1 - self.start.1);
                    self.current = (
                        x.min(self.max.0).max(self.min.0),
                        y.min(self.max.1).max(self.min.1),
                    );
                    if self.current == self.final_position {
                        self.finished = true;
                    }
                }
            }
        } else {
            self.current = self.final_position;
            self.finished = true;
        }
        true
    }

    /// `getCurrX`, `getCurrY`.
    pub fn current(&self) -> (f64, f64) {
        self.current
    }

    /// `getFinalX`, `getFinalY`.
    pub fn final_position(&self) -> (f64, f64) {
        self.final_position
    }

    /// `getCurrVelocity` (px/s).
    pub fn current_velocity(&self, now: Duration) -> f64 {
        match self.mode {
            ScrollerMode::Fling => self.current_velocity,
            ScrollerMode::Scroll => {
                let time_passed = millis(now) - self.start_time;
                self.velocity - self.deceleration() * time_passed / 2000.0
            }
        }
    }

    /// `isFinished`.
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// `forceFinished`.
    pub fn force_finished(&mut self, finished: bool) {
        self.finished = finished;
    }

    /// `abortAnimation`.
    pub fn abort_animation(&mut self) {
        self.current = self.final_position;
        self.finished = true;
    }

    /// `extendDuration(extend)`.
    pub fn extend_duration(&mut self, now: Duration, extend: Duration) {
        let passed = millis(now) - self.start_time;
        self.duration = passed + millis(extend);
        self.finished = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The spline of the published static initialiser, solved in f64 by
    /// bisection on its parameter: (time, position) at parameter u.
    fn spline(u: f64) -> (f64, f64) {
        let p1 = START_TENSION * INFLEXION;
        let p2 = 1.0 - END_TENSION * (1.0 - INFLEXION);
        let coef = 3.0 * u * (1.0 - u);
        let time = coef * ((1.0 - u) * p1 + u * p2) + u * u * u;
        let position = coef * ((1.0 - u) * START_TENSION + u) + u * u * u;
        (time, position)
    }

    fn solve(target: f64, pick: impl Fn((f64, f64)) -> f64) -> f64 {
        let (mut low, mut high) = (0.0, 1.0);
        for _ in 0..100 {
            let mid = (low + high) / 2.0;
            if pick(spline(mid)) < target {
                low = mid;
            } else {
                high = mid;
            }
        }
        (low + high) / 2.0
    }

    #[test]
    fn spline_tables_match_the_published_spline() {
        let tables = spline_tables();
        assert_eq!(tables.position[NB_SAMPLES], 1.0);
        assert_eq!(tables.time[NB_SAMPLES], 1.0);
        for i in 0..NB_SAMPLES {
            let alpha = i as f64 / NB_SAMPLES as f64;
            // SPLINE_POSITION[i]: the position where the time is alpha.
            let u = solve(alpha, |(time, _)| time);
            assert!(
                (tables.position[i] - spline(u).1).abs() < 1e-4,
                "position[{i}]"
            );
            // SPLINE_TIME[i]: the time where the position is alpha.
            let u = solve(alpha, |(_, position)| position);
            assert!((tables.time[i] - spline(u).0).abs() < 1e-4, "time[{i}]");
            assert!(tables.position[i + 1] >= tables.position[i]);
            assert!(tables.time[i + 1] >= tables.time[i]);
        }
    }
}
