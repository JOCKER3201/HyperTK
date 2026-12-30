// HyperTK, no upstream counterpart: touchscreen gestures.
//
// Behaviour from HyperDE's patches of Hyprland 0.57.2 (BSD-3-Clause, read
// for behaviour): 0001 (a resting finger's long press, its slop and its
// cancels), 0003 (the client keeps a resting finger) and 0004 (the swipe
// from the bottom edge: zone, fast zone, slop, direction rules, second
// finger), generalised to every edge; the side and top zones from Android's
// gestural navigation overlay (`config_backGestureInset` 30 dp) and
// `status_bar_height_default` (24 dp) (AOSP android17-qpr2-release,
// Apache-2.0); multi-finger swipes and pinches follow libinput 1.31.3's
// documented gesture lifetime (doc/user/gestures.rst, MIT) and
// ScaleGestureDetector's span slop (2 × touch slop). See LICENSE
// (Apache-2.0), LICENSES/BSD-3-Clause-Hyprland.txt,
// LICENSES/MIT-libinput.txt and NOTICE.
//
// Owner in the build phase: gestures-touchscreen (this file and
// touchscreen/). The public items below are the contract
// (docs/api/hypertk-gestures.md section 5).

//! The touchscreen recogniser: edge swipes (the bottom edge's navigation
//! gesture among them), multi-finger swipes and pinches, and long presses.

use std::time::Duration;

use crate::config::ViewConfiguration;
use crate::input::TouchEvent;
use crate::navigation::{NavigationTracker, PAUSE_TIMEOUT};
use crate::types::{
    Direction, Edge, GestureEvent, GestureId, GestureKind, OutputInfo, Phase, PinchDirection, Vec2,
};
use crate::velocity::{Strategy, VelocityTracker};

/// A sample this long before an event's time means the finger had stopped
/// (Android's `ASSUME_POINTER_STOPPED_TIME`, restated): such an event has no
/// velocity.
const ASSUME_POINTER_STOPPED_TIME: Duration = Duration::from_millis(40);

/// One edge's zone.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct EdgeZone {
    /// Swipes from this edge are recognised.
    pub enabled: bool,
    /// A finger that goes down within this distance of the edge (dp) is
    /// watched for a swipe (HyperDE's `bottom_swipe_touch_zone`).
    pub zone_dp: f64,
    /// A finger that goes down further in but within this distance (dp)
    /// starts a swipe only if it comes in moving: past the slop, at least as
    /// much inward as along the edge, within [`TouchConfig::fast_time`] of
    /// going down (`bottom_swipe_touch_fast_zone`; 0 for none).
    pub fast_zone_dp: f64,
    /// Whether a swipe may start along the edge (the bottom edge's window
    /// switch). Without it, a swipe starts only moving more inward than
    /// along the edge.
    pub along_edge: bool,
}

/// The four edges' zones.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct EdgeZones {
    /// The top edge (the shade's pull): 24 dp, inward only.
    pub top: EdgeZone,
    /// The bottom edge (the navigation gesture): 32 dp, along the edge too.
    pub bottom: EdgeZone,
    /// The left edge: 30 dp, inward only.
    pub left: EdgeZone,
    /// The right edge: 30 dp, inward only.
    pub right: EdgeZone,
}

impl EdgeZones {
    /// The zone of `edge`.
    pub fn get(&self, edge: Edge) -> &EdgeZone {
        match edge {
            Edge::Top => &self.top,
            Edge::Bottom => &self.bottom,
            Edge::Left => &self.left,
            Edge::Right => &self.right,
        }
    }

    /// The zone of `edge`, mutable.
    pub fn get_mut(&mut self, edge: Edge) -> &mut EdgeZone {
        match edge {
            Edge::Top => &mut self.top,
            Edge::Bottom => &mut self.bottom,
            Edge::Left => &mut self.left,
            Edge::Right => &mut self.right,
        }
    }
}

impl Default for EdgeZones {
    /// Every edge enabled, no fast zones; bottom 32 dp
    /// (`navigation_bar_gesture_height`, HyperDE's zone) along the edge too,
    /// top 24 dp (`status_bar_height_default`), sides 30 dp
    /// (`config_backGestureInset` of the gestural overlay).
    fn default() -> Self {
        let inward = |zone_dp| EdgeZone {
            enabled: true,
            zone_dp,
            fast_zone_dp: 0.0,
            along_edge: false,
        };
        EdgeZones {
            top: inward(24.0),
            bottom: EdgeZone {
                enabled: true,
                zone_dp: crate::navigation::GESTURE_HEIGHT_DP,
                fast_zone_dp: 0.0,
                along_edge: true,
            },
            left: inward(30.0),
            right: inward(30.0),
        }
    }
}

/// The long press of a resting finger (HyperDE's patch 0001).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct LongPressConfig {
    /// How long the finger rests (`input:touchdevice:long_press_time`,
    /// default 500 ms).
    pub timeout: Duration,
    /// How far it may wander from where it went down (dp; the patch's
    /// `LONG_PRESS_SLOP` of 10, taken as dp).
    pub slop_dp: f64,
}

impl Default for LongPressConfig {
    /// 500 ms, 10 dp.
    fn default() -> Self {
        LongPressConfig {
            timeout: Duration::from_millis(500),
            slop_dp: 10.0,
        }
    }
}

/// What the touchscreen recogniser recognises, and its thresholds in dp.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TouchConfig {
    /// The slop before a finger drags (dp; `ViewConfiguration`'s
    /// `TOUCH_SLOP`, 8, also HyperDE's `BOTTOM_SWIPE_SLOP`). Multi-finger
    /// pinches use twice it as the span slop.
    pub touch_slop_dp: f64,
    /// The edges.
    pub edges: EdgeZones,
    /// How soon a finger from a fast zone must have passed the slop
    /// (`bottom_swipe_touch_fast_time`, 30 ms).
    pub fast_time: Duration,
    /// Long presses, `None` for none.
    pub long_press: Option<LongPressConfig>,
    /// The fewest fingers of a multi-finger swipe (3, as libinput's swipes).
    pub swipe_min_fingers: u32,
    /// The fewest fingers of a pinch (2).
    pub pinch_min_fingers: u32,
    /// Velocities are clamped to this (dp/s; `MAXIMUM_FLING_VELOCITY`, 8000).
    pub max_velocity_dp: f64,
}

impl Default for TouchConfig {
    /// The values above; slop and maximum velocity from
    /// [`ViewConfiguration`] at 1 px per dp.
    fn default() -> Self {
        let view = ViewConfiguration::new(1.0);
        TouchConfig {
            touch_slop_dp: f64::from(view.touch_slop),
            edges: EdgeZones::default(),
            fast_time: Duration::from_millis(30),
            long_press: Some(LongPressConfig::default()),
            swipe_min_fingers: 3,
            pinch_min_fingers: 2,
            max_velocity_dp: f64::from(view.maximum_fling_velocity),
        }
    }
}

/// The touchscreen recogniser of one touchscreen (mapped to one output): a
/// pure state machine over [`TouchEvent`]s and explicit time. It only
/// watches: touches stay with the client until a gesture begins (and its
/// owner cancels them there, `GestureEvent::slots`). Plain data: `Send`
/// and `Sync`.
#[derive(Debug)]
pub struct TouchscreenRecognizer {
    /// The configuration for the next sequence (returned by `config`).
    config: TouchConfig,
    /// The output for the next sequence (returned by `output`).
    output: OutputInfo,
    locked: bool,
    dragging: bool,
    /// The touch sequence under way: from the first finger down to the last
    /// up.
    sequence: Sequence,
}

/// One finger down.
#[derive(Clone, Copy, Debug)]
struct Finger {
    slot: i32,
    /// The finger's id in the velocity tracker: unique per finger, so a slot
    /// reused soon after a lift starts a fresh history.
    track: i32,
    down: Vec2,
    down_time: Duration,
    position: Vec2,
    /// The time of the last sample (down or motion).
    last_motion: Duration,
}

/// A first finger that may become an edge swipe.
#[derive(Clone, Copy, Debug)]
struct EdgeCandidate {
    slot: i32,
    edge: Edge,
    /// Went down beyond the edge's zone, within its fast zone.
    fast: bool,
}

/// A long press waiting for its deadline.
#[derive(Clone, Copy, Debug)]
struct PendingLongPress {
    slot: i32,
    deadline: Duration,
}

/// The fingers' positions a multi-finger gesture is measured from.
#[derive(Clone, Debug)]
struct Baseline {
    /// Slot and position, sorted by slot.
    fingers: Vec<(i32, Vec2)>,
    centroid: Vec2,
    span: f64,
    /// The angle (degrees, on screen) of the vector from the lowest slot to
    /// the second-lowest.
    angle: f64,
}

/// The geometry of a set of fingers.
#[derive(Clone, Copy, Debug)]
struct Geometry {
    centroid: Vec2,
    span: f64,
    /// `None` when the two lowest slots coincide.
    angle: Option<f64>,
}

/// What the recognised gesture follows.
#[derive(Clone, Debug)]
enum Tracking {
    Edge {
        slot: i32,
        /// Bottom edge only.
        navigation: Option<NavigationTracker>,
        /// When the navigation gesture's `stalled` runs.
        pause_deadline: Option<Duration>,
    },
    LongPress {
        slot: i32,
    },
    Multi {
        baseline: Baseline,
        pinch: bool,
        /// The unwrapped rotation since the baseline, degrees.
        angle: f64,
        /// The raw angle of the last evaluation.
        raw_angle: f64,
        /// A finger of the gesture moved since the last update.
        moved: bool,
    },
}

/// The recognised gesture.
#[derive(Clone, Debug)]
struct Active {
    id: GestureId,
    kind: GestureKind,
    origin: Vec2,
    /// The position of the gesture's previous event.
    last_position: Vec2,
    tracking: Tracking,
}

/// The state of one touch sequence.
#[derive(Clone, Debug)]
struct Sequence {
    /// The configuration and output in force for this sequence.
    config: TouchConfig,
    output: OutputInfo,
    fingers: Vec<Finger>,
    next_track: i32,
    edge: Option<EdgeCandidate>,
    long_press: Option<PendingLongPress>,
    active: Option<Active>,
    /// An edge swipe or a long press began in this sequence: nothing else
    /// starts until every finger is up.
    single_used: bool,
    /// A multi-finger gesture ended by a lift or a cancel: nothing starts
    /// until every finger is up.
    multi_blocked: bool,
    baseline: Option<Baseline>,
    /// The set of fingers changed since the last frame.
    fingers_changed: bool,
    /// A finger moved since the last frame.
    frame_moved: bool,
    /// Per finger (its `track` id).
    finger_velocity: VelocityTracker,
    /// The fingers' centroid of the multi-finger baseline (id 0).
    centroid_velocity: VelocityTracker,
    /// The time of the centroid's last sample.
    centroid_time: Option<Duration>,
}

impl Sequence {
    fn new(config: TouchConfig, output: OutputInfo) -> Sequence {
        Sequence {
            config,
            output,
            fingers: Vec::new(),
            next_track: 0,
            edge: None,
            long_press: None,
            active: None,
            single_used: false,
            multi_blocked: false,
            baseline: None,
            fingers_changed: false,
            frame_moved: false,
            finger_velocity: VelocityTracker::new(Strategy::Lsq2),
            centroid_velocity: VelocityTracker::new(Strategy::Lsq2),
            centroid_time: None,
        }
    }

    fn finger(&self, slot: i32) -> Option<&Finger> {
        self.fingers.iter().find(|f| f.slot == slot)
    }

    /// The touch slop in logical pixels.
    fn slop(&self) -> f64 {
        self.output.px(self.config.touch_slop_dp)
    }

    /// The velocity clamp in logical pixels per second.
    fn max_velocity(&self) -> f32 {
        self.output.px(self.config.max_velocity_dp) as f32
    }

    /// A finger's velocity at `time` (zero when it rested before `time`).
    fn finger_velocity(&self, slot: i32, time: Duration) -> Vec2 {
        let Some(finger) = self.finger(slot) else {
            return Vec2::ZERO;
        };
        if time.saturating_sub(finger.last_motion) > ASSUME_POINTER_STOPPED_TIME {
            return Vec2::ZERO;
        }
        let (x, y) = self
            .finger_velocity
            .velocity(finger.track, self.max_velocity());
        Vec2::new(f64::from(x), f64::from(y))
    }

    /// The centroid's velocity at `time` (zero when it rested before
    /// `time`).
    fn centroid_velocity(&self, time: Duration) -> Vec2 {
        match self.centroid_time {
            Some(last) if time.saturating_sub(last) <= ASSUME_POINTER_STOPPED_TIME => {
                let (x, y) = self.centroid_velocity.velocity(0, self.max_velocity());
                Vec2::new(f64::from(x), f64::from(y))
            }
            _ => Vec2::ZERO,
        }
    }

    /// The distance of `position` from `edge` in dp, clamped at 0.
    fn edge_distance(&self, edge: Edge, position: Vec2) -> f64 {
        self.output
            .dp(edge.distance(position, self.output.size))
            .max(0.0)
    }

    /// The nearest enabled edge whose regular zone (or, without one, fast
    /// zone) holds `position`.
    fn find_edge(&self, position: Vec2) -> Option<EdgeCandidate> {
        let nearest = |fast: bool| {
            let mut best: Option<(f64, Edge)> = None;
            for edge in Edge::ALL {
                let zone = self.config.edges.get(edge);
                if !zone.enabled {
                    continue;
                }
                let distance = self.edge_distance(edge, position);
                let inside = if fast {
                    distance > zone.zone_dp && distance <= zone.fast_zone_dp
                } else {
                    distance <= zone.zone_dp
                };
                if inside && best.is_none_or(|(d, _)| distance < d) {
                    best = Some((distance, edge));
                }
            }
            best.map(|(_, edge)| edge)
        };
        if let Some(edge) = nearest(false) {
            return Some(EdgeCandidate {
                slot: 0,
                edge,
                fast: false,
            });
        }
        nearest(true).map(|edge| EdgeCandidate {
            slot: 0,
            edge,
            fast: true,
        })
    }

    /// Whether `position` is in the regular zone of an enabled edge.
    fn in_edge_zone(&self, position: Vec2) -> bool {
        Edge::ALL.into_iter().any(|edge| {
            let zone = self.config.edges.get(edge);
            zone.enabled && self.edge_distance(edge, position) <= zone.zone_dp
        })
    }

    /// The geometry of the baseline's fingers at their positions now.
    fn geometry_of(&self, slots: impl Iterator<Item = i32>) -> Geometry {
        let positions: Vec<Vec2> = slots
            .filter_map(|slot| self.finger(slot).map(|f| f.position))
            .collect();
        geometry(&positions)
    }

    /// Sets the baseline from the fingers down now.
    fn set_baseline(&mut self) {
        let mut fingers: Vec<(i32, Vec2)> =
            self.fingers.iter().map(|f| (f.slot, f.position)).collect();
        fingers.sort_by_key(|(slot, _)| *slot);
        let positions: Vec<Vec2> = fingers.iter().map(|(_, p)| *p).collect();
        let g = geometry(&positions);
        self.baseline = Some(Baseline {
            fingers,
            centroid: g.centroid,
            span: g.span,
            angle: g.angle.unwrap_or(0.0),
        });
        self.centroid_velocity.clear();
        self.centroid_velocity.add_point(
            0,
            self.fingers
                .iter()
                .map(|f| f.last_motion)
                .max()
                .unwrap_or_default(),
            g.centroid.x as f32,
            g.centroid.y as f32,
        );
        self.centroid_time = self.fingers.iter().map(|f| f.last_motion).max();
    }
}

/// The centroid, the span (the mean distance to the centroid) and the angle
/// of the vector from the first position to the second.
fn geometry(positions: &[Vec2]) -> Geometry {
    if positions.is_empty() {
        return Geometry {
            centroid: Vec2::ZERO,
            span: 0.0,
            angle: None,
        };
    }
    let n = positions.len() as f64;
    let centroid = positions.iter().fold(Vec2::ZERO, |sum, p| sum + *p) * (1.0 / n);
    let span = positions
        .iter()
        .map(|p| (*p - centroid).length())
        .sum::<f64>()
        / n;
    let angle = match positions {
        [a, b, ..] => {
            let v = *b - *a;
            (v.length() > 0.0).then(|| v.y.atan2(v.x).to_degrees())
        }
        _ => None,
    };
    Geometry {
        centroid,
        span,
        angle,
    }
}

/// A vector of logical pixels in dp.
fn to_dp(output: OutputInfo, v: Vec2) -> Vec2 {
    Vec2::new(output.dp(v.x), output.dp(v.y))
}

/// `angle` wrapped into (−180, 180].
fn wrap_degrees(angle: f64) -> f64 {
    let mut a = angle % 360.0;
    if a <= -180.0 {
        a += 360.0;
    } else if a > 180.0 {
        a -= 360.0;
    }
    a
}

impl TouchscreenRecognizer {
    /// A recogniser for a touchscreen mapped to `output`.
    pub fn new(config: TouchConfig, output: OutputInfo) -> TouchscreenRecognizer {
        TouchscreenRecognizer {
            config,
            output,
            locked: false,
            dragging: false,
            sequence: Sequence::new(config, output),
        }
    }

    /// The configuration.
    pub fn config(&self) -> &TouchConfig {
        &self.config
    }

    /// Replaces the configuration; it applies from the next first finger
    /// down (a gesture under way keeps the old one).
    pub fn set_config(&mut self, config: TouchConfig) {
        self.config = config;
    }

    /// The output.
    pub fn output(&self) -> OutputInfo {
        self.output
    }

    /// The output changed (mode, scale, transform): applies from the next
    /// first finger down.
    pub fn set_output(&mut self, output: OutputInfo) {
        self.output = output;
    }

    /// The session is locked (or the touch focus is a lock surface): no long
    /// press starts, and a pending one is dropped. Swipes are still
    /// recognised (the router gives them to the consumer only).
    pub fn set_locked(&mut self, locked: bool) {
        self.locked = locked;
        if locked {
            self.sequence.long_press = None;
        }
    }

    /// A drag and drop is under way: no edge swipe starts and no long press
    /// fires.
    pub fn set_dragging(&mut self, dragging: bool) {
        self.dragging = dragging;
    }

    /// Feeds an event. Deadlines that passed before `event.time()` fire
    /// first (as [`TouchscreenRecognizer::on_time`]).
    pub fn handle(&mut self, event: &TouchEvent, out: &mut Vec<GestureEvent>) {
        self.on_time(event.time(), out);
        match *event {
            TouchEvent::Down {
                time,
                slot,
                position,
            } => self.on_down(time, slot, position, out),
            TouchEvent::Motion {
                time,
                slot,
                position,
            } => self.on_motion(time, slot, position, out),
            TouchEvent::Up { time, slot } => self.on_lift(time, slot, false, out),
            TouchEvent::Cancel { time, slot } => self.on_lift(time, slot, true, out),
            TouchEvent::Frame { time } => self.on_frame(time, out),
        }
    }

    /// Time passed: fires the long press and the navigation gesture's pause
    /// ([`navigation::PAUSE_TIMEOUT`](crate::navigation::PAUSE_TIMEOUT)
    /// after the last motion), whose deadlines are at or before `now`.
    pub fn on_time(&mut self, now: Duration, out: &mut Vec<GestureEvent>) {
        while let Some(deadline) = self.next_deadline() {
            if deadline > now {
                break;
            }
            let long_press = self
                .sequence
                .long_press
                .filter(|press| press.deadline == deadline);
            if let Some(press) = long_press {
                self.fire_long_press(press, out);
            } else {
                self.fire_pause(deadline, out);
            }
        }
    }

    /// When [`TouchscreenRecognizer::on_time`] must be called next.
    pub fn next_deadline(&self) -> Option<Duration> {
        let long_press = self.sequence.long_press.map(|press| press.deadline);
        let pause = match &self.sequence.active {
            Some(Active {
                tracking:
                    Tracking::Edge {
                        pause_deadline: Some(deadline),
                        ..
                    },
                ..
            }) => Some(*deadline),
            _ => None,
        };
        match (long_press, pause) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Drops the long press waiting for the resting finger, so the client
    /// keeps its touch (HyperWM's `cancellongpress` dispatcher). Returns
    /// whether one was waiting.
    pub fn cancel_long_press(&mut self) -> bool {
        self.sequence.long_press.take().is_some()
    }

    /// Ends a gesture under way, cancelled, at `time`, and forgets every
    /// touch (device removed, output gone).
    pub fn reset(&mut self, time: Duration, out: &mut Vec<GestureEvent>) {
        if self.sequence.active.is_some() {
            self.end_active(time, true, out);
        }
        self.sequence = Sequence::new(self.config, self.output);
    }

    /// No finger is down.
    pub fn is_idle(&self) -> bool {
        self.sequence.fingers.is_empty()
    }

    // ---- events ----

    fn on_down(&mut self, time: Duration, slot: i32, position: Vec2, out: &mut Vec<GestureEvent>) {
        if self.sequence.finger(slot).is_some() {
            // A down for a slot that is down: the old touch is gone.
            self.on_lift(time, slot, true, out);
        }
        if self.sequence.fingers.is_empty() {
            self.sequence = Sequence::new(self.config, self.output);
        }
        let seq = &mut self.sequence;
        let track = seq.next_track;
        seq.next_track = seq.next_track.wrapping_add(1);
        seq.fingers.push(Finger {
            slot,
            track,
            down: position,
            down_time: time,
            position,
            last_motion: time,
        });
        seq.finger_velocity
            .add_point(track, time, position.x as f32, position.y as f32);
        seq.fingers_changed = true;

        if seq.fingers.len() == 1 {
            seq.edge = seq
                .find_edge(position)
                .map(|candidate| EdgeCandidate { slot, ..candidate });
            if let Some(config) = seq.config.long_press
                && !self.locked
                && !seq.in_edge_zone(position)
            {
                seq.long_press = Some(PendingLongPress {
                    slot,
                    deadline: time + config.timeout,
                });
            }
            return;
        }

        // Another finger: no long press, no edge swipe that has not started.
        seq.long_press = None;
        seq.edge = None;
        if matches!(
            seq.active,
            Some(Active {
                tracking: Tracking::Multi { .. },
                ..
            })
        ) {
            // A finger added to a multi-finger gesture ends it, as libinput's
            // finger count change; a new baseline with every finger follows.
            self.end_active(time, true, out);
        }
    }

    fn on_motion(
        &mut self,
        time: Duration,
        slot: i32,
        position: Vec2,
        out: &mut Vec<GestureEvent>,
    ) {
        let seq = &mut self.sequence;
        let Some(finger) = seq.fingers.iter_mut().find(|f| f.slot == slot) else {
            return;
        };
        finger.position = position;
        finger.last_motion = time;
        let finger = *finger;
        seq.finger_velocity
            .add_point(finger.track, time, position.x as f32, position.y as f32);
        seq.frame_moved = true;

        if let (Some(press), Some(config)) = (seq.long_press, seq.config.long_press)
            && press.slot == slot
            && (position - finger.down).length() > seq.output.px(config.slop_dp)
        {
            seq.long_press = None;
        }

        enum Next {
            Emit,
            TryEdge,
            Nothing,
        }
        let output = seq.output;
        let next = match seq.active.as_mut().map(|a| &mut a.tracking) {
            Some(Tracking::Edge {
                slot: s,
                navigation,
                pause_deadline,
            }) if *s == slot => {
                if let Some(navigation) = navigation {
                    navigation.move_to(
                        time,
                        to_dp(output, position - finger.down),
                        output.dp(output.size.y - position.y),
                    );
                    *pause_deadline = Some(time + PAUSE_TIMEOUT);
                }
                Next::Emit
            }
            Some(Tracking::LongPress { slot: s }) if *s == slot => Next::Emit,
            Some(Tracking::Multi {
                baseline, moved, ..
            }) => {
                if baseline.fingers.iter().any(|(s, _)| *s == slot) {
                    *moved = true;
                }
                Next::Nothing
            }
            Some(_) => Next::Nothing,
            None if seq.edge.is_some_and(|edge| edge.slot == slot) => Next::TryEdge,
            None => Next::Nothing,
        };
        match next {
            Next::Emit => self.emit_single(time, Phase::Update, slot, position, out),
            Next::TryEdge => self.try_start_edge(time, finger, out),
            Next::Nothing => {}
        }
    }

    /// An up (`cancelled` false) or a cancel of `slot`.
    fn on_lift(&mut self, time: Duration, slot: i32, cancelled: bool, out: &mut Vec<GestureEvent>) {
        let seq = &mut self.sequence;
        let Some(index) = seq.fingers.iter().position(|f| f.slot == slot) else {
            return;
        };
        if seq.long_press.is_some_and(|press| press.slot == slot) {
            seq.long_press = None;
        }
        if seq.edge.is_some_and(|edge| edge.slot == slot) {
            seq.edge = None;
        }
        let ends = match seq.active.as_mut().map(|a| &mut a.tracking) {
            Some(Tracking::Edge {
                slot: s,
                navigation,
                ..
            }) if *s == slot => {
                if !cancelled && let Some(navigation) = navigation {
                    // gesture.js `release` moves first, at the lift's time,
                    // to where the finger was last.
                    let finger = seq.fingers[index];
                    let output = seq.output;
                    navigation.move_to(
                        time,
                        to_dp(output, finger.position - finger.down),
                        output.dp(output.size.y - finger.position.y),
                    );
                }
                true
            }
            Some(Tracking::LongPress { slot: s }) if *s == slot => true,
            Some(Tracking::Multi { baseline, .. }) => {
                let mine = baseline.fingers.iter().any(|(s, _)| *s == slot);
                if mine {
                    seq.multi_blocked = true;
                }
                mine
            }
            _ => false,
        };
        if ends {
            self.end_active(time, cancelled, out);
        }
        let seq = &mut self.sequence;
        // The finger's history goes with it (its events above have used
        // it): with unique track ids, a sequence that lasts (a resting
        // finger while others tap) would otherwise keep one history per
        // finger it ever saw.
        let track = seq.fingers[index].track;
        seq.finger_velocity.forget(track);
        seq.fingers.retain(|f| f.slot != slot);
        seq.fingers_changed = true;
        if seq.fingers.is_empty() {
            // The sequence is over; the next first finger starts a new one.
            seq.baseline = None;
            seq.active = None;
            seq.edge = None;
            seq.long_press = None;
        }
    }

    fn on_frame(&mut self, time: Duration, out: &mut Vec<GestureEvent>) {
        let seq = &mut self.sequence;
        let moved = std::mem::take(&mut seq.frame_moved);
        let changed = std::mem::take(&mut seq.fingers_changed);
        match &seq.active {
            Some(Active {
                tracking: Tracking::Multi { moved: true, .. },
                ..
            }) => {
                self.sample_centroid(time);
                self.emit_multi(time, Phase::Update, out);
                return;
            }
            Some(_) => return,
            None => {}
        }
        if seq.single_used || seq.multi_blocked {
            return;
        }
        if seq.fingers.len() < 2 {
            seq.baseline = None;
            return;
        }
        if changed || seq.baseline.is_none() {
            seq.set_baseline();
            return;
        }
        if moved {
            self.sample_centroid(time);
        }
        self.try_start_multi(time, out);
    }

    // ---- recognition ----

    fn try_start_edge(&mut self, time: Duration, finger: Finger, out: &mut Vec<GestureEvent>) {
        let seq = &mut self.sequence;
        let Some(candidate) = seq.edge else {
            return;
        };
        let d = finger.position - finger.down;
        let late = candidate.fast && time.saturating_sub(finger.down_time) > seq.config.fast_time;
        if d.length() <= seq.slop() {
            if late {
                seq.edge = None;
            }
            return;
        }
        let edge = candidate.edge;
        let inward = d.dot(edge.inward());
        let along = match edge {
            Edge::Top | Edge::Bottom => d.x.abs(),
            Edge::Left | Edge::Right => d.y.abs(),
        };
        let zone = *seq.config.edges.get(edge);
        let into_edge = inward < 0.0 && -inward >= along;
        let fast_rejects = candidate.fast && (late || inward < along);
        let along_rejects = !zone.along_edge && inward <= along;
        seq.edge = None;
        if into_edge || self.dragging || fast_rejects || along_rejects {
            return;
        }
        seq.long_press = None;
        seq.single_used = true;
        let navigation = (edge == Edge::Bottom).then(|| {
            let mut tracker = NavigationTracker::new();
            tracker.move_to(
                time,
                to_dp(seq.output, d),
                seq.output.dp(seq.output.size.y - finger.position.y),
            );
            tracker
        });
        let pause_deadline = navigation.as_ref().map(|_| time + PAUSE_TIMEOUT);
        seq.active = Some(Active {
            id: GestureId::next(),
            kind: GestureKind::EdgeSwipe { edge },
            origin: finger.down,
            last_position: finger.down,
            tracking: Tracking::Edge {
                slot: finger.slot,
                navigation,
                pause_deadline,
            },
        });
        self.emit_single(time, Phase::Begin, finger.slot, finger.position, out);
    }

    fn fire_long_press(&mut self, press: PendingLongPress, out: &mut Vec<GestureEvent>) {
        let seq = &mut self.sequence;
        seq.long_press = None;
        if self.dragging || seq.active.is_some() {
            return;
        }
        let Some(finger) = seq.finger(press.slot).copied() else {
            return;
        };
        if seq.edge.is_some_and(|edge| edge.slot == press.slot) {
            seq.edge = None;
        }
        seq.single_used = true;
        seq.active = Some(Active {
            id: GestureId::next(),
            kind: GestureKind::LongPress,
            origin: finger.down,
            last_position: finger.down,
            tracking: Tracking::LongPress { slot: press.slot },
        });
        // Patch 0001 clicks where the finger went down.
        self.emit_single(press.deadline, Phase::Begin, press.slot, finger.down, out);
    }

    fn fire_pause(&mut self, deadline: Duration, out: &mut Vec<GestureEvent>) {
        let Some(Active {
            tracking:
                Tracking::Edge {
                    slot,
                    navigation,
                    pause_deadline,
                },
            last_position,
            ..
        }) = self.sequence.active.as_mut()
        else {
            return;
        };
        *pause_deadline = None;
        let Some(navigation) = navigation else {
            return;
        };
        let before = navigation.state();
        navigation.stalled();
        if navigation.state() != before {
            let (slot, position) = (*slot, *last_position);
            self.emit_single(deadline, Phase::Update, slot, position, out);
        }
    }

    fn try_start_multi(&mut self, time: Duration, out: &mut Vec<GestureEvent>) {
        let seq = &mut self.sequence;
        let Some(baseline) = seq.baseline.clone() else {
            return;
        };
        let n = baseline.fingers.len();
        let now = seq.geometry_of(baseline.fingers.iter().map(|(s, _)| *s));
        let offset = now.centroid - baseline.centroid;
        let slop = seq.slop();
        let count = u32::try_from(n).unwrap_or(u32::MAX);
        let kind = if count >= seq.config.pinch_min_fingers
            && baseline.span > 0.0
            && (now.span - baseline.span).abs() > 2.0 * slop
        {
            GestureKind::TouchPinch {
                fingers: count,
                direction: PinchDirection::of(now.span / baseline.span),
            }
        } else if count >= seq.config.swipe_min_fingers
            && offset.length() > slop
            && baseline.fingers.iter().all(|(slot, start)| {
                seq.finger(*slot)
                    .is_some_and(|f| (f.position - *start).dot(offset) > 0.0)
            })
        {
            GestureKind::TouchSwipe {
                fingers: count,
                direction: Direction::of(offset),
            }
        } else {
            return;
        };
        let pinch = matches!(kind, GestureKind::TouchPinch { .. });
        let raw_angle = now.angle.unwrap_or(baseline.angle);
        let angle = wrap_degrees(raw_angle - baseline.angle);
        seq.active = Some(Active {
            id: GestureId::next(),
            kind,
            origin: baseline.centroid,
            last_position: baseline.centroid,
            tracking: Tracking::Multi {
                baseline,
                pinch,
                angle,
                raw_angle,
                moved: false,
            },
        });
        self.emit_multi(time, Phase::Begin, out);
    }

    /// Adds the baseline fingers' centroid to its velocity tracker.
    fn sample_centroid(&mut self, time: Duration) {
        let seq = &mut self.sequence;
        let slots: Vec<i32> = match (&seq.active, &seq.baseline) {
            (
                Some(Active {
                    tracking: Tracking::Multi { baseline, .. },
                    ..
                }),
                _,
            )
            | (None, Some(baseline)) => baseline.fingers.iter().map(|(s, _)| *s).collect(),
            _ => return,
        };
        let centroid = seq.geometry_of(slots.into_iter()).centroid;
        seq.centroid_velocity
            .add_point(0, time, centroid.x as f32, centroid.y as f32);
        seq.centroid_time = Some(time);
    }

    // ---- output ----

    /// Emits an event of the single-finger gesture (edge swipe, long press)
    /// with the finger at `position`.
    fn emit_single(
        &mut self,
        time: Duration,
        phase: Phase,
        slot: i32,
        position: Vec2,
        out: &mut Vec<GestureEvent>,
    ) {
        let velocity = self.sequence.finger_velocity(slot, time);
        let Some(active) = self.sequence.active.as_mut() else {
            return;
        };
        let mut event = GestureEvent::new(active.id, time, phase, active.kind);
        if phase == Phase::Begin {
            event.slots = vec![slot];
        }
        event.origin = active.origin;
        event.position = position;
        event.offset = position - active.origin;
        event.delta = if phase == Phase::Begin {
            event.offset
        } else {
            position - active.last_position
        };
        event.velocity = velocity;
        if let Tracking::Edge {
            navigation: Some(navigation),
            ..
        } = &active.tracking
        {
            event.navigation = Some(navigation.state());
        }
        active.last_position = position;
        out.push(event);
    }

    /// Emits an event of the multi-finger gesture.
    fn emit_multi(&mut self, time: Duration, phase: Phase, out: &mut Vec<GestureEvent>) {
        let velocity = self.sequence.centroid_velocity(time);
        let seq = &mut self.sequence;
        let Some(Active {
            tracking: Tracking::Multi { baseline, .. },
            ..
        }) = &seq.active
        else {
            return;
        };
        let slots: Vec<i32> = baseline.fingers.iter().map(|(s, _)| *s).collect();
        let now = seq.geometry_of(slots.iter().copied());
        let Some(active) = seq.active.as_mut() else {
            return;
        };
        let Tracking::Multi {
            baseline,
            pinch,
            angle,
            raw_angle,
            moved,
        } = &mut active.tracking
        else {
            return;
        };
        *moved = false;
        if let Some(raw) = now.angle {
            *angle += wrap_degrees(raw - *raw_angle);
            *raw_angle = raw;
        }
        let mut event = GestureEvent::new(active.id, time, phase, active.kind);
        if phase == Phase::Begin {
            event.slots = slots;
        }
        event.origin = active.origin;
        event.position = now.centroid;
        event.offset = now.centroid - active.origin;
        event.delta = if phase == Phase::Begin {
            event.offset
        } else {
            now.centroid - active.last_position
        };
        event.velocity = velocity;
        if *pinch {
            event.scale = if baseline.span > 0.0 {
                now.span / baseline.span
            } else {
                1.0
            };
            event.angle = *angle;
        }
        active.last_position = now.centroid;
        out.push(event);
    }

    /// Emits the active gesture's end and forgets it.
    fn end_active(&mut self, time: Duration, cancelled: bool, out: &mut Vec<GestureEvent>) {
        let phase = Phase::End { cancelled };
        match self.sequence.active.as_ref().map(|a| &a.tracking) {
            Some(Tracking::Edge { slot, .. }) | Some(Tracking::LongPress { slot }) => {
                let slot = *slot;
                let position = self
                    .sequence
                    .finger(slot)
                    .map(|f| f.position)
                    .or(self.sequence.active.as_ref().map(|a| a.last_position))
                    .unwrap_or_default();
                self.emit_single(time, phase, slot, position, out);
            }
            Some(Tracking::Multi { .. }) => self.emit_multi(time, phase, out),
            None => return,
        }
        let seq = &mut self.sequence;
        seq.active = None;
        seq.baseline = None;
        seq.fingers_changed = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(t: u64) -> Duration {
        Duration::from_millis(t)
    }

    /// Review regression: a lifted finger's velocity history was never
    /// dropped, so a finger resting while another taps (a thumb on the
    /// screen while typing on the on-screen keyboard) grew the tracker by
    /// one history per tap for as long as the sequence lasted.
    #[test]
    fn lifted_fingers_leave_no_velocity_history() {
        let output = OutputInfo::new(Vec2::new(1920.0, 1080.0), 1.0);
        let mut recognizer = TouchscreenRecognizer::new(TouchConfig::default(), output);
        let mut out = Vec::new();
        let mut feed = |recognizer: &mut TouchscreenRecognizer, event: TouchEvent| {
            recognizer.handle(&event, &mut out);
            recognizer.handle(&TouchEvent::Frame { time: event.time() }, &mut out);
        };
        feed(
            &mut recognizer,
            TouchEvent::Down {
                time: ms(0),
                slot: 0,
                position: Vec2::new(500.0, 500.0),
            },
        );
        for i in 0..100u64 {
            let t = 1000 + i * 100;
            feed(
                &mut recognizer,
                TouchEvent::Down {
                    time: ms(t),
                    slot: 1,
                    position: Vec2::new(900.0, 500.0),
                },
            );
            feed(
                &mut recognizer,
                TouchEvent::Motion {
                    time: ms(t + 10),
                    slot: 1,
                    position: Vec2::new(902.0, 501.0),
                },
            );
            feed(
                &mut recognizer,
                TouchEvent::Up {
                    time: ms(t + 30),
                    slot: 1,
                },
            );
        }
        assert_eq!(recognizer.sequence.fingers.len(), 1);
        assert_eq!(recognizer.sequence.finger_velocity.pointer_count(), 1);
        // A cancel and a repeated down drop the history too.
        feed(
            &mut recognizer,
            TouchEvent::Down {
                time: ms(20_000),
                slot: 2,
                position: Vec2::new(900.0, 500.0),
            },
        );
        feed(
            &mut recognizer,
            TouchEvent::Down {
                time: ms(20_010),
                slot: 2,
                position: Vec2::new(910.0, 500.0),
            },
        );
        assert_eq!(recognizer.sequence.finger_velocity.pointer_count(), 2);
        feed(
            &mut recognizer,
            TouchEvent::Cancel {
                time: ms(20_020),
                slot: 2,
            },
        );
        assert_eq!(recognizer.sequence.finger_velocity.pointer_count(), 1);
    }
}
