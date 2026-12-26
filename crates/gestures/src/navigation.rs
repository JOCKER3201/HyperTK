// Ported from hyper-shell 0.0.1 (Apache-2.0):
//   Modules/Navigation/gesture.js
// whose thresholds and pause detection are AOSP Launcher3's
// (android17-qpr2-release, Apache-2.0: quickstep OtherActivityInputConsumer,
// MotionPauseDetector, AbsSwipeUpHandler, NavBarToHomeTouchController,
// res/values/dimens.xml). See LICENSE (Apache-2.0) and NOTICE.
//
// PORT: times are `Duration`s on the events' clock (the pause timeout is a
//   deadline of `TouchscreenRecognizer`, not a wall-clock timer); offsets
//   and speeds stay in dp and dp/ms as in gesture.js.
// PORT: `overview_shown` latches `shows_overview` (Navigation.qml starts the
//   overview once and keeps it, NEXT-CHANGES entry 7).
// PORT: `parse` (the bottomswipe IPC text) and `overviewAction` stay in the
//   shell.
//
// Owner in the build phase: gestures-touchscreen. The public items below
// are the contract (docs/api/hypertk-gestures.md section 6).

//! The bottom edge's navigation gesture: the finger followed as Android's
//! gesture navigation follows it (its speed, whether it runs along the
//! edge, whether it has paused), the quick swipe, the slow swipe and the
//! rest, and what lifting it would do.

use std::time::Duration;

use crate::types::Vec2;

/// `quickstep_fling_threshold_speed`: a release faster than this, in dp/ms,
/// is a fling.
pub const FLING_SPEED: f64 = 0.5;
/// A swipe up released faster than this, in dp/ms, goes home (twice
/// Android's fling).
pub const HOME_FLING_SPEED: f64 = 1.0;
/// `motion_pause_detector_speed_very_slow` (dp/ms).
pub const PAUSE_SPEED_VERY_SLOW: f64 = 0.0285;
/// `motion_pause_detector_speed_somewhat_fast` (dp/ms).
pub const PAUSE_SPEED_SOMEWHAT_FAST: f64 = 0.285;
/// `motion_pause_detector_speed_fast` (dp/ms).
pub const PAUSE_SPEED_FAST: f64 = 1.4;
/// `RAPID_DECELERATION_FACTOR` of MotionPauseDetector.
pub const PAUSE_RAPID_DECELERATION: f64 = 0.6;
/// `motion_pause_detector_min_displacement_from_app` (dp): below this much
/// upward travel neither a pause nor a slow swipe counts, and a release
/// comes to nothing.
pub const MIN_UP_DISTANCE: f64 = 36.0;
/// `MotionPauseDetector.FORCE_PAUSE_TIMEOUT`: a finger that sends no motion
/// for this long has paused.
pub const PAUSE_TIMEOUT: Duration = Duration::from_millis(300);
/// `OtherActivityInputConsumer.OVERVIEW_MIN_DEGREES`: flatter than this,
/// the swipe runs along the edge.
pub const ALONG_EDGE_DEGREES: f64 = 15.0;
/// Travel along the edge (dp) that switches windows.
pub const SWITCH_DISTANCE: f64 = 48.0;
/// The window the navigation speed is measured over.
pub const VELOCITY_WINDOW: Duration = Duration::from_millis(80);
/// `navigation_bar_gesture_height` (dp): the bottom gesture area.
pub const GESTURE_HEIGHT_DP: f64 = 32.0;
/// `config_viewConfigurationTouchSlop` (and HyperDE's bottom swipe slop),
/// dp: how far a finger moves before it drags (the shell's own pull from
/// the bottom gesture area, NavigationPull, uses it as its slop).
pub const TOUCH_SLOP_DP: f64 = 8.0;
/// Released closer to the bottom edge than this (dp), a swipe comes to
/// nothing.
pub const RELEASE_MIN_HEIGHT: f64 = 10.0;
/// From the open overview a swipe up goes back to the desk past this share
/// of the screen's height: `1 - 0.5^(1/6)` (NavBarToHomeTouchController's
/// DECELERATE_3 reaching SUCCESS_TRANSITION_PROGRESS 0.5), about 0.109.
pub fn overview_close_fraction() -> f64 {
    1.0 - 0.5f64.powf(1.0 / 6.0)
}
/// The overview point without an overview to tell it (dp).
pub const FALLBACK_DISTANCE: f64 = 450.0;
/// ... or this share of the screen's height when that is less.
pub const FALLBACK_FRACTION: f64 = 0.6;

/// `fallbackDistance`: `min(FALLBACK_DISTANCE, max(1, height) ×
/// FALLBACK_FRACTION)`, dp.
pub fn fallback_distance(screen_height_dp: f64) -> f64 {
    FALLBACK_DISTANCE.min(screen_height_dp.max(1.0) * FALLBACK_FRACTION)
}

/// What a swipe from the bottom edge is doing now (NEXT-CHANGES entries 7
/// and 21), decided in this order.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum NavigationPhase {
    /// Along the edge (flatter than [`ALONG_EDGE_DEGREES`]): a window
    /// switch once past [`SWITCH_DISTANCE`].
    AlongEdge,
    /// Not along the edge, and risen less than [`MIN_UP_DISTANCE`]: a
    /// release comes to nothing (a quick flick still goes home).
    Short,
    /// The finger rests (gesture.js `paused`).
    Resting,
    /// A slow swipe: past the slop and slower than [`HOME_FLING_SPEED`],
    /// so the overview comes in (`showsOverview` without a pause).
    Slow,
    /// A quick swipe: rising past the slop at least as fast as a home
    /// fling, or with fewer than two samples; the overview is held back.
    Quick,
}

/// What lifting the finger does (gesture.js outcomes).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum NavigationOutcome {
    /// Everything springs back.
    None,
    /// The desktop over the windows (a quick swipe up that never paused).
    Home,
    /// The overview (or, from the open overview, back to the desk).
    Recents,
    /// Along the edge to the right.
    Previous,
    /// Along the edge to the left.
    Next,
}

/// The shell's side of a release decision.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct NavigationContext {
    /// The travel (dp) up to which a release opens the overview without a
    /// rest (Launcher3's launcher distance; [`fallback_distance`] without
    /// an overview to tell it).
    pub overview_distance_dp: f64,
    /// Whether the overview was open on the screen when the finger went
    /// down.
    pub overview_open: bool,
    /// The screen's height in dp.
    pub screen_height_dp: f64,
}

/// A snapshot of the navigation gesture after an event (gesture.js state
/// plus its derived answers).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct NavigationState {
    /// The finger's offset from where it went down, dp (gesture.js `dx`,
    /// `dy`; up is negative).
    pub offset_dp: Vec2,
    /// gesture.js `velocity(state)`, dp/ms: over the samples of the last
    /// [`VELOCITY_WINDOW`] (at least the last two), zero with fewer than two.
    pub velocity_dp_per_ms: Vec2,
    /// How far above the bottom edge the finger is now, dp.
    pub height_above_edge_dp: f64,
    /// Flatter than [`ALONG_EDGE_DEGREES`].
    pub along_edge: bool,
    /// Paused now.
    pub paused: bool,
    /// Has paused at some point of this swipe.
    pub ever_paused: bool,
    /// The number of samples the speed is measured from (gesture.js
    /// `samples.length`, at most the last 2 × [`VELOCITY_WINDOW`]).
    pub samples: u32,
    /// The phase.
    pub phase: NavigationPhase,
    /// gesture.js `showsOverview` now.
    pub shows_overview: bool,
    /// `shows_overview` was true at some event of this swipe (the overview
    /// stays once it came in).
    pub overview_shown: bool,
}

impl NavigationState {
    /// gesture.js `followsOverview`: not along the edge and above where it
    /// went down.
    pub fn follows_overview(&self) -> bool {
        !self.along_edge && self.offset_dp.y < 0.0
    }

    /// gesture.js `switching`: along the edge and at least
    /// [`SWITCH_DISTANCE`] along it.
    pub fn switching(&self) -> bool {
        self.along_edge && self.offset_dp.x.abs() >= SWITCH_DISTANCE
    }

    /// gesture.js `predicted`: what lifting the finger now would do.
    pub fn predicted(&self, context: &NavigationContext) -> NavigationOutcome {
        if self.along_edge {
            return if self.switching() {
                side(self.offset_dp.x)
            } else {
                NavigationOutcome::None
            };
        }
        if self.height_above_edge_dp < RELEASE_MIN_HEIGHT {
            return NavigationOutcome::None;
        }
        // A swipe up shorter than the pause slop comes to nothing, wherever
        // it started: a finger put on the handle or in the compositor's zone
        // is already above the edge.
        let up = -self.offset_dp.y;
        if up < MIN_UP_DISTANCE {
            return NavigationOutcome::None;
        }
        if context.overview_open {
            return if up >= overview_close_fraction() * context.screen_height_dp.max(1.0) {
                NavigationOutcome::Recents
            } else {
                NavigationOutcome::None
            };
        }
        if up < context.overview_distance_dp {
            return NavigationOutcome::Recents;
        }
        // Beyond the overview point the overview stays only if the finger
        // has paused (what shows is what stays); otherwise everything
        // springs back.
        if self.ever_paused {
            NavigationOutcome::Recents
        } else {
            NavigationOutcome::None
        }
    }

    /// gesture.js `release` after its final `move` (which the recogniser
    /// has made at the lift, at the lift's time and the last position): the
    /// outcome of the `End` event's state. A cancelled swipe decides
    /// nothing: callers do not ask.
    pub fn released(&self, context: &NavigationContext) -> NavigationOutcome {
        let v = self.velocity_dp_per_ms;
        let dx = self.offset_dp.x;
        let high_enough = self.height_above_edge_dp >= RELEASE_MIN_HEIGHT;
        // A quick flick along the edge switches windows short of the full
        // distance, as on Android.
        if self.along_edge && v.x.abs() > FLING_SPEED && dx.abs() >= SWITCH_DISTANCE / 2.0 {
            return side(dx);
        }
        // A quick swipe up goes home, past the slop and never paused.
        if !self.along_edge
            && !context.overview_open
            && !self.ever_paused
            && -v.y > HOME_FLING_SPEED
            && high_enough
        {
            return NavigationOutcome::Home;
        }
        // From the overview an upward fling goes back to the desk at any
        // length (NavBarToHomeTouchController).
        if !self.along_edge && context.overview_open && -v.y > FLING_SPEED && high_enough {
            return NavigationOutcome::Recents;
        }
        self.predicted(context)
    }
}

/// gesture.js's state and `move`/`stalled`: fed by the touchscreen
/// recogniser for a bottom edge swipe, usable on its own (the shell's
/// bottomswipe events, tests).
#[derive(Clone, Debug)]
pub struct NavigationTracker {
    samples: Vec<(Duration, Vec2)>,
    offset: Vec2,
    height_above_edge: f64,
    paused: bool,
    ever_paused: bool,
    previous_velocity: Option<f64>,
    along_edge: bool,
    overview_shown: bool,
    last_motion: Option<Duration>,
}

impl NavigationTracker {
    /// gesture.js `create`: no samples, along the edge, not paused.
    pub fn new() -> NavigationTracker {
        NavigationTracker {
            samples: Vec::new(),
            offset: Vec2::ZERO,
            height_above_edge: 0.0,
            paused: false,
            ever_paused: false,
            previous_velocity: None,
            along_edge: true,
            overview_shown: false,
            last_motion: None,
        }
    }

    /// gesture.js `move`: the finger is at `offset_dp` from where it went
    /// down, `height_above_edge_dp` above the bottom edge, at `time`.
    pub fn move_to(&mut self, time: Duration, offset_dp: Vec2, height_above_edge_dp: f64) {
        self.samples.push((time, offset_dp));
        while self.samples.len() > 2 && time.saturating_sub(self.samples[0].0) > VELOCITY_WINDOW * 2
        {
            self.samples.remove(0);
        }
        self.offset = offset_dp;
        self.height_above_edge = height_above_edge_dp;
        self.last_motion = Some(time);
        // Flat either way: what decides a release is where the finger is, so
        // a finger back below where it went down is no swipe along the edge.
        self.along_edge =
            offset_dp.y.abs().atan2(offset_dp.x.abs()).to_degrees() <= ALONG_EDGE_DEGREES;

        let vy = self.velocity().y;
        if !self.pause_allowed() {
            self.paused = false;
        } else if let Some(previous) = self.previous_velocity {
            self.paused = self.is_paused(vy, previous);
            if self.paused {
                self.ever_paused = true;
            }
        }
        self.previous_velocity = Some(vy);
        self.latch_overview();
    }

    /// gesture.js `stalled`: no motion for [`PAUSE_TIMEOUT`].
    pub fn stalled(&mut self) {
        if !self.pause_allowed() {
            return;
        }
        self.paused = true;
        self.ever_paused = true;
        self.latch_overview();
    }

    /// The time of the last `move_to` (the pause deadline is
    /// [`PAUSE_TIMEOUT`] after it).
    pub fn last_motion(&self) -> Option<Duration> {
        self.last_motion
    }

    /// The snapshot after the last call.
    pub fn state(&self) -> NavigationState {
        let shows_overview = self.shows_overview();
        let up = -self.offset.y;
        let phase = if self.along_edge {
            NavigationPhase::AlongEdge
        } else if up < MIN_UP_DISTANCE {
            NavigationPhase::Short
        } else if self.paused {
            NavigationPhase::Resting
        } else if shows_overview {
            NavigationPhase::Slow
        } else {
            NavigationPhase::Quick
        };
        NavigationState {
            offset_dp: self.offset,
            velocity_dp_per_ms: self.velocity(),
            height_above_edge_dp: self.height_above_edge,
            along_edge: self.along_edge,
            paused: self.paused,
            ever_paused: self.ever_paused,
            samples: u32::try_from(self.samples.len()).unwrap_or(u32::MAX),
            phase,
            shows_overview,
            overview_shown: self.overview_shown || shows_overview,
        }
    }

    /// gesture.js `velocity`: first to last over the samples within
    /// [`VELOCITY_WINDOW`] of the newest (at least the last two), dp/ms.
    fn velocity(&self) -> Vec2 {
        let samples = &self.samples;
        if samples.len() < 2 {
            return Vec2::ZERO;
        }
        let last = samples[samples.len() - 1];
        let mut first = samples[samples.len() - 2];
        for sample in samples[..samples.len() - 2].iter().rev() {
            if last.0.saturating_sub(sample.0) > VELOCITY_WINDOW {
                break;
            }
            first = *sample;
        }
        if last.0 <= first.0 {
            return Vec2::ZERO;
        }
        let dt = (last.0 - first.0).as_secs_f64() * 1000.0;
        (last.1 - first.1) * (1.0 / dt)
    }

    /// gesture.js `pauseAllowed`.
    fn pause_allowed(&self) -> bool {
        -self.offset.y >= MIN_UP_DISTANCE && !self.along_edge
    }

    /// gesture.js `isPaused` (MotionPauseDetector's rules).
    fn is_paused(&self, velocity: f64, previous_velocity: f64) -> bool {
        let speed = velocity.abs();
        let previous_speed = previous_velocity.abs();
        if self.paused {
            return speed < PAUSE_SPEED_FAST || previous_speed < PAUSE_SPEED_FAST;
        }
        if (velocity < 0.0) != (previous_velocity < 0.0) {
            return false;
        }
        if speed < PAUSE_SPEED_VERY_SLOW && previous_speed < PAUSE_SPEED_VERY_SLOW {
            return true;
        }
        // The first pause comes sooner: a sharp slowdown short of a fast
        // swipe counts as well.
        !self.ever_paused
            && speed < previous_speed * PAUSE_RAPID_DECELERATION
            && speed < PAUSE_SPEED_SOMEWHAT_FAST
    }

    /// gesture.js `showsOverview`.
    fn shows_overview(&self) -> bool {
        let follows = !self.along_edge && self.offset.y < 0.0;
        if !follows || -self.offset.y < MIN_UP_DISTANCE {
            return false;
        }
        if self.ever_paused {
            return true;
        }
        // Its speed needs two samples: until then the swipe may still be a
        // quick one.
        self.samples.len() >= 2 && -self.velocity().y < HOME_FLING_SPEED
    }

    /// Once the overview came in, it stays (Navigation.qml starts it once).
    fn latch_overview(&mut self) {
        if self.shows_overview() {
            self.overview_shown = true;
        }
    }
}

/// gesture.js `side`: to the right the previous window, to the left the
/// next.
fn side(dx: f64) -> NavigationOutcome {
    if dx > 0.0 {
        NavigationOutcome::Previous
    } else {
        NavigationOutcome::Next
    }
}

impl Default for NavigationTracker {
    /// [`NavigationTracker::new`].
    fn default() -> Self {
        NavigationTracker::new()
    }
}
