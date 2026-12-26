// HyperTK, no upstream counterpart (Android's VelocityTracker algorithms).
//
// Android's native implementation (frameworks/native/libs/input/
// VelocityTracker.cpp) is not in the local AOSP trees, so this file is
// written from the algorithms as the Java documentation of
// frameworks/base/core/java/android/view/VelocityTracker.java
// (android17-qpr2-release, Apache-2.0) and the published descriptions
// state them:
//
// - LSQ2: a least-squares fit of a polynomial of degree 2 (x(t) = b0 + b1·t
//   + b2·t², t relative to the newest sample) to the samples of the last
//   100 ms (`HORIZON`), at most 20 of them (`HISTORY_SIZE`), unweighted;
//   the velocity is b1. With two samples the fit is linear, with one the
//   velocity is zero.
// - Impulse: the work-energy estimate. Each segment between two samples
//   adds the work that changes the kinetic energy from the current estimate
//   to the segment's velocity; the velocity is `sign(E)·sqrt(2|E|)`, the
//   first segment counting half (it starts from rest).
// - A pointer that has not moved for 40 ms (`ASSUME_POINTER_STOPPED_TIME`)
//   is taken as stopped: its history is cleared at the next sample or at
//   `Up`.
//
// The constants keep Android's names and values.
//
// Moved here from hypertk-input in fleet 3 (hypertk-input re-exports it);
// `add_movement` reads events through the `MotionInput` trait instead of
// `hypertk_input::MotionEvent`.

//! Velocity tracking (Android's `VelocityTracker`).

use std::collections::VecDeque;
use std::time::Duration;

#[cfg(feature = "toolkit")]
use crate::motion::{MotionAction, MotionInput};

/// Samples older than this before the newest are ignored (`HORIZON`).
const HORIZON: Duration = Duration::from_millis(100);
/// Samples kept per pointer (`HISTORY_SIZE`).
const HISTORY_SIZE: usize = 20;
/// A gap longer than this means the pointer stopped
/// (`ASSUME_POINTER_STOPPED_TIME`).
const ASSUME_POINTER_STOPPED_TIME: Duration = Duration::from_millis(40);

/// The estimation strategy.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Strategy {
    /// Least squares, degree 2 (Android's default for most axes).
    #[default]
    Lsq2,
    /// The impulse strategy (Android's default since 13 for x/y).
    Impulse,
}

/// One position sample.
#[derive(Clone, Copy, Debug)]
struct Sample {
    time: Duration,
    x: f32,
    y: f32,
}

/// Tracks the velocity of pointers (Android's `VelocityTracker`).
#[derive(Clone, Debug)]
pub struct VelocityTracker {
    strategy: Strategy,
    /// Per pointer id: the samples, oldest first.
    pointers: Vec<(i32, VecDeque<Sample>)>,
}

impl VelocityTracker {
    /// A tracker.
    pub fn new(strategy: Strategy) -> VelocityTracker {
        VelocityTracker {
            strategy,
            pointers: Vec::new(),
        }
    }

    /// Adds every pointer of a motion event (`Down` clears the history,
    /// `Up` and `Cancel` are not movements). With the `toolkit` feature;
    /// `hypertk_input::MotionEvent` implements [`MotionInput`].
    #[cfg(feature = "toolkit")]
    pub fn add_movement<E: MotionInput + ?Sized>(&mut self, event: &E) {
        match event.action() {
            MotionAction::Down => {
                self.clear();
                for p in event.pointers() {
                    self.add_point(p.id, event.time(), p.position.x, p.position.y);
                }
            }
            MotionAction::PointerDown => {
                if let Some(p) = event.pointers().get(event.action_index()) {
                    self.forget(p.id);
                }
                for p in event.pointers() {
                    self.add_point(p.id, event.time(), p.position.x, p.position.y);
                }
            }
            MotionAction::Move | MotionAction::HoverMove | MotionAction::HoverEnter => {
                for p in event.pointers() {
                    self.add_point(p.id, event.time(), p.position.x, p.position.y);
                }
            }
            MotionAction::Up | MotionAction::PointerUp => {
                // Not a movement; a pointer that rested before lifting has
                // no velocity left.
                for p in event.pointers() {
                    self.stop_if_rested(p.id, event.time());
                }
            }
            MotionAction::Cancel
            | MotionAction::HoverExit
            | MotionAction::Scroll
            | MotionAction::ButtonPress
            | MotionAction::ButtonRelease => {}
        }
    }

    /// Adds one sample of pointer `id`.
    pub fn add_point(&mut self, id: i32, time: Duration, x: f32, y: f32) {
        let samples = match self.pointers.iter().position(|(pid, _)| *pid == id) {
            Some(index) => &mut self.pointers[index].1,
            None => {
                self.pointers.push((id, VecDeque::new()));
                &mut self.pointers.last_mut().expect("just pushed").1
            }
        };
        if let Some(last) = samples.back() {
            if time < last.time {
                // Out of order: start over rather than fit garbage.
                samples.clear();
            } else if time - last.time > ASSUME_POINTER_STOPPED_TIME {
                samples.clear();
            } else if time == last.time {
                // Same timestamp: the newer position replaces the older.
                samples.pop_back();
            }
        }
        samples.push_back(Sample { time, x, y });
        while samples.len() > HISTORY_SIZE {
            samples.pop_front();
        }
    }

    /// The velocity of pointer `id` in logical pixels per second, each
    /// component clamped to ±`max` (`computeCurrentVelocity(1000, max)`).
    pub fn velocity(&self, id: i32, max: f32) -> (f32, f32) {
        let Some((_, samples)) = self.pointers.iter().find(|(pid, _)| *pid == id) else {
            return (0.0, 0.0);
        };
        let Some(newest) = samples.back() else {
            return (0.0, 0.0);
        };
        let window: Vec<Sample> = samples
            .iter()
            .filter(|s| newest.time - s.time <= HORIZON)
            .copied()
            .collect();
        // Times in seconds relative to the newest sample (≤ 0).
        let t: Vec<f64> = window
            .iter()
            .map(|s| -((newest.time - s.time).as_secs_f64()))
            .collect();
        let xs: Vec<f64> = window.iter().map(|s| f64::from(s.x)).collect();
        let ys: Vec<f64> = window.iter().map(|s| f64::from(s.y)).collect();
        let (vx, vy) = match self.strategy {
            Strategy::Lsq2 => (lsq_velocity(&t, &xs, 2), lsq_velocity(&t, &ys, 2)),
            Strategy::Impulse => (impulse_velocity(&t, &xs), impulse_velocity(&t, &ys)),
        };
        let max = f64::from(max.abs());
        (vx.clamp(-max, max) as f32, vy.clamp(-max, max) as f32)
    }

    /// Forgets everything.
    pub fn clear(&mut self) {
        self.pointers.clear();
    }

    /// Forgets one pointer (a recogniser whose finger lifted drops its
    /// history, so the tracker holds only the fingers that are down).
    pub(crate) fn forget(&mut self, id: i32) {
        self.pointers.retain(|(pid, _)| *pid != id);
    }

    /// The number of pointers with a history.
    #[cfg(test)]
    pub(crate) fn pointer_count(&self) -> usize {
        self.pointers.len()
    }

    /// Clears a pointer's history when it rested longer than
    /// `ASSUME_POINTER_STOPPED_TIME` before `time`.
    #[cfg(feature = "toolkit")]
    fn stop_if_rested(&mut self, id: i32, time: Duration) {
        if let Some((_, samples)) = self.pointers.iter_mut().find(|(pid, _)| *pid == id)
            && let Some(last) = samples.back()
            && time.saturating_sub(last.time) > ASSUME_POINTER_STOPPED_TIME
        {
            samples.clear();
        }
    }
}

/// The derivative at t = 0 of the least-squares polynomial of `degree`
/// (lowered to the number of samples − 1) through `(t, x)`.
fn lsq_velocity(t: &[f64], x: &[f64], degree: usize) -> f64 {
    let n = t.len();
    if n < 2 {
        return 0.0;
    }
    let degree = degree.min(n - 1);
    let m = degree + 1;
    // Normal equations AᵀA·b = Aᵀx with A[i][j] = t_i^j.
    let mut ata = [[0.0f64; 3]; 3];
    let mut atx = [0.0f64; 3];
    for (&ti, &xi) in t.iter().zip(x) {
        let powers = [1.0, ti, ti * ti];
        for r in 0..m {
            for c in 0..m {
                ata[r][c] += powers[r] * powers[c];
            }
            atx[r] += powers[r] * xi;
        }
    }
    match solve(&mut ata, &mut atx, m) {
        Some(b) => b[1],
        // Degenerate (all samples at one time): fall back to a line.
        None if degree > 1 => lsq_velocity(t, x, 1),
        None => 0.0,
    }
}

/// Solves the `m`×`m` system in place with Gaussian elimination and
/// partial pivoting.
fn solve(a: &mut [[f64; 3]; 3], b: &mut [f64; 3], m: usize) -> Option<[f64; 3]> {
    for col in 0..m {
        let pivot = (col..m).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        if a[pivot][col].abs() < 1e-12 {
            return None;
        }
        a.swap(col, pivot);
        b.swap(col, pivot);
        for row in col + 1..m {
            let factor = a[row][col] / a[col][col];
            let pivot_row = a[col];
            for (k, value) in a[row].iter_mut().enumerate().take(m).skip(col) {
                *value -= factor * pivot_row[k];
            }
            b[row] -= factor * b[col];
        }
    }
    let mut out = [0.0f64; 3];
    for row in (0..m).rev() {
        let mut sum = b[row];
        for k in row + 1..m {
            sum -= a[row][k] * out[k];
        }
        out[row] = sum / a[row][row];
    }
    Some(out)
}

/// The impulse strategy over samples ordered oldest first.
fn impulse_velocity(t: &[f64], x: &[f64]) -> f64 {
    let n = t.len();
    if n < 2 {
        return 0.0;
    }
    if n == 2 {
        let dt = t[1] - t[0];
        return if dt > 0.0 { (x[1] - x[0]) / dt } else { 0.0 };
    }
    let mut work = 0.0f64;
    let mut first = true;
    for i in 1..n {
        let dt = t[i] - t[i - 1];
        if dt <= 0.0 {
            continue;
        }
        let v_prev = kinetic_energy_to_velocity(work);
        let v_curr = (x[i] - x[i - 1]) / dt;
        work += (v_curr - v_prev) * v_curr.abs();
        if first {
            // The first segment starts from rest: E = v²/2.
            work *= 0.5;
            first = false;
        }
    }
    kinetic_energy_to_velocity(work)
}

/// `sign(E)·sqrt(2|E|)` (unit mass).
fn kinetic_energy_to_velocity(work: f64) -> f64 {
    work.signum() * (2.0 * work.abs()).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    #[test]
    fn constant_velocity_is_exact_for_both_strategies() {
        for strategy in [Strategy::Lsq2, Strategy::Impulse] {
            let mut tracker = VelocityTracker::new(strategy);
            // 500 px/s in x, -250 px/s in y, a sample every 8 ms.
            for i in 0..10u64 {
                let t = i * 8;
                tracker.add_point(0, ms(t), 0.5 * t as f32, -0.25 * t as f32);
            }
            let (vx, vy) = tracker.velocity(0, 8000.0);
            assert!((vx - 500.0).abs() < 0.01, "{strategy:?}: vx {vx}");
            assert!((vy + 250.0).abs() < 0.01, "{strategy:?}: vy {vy}");
        }
    }

    #[test]
    fn lsq2_follows_acceleration() {
        // x = 10 + 2000·t + 20000·t² (t in s): velocity at the newest sample
        // (t = 0.08 s) is 2000 + 40000·0.08 = 5200 px/s.
        let mut tracker = VelocityTracker::new(Strategy::Lsq2);
        for i in 0..=10u64 {
            let t = i as f64 * 0.008;
            let x = 10.0 + 2000.0 * t + 20000.0 * t * t;
            tracker.add_point(1, ms(i * 8), x as f32, 0.0);
        }
        let (vx, _) = tracker.velocity(1, 8000.0);
        assert!((vx - 5200.0).abs() < 5.0, "vx {vx}");
    }

    #[test]
    fn clamps_and_forgets_old_and_stopped_samples() {
        let mut tracker = VelocityTracker::new(Strategy::Lsq2);
        tracker.add_point(0, ms(0), 0.0, 0.0);
        tracker.add_point(0, ms(10), 1000.0, 0.0);
        assert_eq!(tracker.velocity(0, 8000.0).0, 8000.0, "clamped to max");
        // A pause longer than 40 ms: the history restarts.
        tracker.add_point(0, ms(100), 1000.0, 0.0);
        assert_eq!(tracker.velocity(0, 8000.0), (0.0, 0.0));
        // Unknown pointer.
        assert_eq!(tracker.velocity(7, 8000.0), (0.0, 0.0));
        tracker.clear();
        assert_eq!(tracker.velocity(0, 8000.0), (0.0, 0.0));
    }

    #[test]
    fn two_samples_give_the_slope() {
        let mut tracker = VelocityTracker::new(Strategy::Lsq2);
        tracker.add_point(3, ms(0), 0.0, 0.0);
        tracker.add_point(3, ms(20), 10.0, -4.0);
        let (vx, vy) = tracker.velocity(3, 8000.0);
        assert!((vx - 500.0).abs() < 1e-3 && (vy + 200.0).abs() < 1e-3);
    }
}
