//! HyperTK, no upstream counterpart: animations on the frame clock.
//! Group A (tk-items).
//!
//! # Frame clocks
//!
//! Every animation runs on a [`FrameClock`]. Each window has one (group C
//! creates it with `FrameClock::new_window`), ticked by that window's frame
//! pass with the frame's target time (`FrameTime::target`, from the frame
//! callback and presentation feedback); while it has tickers it asks its
//! window for the next frame. The thread's app clock ([`FrameClock::app`])
//! serves animations that belong to no window: it is ticked by every
//! window's frame pass (once per distinct, increasing target time), and,
//! while it has tickers and no tick came for two frame intervals, by a
//! fallback `hypertk_core::Timer` at the frame interval (16.666 ms until a
//! window reports its refresh through `set_frame_interval`). Ticks run
//! inside one [`crate::batch`].
//!
//! A Behavior or property animation on a prop that belongs to an item runs
//! on the clock of the item's window when it starts (the app clock when the
//! item has no window); free props use the app clock unless
//! `Animation::set_clock` says otherwise.
//!
//! # Animations
//!
//! [`Anim`] describes a motion: a tween (duration, easing, delay) or a
//! spring (stiffness, damping ratio, thresholds). It drives Behaviors
//! (`Prop::behavior`) and [`PropertyAnimation`]s. Tweens use
//! `hypertk_anim::Animator` (with `Interpolator::Linear` unless an easing is
//! given, QML's default; duration 250 ms by default, QML's); springs use one
//! `hypertk_anim::SpringAnimation` per component of the value, starting
//! with the current velocity when retargeted. The global duration scale
//! ([`set_duration_scale`]) multiplies every tween duration and delay; 0
//! makes every animation jump to its end on its first tick.
//!
//! QML mapping: `NumberAnimation`/`ColorAnimation`/`PropertyAnimation` →
//! [`PropertyAnimation`]; `SpringAnimation` → `PropertyAnimation` with
//! `Anim::spring`; `SequentialAnimation`/`ParallelAnimation` →
//! [`SequentialAnimation`]/[`ParallelAnimation`]; `PauseAnimation`,
//! `ScriptAction` → [`PauseAnimation`], [`ScriptAction`]; `FrameAnimation`
//! → [`FrameAnimation`].
//!
//! Timing: an animation that starts while its clock is idle takes the
//! clock's next tick as its start time (Android's Choreographer: the first
//! frame shows the start value); a Behavior retargeted while it animates
//! restarts at the clock's current time, so it moves on the next tick.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use hypertk_anim::{
    Animatable, Animator, AnimatorState, Interpolator, RepeatCount, SpringAnimation, SpringForce,
};
use hypertk_core::EventLoop;

use crate::reactive::{Memo, Prop, Signal, Subscription, WeakProp, batch, untracked};

/// The default frame interval before any presentation feedback (60 Hz).
pub const DEFAULT_FRAME_INTERVAL: Duration = Duration::from_nanos(16_666_667);

/// The default tween duration (QML's `NumberAnimation.duration`).
pub const DEFAULT_DURATION: Duration = Duration::from_millis(250);

/// The current `CLOCK_MONOTONIC` time (the clock of frame target times).
pub(crate) fn monotonic_now() -> Duration {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    Duration::new(
        now.tv_sec.max(0) as u64,
        now.tv_nsec.clamp(0, 999_999_999) as u32,
    )
}

/// How a value moves to its target.
#[derive(Clone, Debug)]
pub struct Anim {
    kind: AnimKind,
    delay: Duration,
}

#[derive(Clone, Debug)]
enum AnimKind {
    Tween {
        duration: Duration,
        easing: Interpolator,
    },
    Spring {
        stiffness: f64,
        damping_ratio: f64,
        min_visible_change: f64,
    },
}

impl Default for Anim {
    /// 250 ms, linear (QML's defaults).
    fn default() -> Self {
        Anim::duration(DEFAULT_DURATION)
    }
}

impl Anim {
    /// A linear tween of `ms` milliseconds.
    pub fn duration_ms(ms: u64) -> Anim {
        Anim::duration(Duration::from_millis(ms))
    }

    /// A linear tween of `duration`.
    pub fn duration(duration: Duration) -> Anim {
        Anim {
            kind: AnimKind::Tween {
                duration,
                easing: Interpolator::Linear,
            },
            delay: Duration::ZERO,
        }
    }

    /// A spring of `stiffness` (mass 1) and `damping_ratio`, androidx's
    /// thresholds for pixels (`MIN_VISIBLE_CHANGE_PIXELS`). Each component
    /// settles independently; the animation ends when all have.
    pub fn spring(stiffness: f64, damping_ratio: f64) -> Anim {
        Anim {
            kind: AnimKind::Spring {
                stiffness,
                damping_ratio,
                min_visible_change: hypertk_anim::spring::MIN_VISIBLE_CHANGE_PIXELS,
            },
            delay: Duration::ZERO,
        }
    }

    /// The easing of a tween (ignored by springs).
    pub fn easing(mut self, interpolator: impl Into<Interpolator>) -> Anim {
        if let AnimKind::Tween { easing, .. } = &mut self.kind {
            *easing = interpolator.into();
        }
        self
    }

    /// A start delay.
    pub fn delay(mut self, delay: Duration) -> Anim {
        self.delay = delay;
        self
    }

    /// The smallest visible change of a spring's value (androidx
    /// `setMinimumVisibleChange`: thresholds 0.75× and 62.5× of it; use
    /// `MIN_VISIBLE_CHANGE_ALPHA` for opacity, `..._SCALE` for scale).
    pub fn min_visible_change(mut self, change: f64) -> Anim {
        if let AnimKind::Spring {
            min_visible_change, ..
        } = &mut self.kind
        {
            *min_visible_change = change;
        }
        self
    }

    /// The tween's duration (`None` for springs).
    pub fn tween_duration(&self) -> Option<Duration> {
        match &self.kind {
            AnimKind::Tween { duration, .. } => Some(*duration),
            AnimKind::Spring { .. } => None,
        }
    }

    /// The start delay.
    pub fn start_delay(&self) -> Duration {
        self.delay
    }

    /// Whether this is a spring.
    pub fn is_spring(&self) -> bool {
        matches!(self.kind, AnimKind::Spring { .. })
    }
}

thread_local! {
    static DURATION_SCALE: Cell<f32> = const { Cell::new(1.0) };
    static APP_CLOCK: FrameClock = FrameClock::create(None);
}

/// The global duration scale (Android's animator duration scale): tween
/// durations and delays are multiplied by it; 0 ends animations at once.
/// Per thread, default 1.
pub fn set_duration_scale(scale: f32) {
    let scale = if scale.is_finite() {
        scale.max(0.0)
    } else {
        1.0
    };
    DURATION_SCALE.with(|s| s.set(scale));
}

/// The current duration scale.
pub fn duration_scale() -> f32 {
    DURATION_SCALE.with(Cell::get)
}

fn scaled(duration: Duration) -> Duration {
    duration.mul_f32(duration_scale())
}

// ---------------------------------------------------------------------------
// Motions: a tween or one spring per component
// ---------------------------------------------------------------------------

enum Motion {
    Tween(Animator),
    Spring {
        springs: Vec<SpringAnimation>,
        delay: Duration,
        begin: Option<Duration>,
        started: bool,
    },
}

impl Motion {
    fn new<T: Animatable>(
        anim: &Anim,
        from: &T,
        to: &T,
        loops: Loops,
        velocity: Option<[f64; 4]>,
    ) -> Motion {
        match &anim.kind {
            AnimKind::Tween { duration, easing } => {
                let mut animator = Animator::new(*duration);
                animator.interpolator = easing.clone();
                animator.start_delay = anim.delay;
                animator.duration_scale = duration_scale();
                animator.repeat_count = match loops {
                    Loops::Count(n) => RepeatCount::Count(n.max(1) - 1),
                    Loops::Infinite => RepeatCount::Infinite,
                };
                Motion::Tween(animator)
            }
            AnimKind::Spring {
                stiffness,
                damping_ratio,
                min_visible_change,
            } => {
                let from = from.to_components();
                let to = to.to_components();
                let springs = (0..T::COMPONENTS.min(4))
                    .map(|i| {
                        let mut spring = SpringAnimation::new(
                            from[i],
                            SpringForce::with(*stiffness, *damping_ratio, to[i]),
                        );
                        spring.set_min_visible_change(*min_visible_change);
                        if let Some(velocity) = velocity {
                            spring.set_velocity(velocity[i]);
                        }
                        spring
                    })
                    .collect();
                Motion::Spring {
                    springs,
                    delay: anim.delay,
                    begin: None,
                    started: false,
                }
            }
        }
    }

    /// Starts at `now` (instead of at the first step).
    fn start_at(&mut self, now: Duration) {
        match self {
            Motion::Tween(animator) => animator.start(now),
            Motion::Spring {
                springs,
                delay,
                begin,
                started,
            } => {
                *begin = Some(now);
                if delay.is_zero() {
                    for spring in springs.iter_mut() {
                        spring.start(now);
                    }
                    *started = true;
                }
            }
        }
    }

    fn velocities(&self) -> Option<[f64; 4]> {
        match self {
            Motion::Spring { springs, .. } => {
                let mut velocity = [0.0; 4];
                for (i, spring) in springs.iter().enumerate() {
                    velocity[i] = spring.velocity();
                }
                Some(velocity)
            }
            Motion::Tween(_) => None,
        }
    }

    /// Retargets running springs (velocity kept).
    fn retarget_springs<T: Animatable>(&mut self, to: &T, now: Duration) -> bool {
        let Motion::Spring {
            springs, started, ..
        } = self
        else {
            return false;
        };
        let to = to.to_components();
        for (i, spring) in springs.iter_mut().enumerate() {
            if *started {
                spring.animate_to_final_position(to[i], now);
            } else {
                spring.spring.final_position = to[i];
            }
        }
        true
    }

    /// Steps to `time`: the value and whether the motion ended.
    fn step<T: Animatable>(&mut self, time: Duration, from: &T, to: &T) -> (T, bool) {
        match self {
            Motion::Tween(animator) => {
                if animator.state() == AnimatorState::Idle {
                    animator.start(time);
                }
                let frame = animator.advance(time);
                let done = frame.ended || animator.state() == AnimatorState::Finished;
                if done {
                    let end = if frame.fraction == 1.0 {
                        to.clone()
                    } else {
                        from.lerp(to, f64::from(frame.fraction))
                    };
                    (end, true)
                } else {
                    (from.lerp(to, f64::from(frame.fraction)), false)
                }
            }
            Motion::Spring {
                springs,
                delay,
                begin,
                started,
            } => {
                let begin = *begin.get_or_insert(time);
                if duration_scale() == 0.0 {
                    return (to.clone(), true);
                }
                if !*started {
                    let start = begin + scaled(*delay);
                    if time < start {
                        let mut components = [0.0; 4];
                        for (i, spring) in springs.iter().enumerate() {
                            components[i] = spring.value();
                        }
                        return (T::from_components(components), false);
                    }
                    for spring in springs.iter_mut() {
                        spring.start(start);
                    }
                    *started = true;
                }
                let mut components = [0.0; 4];
                let mut running = false;
                for (i, spring) in springs.iter_mut().enumerate() {
                    let frame = spring.advance(time);
                    components[i] = frame.value;
                    running |= frame.running;
                }
                if running {
                    (T::from_components(components), false)
                } else {
                    (to.clone(), true)
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Behaviors
// ---------------------------------------------------------------------------

/// A Behavior on a prop (see `crate::reactive`, "Behaviors").
#[derive(Clone)]
pub struct Behavior {
    /// While false, changes jump (QML `Behavior.enabled`).
    pub enabled: Prop<bool>,
    /// Whether it is animating now (read-only).
    pub animating: Memo<bool>,
    anim: Rc<RefCell<Anim>>,
}

impl Behavior {
    /// The motion it uses.
    pub fn anim(&self) -> Anim {
        self.anim.borrow().clone()
    }

    /// Changes the motion (the running animation keeps its old one).
    pub fn set_anim(&self, anim: Anim) {
        *self.anim.borrow_mut() = anim;
    }
}

/// What a prop needs from its Behavior (crate-private protocol between
/// `crate::reactive` and this module).
pub(crate) trait BehaviorHook<T> {
    /// The target value (`Prop::target_value`).
    fn target(&self) -> &Prop<T>;
    /// Animates the visible value from `from` to the (already written)
    /// target `to`; false when the change must jump.
    fn animate_to(&self, from: T, to: T) -> bool;
    /// Stops a running animation where it is.
    fn stop(&self);
}

struct BehaviorRun<T> {
    motion: Motion,
    from: T,
    to: T,
    clock: FrameClock,
    ticker: Option<Subscription>,
}

struct BehaviorState<T: Animatable> {
    enabled: Prop<bool>,
    animating: Prop<bool>,
    anim: Rc<RefCell<Anim>>,
    target: Prop<T>,
    prop: WeakProp<T>,
    run: RefCell<Option<BehaviorRun<T>>>,
    this: Weak<BehaviorState<T>>,
}

impl<T: Animatable> BehaviorState<T> {
    fn step(&self, time: Duration) -> bool {
        let (value, done, finished_run) = {
            let mut slot = self.run.borrow_mut();
            let Some(run) = slot.as_mut() else {
                return false;
            };
            let (value, done) = run.motion.step(time, &run.from, &run.to);
            if done {
                (value, true, slot.take())
            } else {
                (value, false, None)
            }
        };
        drop(finished_run);
        if let Some(prop) = self.prop.upgrade() {
            prop.write_raw(value);
        }
        if done {
            self.animating.set(false);
        }
        !done
    }

    fn register(&self, clock: &FrameClock) -> Subscription {
        let weak = self.this.clone();
        clock.add_ticker(move |time| match weak.upgrade() {
            Some(state) => state.step(time),
            None => false,
        })
    }
}

impl<T: Animatable> BehaviorHook<T> for BehaviorState<T> {
    fn target(&self) -> &Prop<T> {
        &self.target
    }

    fn animate_to(&self, from: T, to: T) -> bool {
        if !self.enabled.get_untracked() {
            return false;
        }
        let Some(prop) = self.prop.upgrade() else {
            return false;
        };
        let clock = match prop.owner_item() {
            Some(item) => {
                let window = untracked(|| item.window());
                match window {
                    Some(window) if untracked(|| window.mapped()) => window.clock(),
                    _ => return false,
                }
            }
            None => FrameClock::app(),
        };
        let anim = self.anim.borrow().clone();
        let old = self.run.borrow_mut().take();
        let mut velocity = None;
        let mut ticker = None;
        let mut running = false;
        if let Some(mut old) = old {
            if old.clock == clock {
                if anim.is_spring() && old.motion.retarget_springs(&to, clock.now()) {
                    old.to = to;
                    *self.run.borrow_mut() = Some(old);
                    return true;
                }
                running = old.ticker.is_some();
                ticker = old.ticker.take();
            }
            velocity = old.motion.velocities();
        }
        if from == to && !running {
            return false;
        }
        let mut motion = Motion::new(&anim, &from, &to, Loops::Count(1), velocity);
        if running {
            motion.start_at(clock.now());
        }
        let ticker = ticker.unwrap_or_else(|| self.register(&clock));
        *self.run.borrow_mut() = Some(BehaviorRun {
            motion,
            from,
            to,
            clock,
            ticker: Some(ticker),
        });
        self.animating.set(true);
        true
    }

    fn stop(&self) {
        let run = self.run.borrow_mut().take();
        if run.is_some() {
            drop(run);
            self.animating.set(false);
        }
    }
}

/// Creates the Behavior of `prop` (called by `Prop::behavior`).
pub(crate) fn new_behavior<T: Animatable>(
    prop: &Prop<T>,
    current: T,
    anim: Anim,
) -> (Behavior, Rc<dyn BehaviorHook<T>>) {
    let anim = Rc::new(RefCell::new(anim));
    let state = Rc::new_cyclic(|this| BehaviorState {
        enabled: Prop::new(true),
        animating: Prop::new(false),
        anim: anim.clone(),
        target: Prop::new(current),
        prop: prop.downgrade(),
        run: RefCell::new(None),
        this: this.clone(),
    });
    let behavior = Behavior {
        enabled: state.enabled.clone(),
        animating: state.animating.read_only(),
        anim,
    };
    (behavior, state)
}

// ---------------------------------------------------------------------------
// Frame clocks
// ---------------------------------------------------------------------------

type Ticker = Rc<RefCell<dyn FnMut(Duration) -> bool>>;

struct ClockState {
    tickers: Vec<(u64, Ticker)>,
    next_id: u64,
    last: Option<Duration>,
    last_tick_at: Option<Duration>,
    interval: Duration,
    fallback: Option<hypertk_core::Timer>,
}

struct ClockInner {
    /// Window clocks: asks the window for a frame. `None`: the app clock.
    request_frame: Option<Box<dyn Fn()>>,
    state: RefCell<ClockState>,
}

/// A frame clock (see the module documentation). Cheap to clone.
#[derive(Clone)]
pub struct FrameClock {
    inner: Rc<ClockInner>,
}

impl PartialEq for FrameClock {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }
}

impl std::fmt::Debug for FrameClock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.inner.state.borrow();
        f.debug_struct("FrameClock")
            .field("app", &self.inner.request_frame.is_none())
            .field("tickers", &state.tickers.len())
            .field("last", &state.last)
            .finish()
    }
}

impl FrameClock {
    fn create(request_frame: Option<Box<dyn Fn()>>) -> FrameClock {
        FrameClock {
            inner: Rc::new(ClockInner {
                request_frame,
                state: RefCell::new(ClockState {
                    tickers: Vec::new(),
                    next_id: 0,
                    last: None,
                    last_tick_at: None,
                    interval: DEFAULT_FRAME_INTERVAL,
                    fallback: None,
                }),
            }),
        }
    }

    /// The thread's app clock (created on first use; its fallback timer
    /// uses `hypertk_core::EventLoop::current()`).
    pub fn app() -> FrameClock {
        APP_CLOCK.with(Clone::clone)
    }

    /// A window's clock: `request_frame` asks the window for a frame (group
    /// C passes a closure that calls `Window::request_frame`).
    pub(crate) fn new_window(request_frame: impl Fn() + 'static) -> FrameClock {
        FrameClock::create(Some(Box::new(request_frame)))
    }

    /// Advances to `time` (monotonic; earlier or equal times are ignored):
    /// runs every ticker inside one batch, drops those that return false,
    /// and, for a window clock with tickers left, requests the next frame.
    pub(crate) fn tick(&self, time: Duration) {
        {
            let mut state = self.inner.state.borrow_mut();
            if state.last.is_some_and(|last| time <= last) {
                return;
            }
            state.last = Some(time);
            state.last_tick_at = Some(monotonic_now());
        }
        let tickers: Vec<(u64, Ticker)> = self.inner.state.borrow().tickers.clone();
        if !tickers.is_empty() {
            batch(|| {
                for (id, ticker) in tickers {
                    if !self.is_registered(id) {
                        continue;
                    }
                    let keep = match ticker.try_borrow_mut() {
                        Ok(mut ticker) => ticker(time),
                        Err(_) => true,
                    };
                    if !keep {
                        self.remove(id);
                    }
                }
            });
        }
        if self.is_active() {
            if let Some(request_frame) = &self.inner.request_frame {
                request_frame();
            }
        } else {
            self.stop_fallback();
        }
    }

    /// The refresh interval learned from presentation feedback.
    pub(crate) fn set_frame_interval(&self, interval: Duration) {
        if interval.is_zero() {
            return;
        }
        let mut state = self.inner.state.borrow_mut();
        if state.interval == interval {
            return;
        }
        state.interval = interval;
        if let Some(timer) = &state.fallback
            && timer.is_active()
        {
            timer.start_repeating(interval);
        }
    }

    /// The time of the last tick (the current monotonic time before the
    /// first).
    pub fn now(&self) -> Duration {
        let last = self.inner.state.borrow().last;
        last.unwrap_or_else(monotonic_now)
    }

    /// The frame interval.
    pub fn frame_interval(&self) -> Duration {
        self.inner.state.borrow().interval
    }

    /// Whether tickers are registered (animations run).
    pub fn is_active(&self) -> bool {
        !self.inner.state.borrow().tickers.is_empty()
    }

    /// Calls `ticker` with each tick's time until it returns false or the
    /// subscription is dropped; registering requests a frame (window
    /// clocks) or arms the fallback timer (the app clock).
    pub fn add_ticker(&self, ticker: impl FnMut(Duration) -> bool + 'static) -> Subscription {
        let id = {
            let mut state = self.inner.state.borrow_mut();
            state.next_id += 1;
            let id = state.next_id;
            let ticker: Ticker = Rc::new(RefCell::new(ticker));
            state.tickers.push((id, ticker));
            id
        };
        match &self.inner.request_frame {
            Some(request_frame) => request_frame(),
            None => self.arm_fallback(),
        }
        let weak = Rc::downgrade(&self.inner);
        Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                FrameClock { inner }.remove(id);
            }
        })
    }

    fn is_registered(&self, id: u64) -> bool {
        self.inner
            .state
            .borrow()
            .tickers
            .iter()
            .any(|(i, _)| *i == id)
    }

    fn remove(&self, id: u64) {
        let removed = {
            let mut state = self.inner.state.borrow_mut();
            let index = state.tickers.iter().position(|(i, _)| *i == id);
            index.map(|index| state.tickers.remove(index))
        };
        // The ticker (and what it captured) drops outside the borrow.
        drop(removed);
    }

    fn arm_fallback(&self) {
        if self.inner.request_frame.is_some() {
            return;
        }
        let interval = {
            let state = self.inner.state.borrow();
            if state
                .fallback
                .as_ref()
                .is_some_and(|timer| timer.is_active())
            {
                return;
            }
            state.interval
        };
        let Some(event_loop) = EventLoop::current() else {
            return;
        };
        let weak = Rc::downgrade(&self.inner);
        let timer = hypertk_core::Timer::new(&event_loop, move || {
            if let Some(inner) = weak.upgrade() {
                FrameClock { inner }.fallback_fired();
            }
        });
        match timer {
            Ok(timer) => {
                timer.start_repeating(interval);
                let old = self.inner.state.borrow_mut().fallback.replace(timer);
                drop(old);
            }
            Err(e) => log::warn!("app frame clock: no fallback timer: {e}"),
        }
    }

    fn stop_fallback(&self) {
        let state = self.inner.state.borrow();
        if let Some(timer) = &state.fallback {
            timer.stop();
        }
    }

    fn fallback_fired(&self) {
        let now = monotonic_now();
        let recent = {
            let state = self.inner.state.borrow();
            state
                .last_tick_at
                .is_some_and(|at| now.saturating_sub(at) < state.interval * 2)
        };
        if !recent {
            self.tick(now);
        }
        if !self.is_active() {
            self.stop_fallback();
        }
    }
}

// ---------------------------------------------------------------------------
// Animations
// ---------------------------------------------------------------------------

/// QML's `loops`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Loops {
    /// Run this many times (at least 1).
    Count(u32),
    /// `Animation.Infinite`.
    Infinite,
}

impl Default for Loops {
    fn default() -> Self {
        Loops::Count(1)
    }
}

impl Loops {
    /// Whether `iterations` completed runs end it.
    fn done(self, iterations: u32) -> bool {
        match self {
            Loops::Count(n) => iterations >= n.max(1),
            Loops::Infinite => false,
        }
    }

    fn total(self, one: Option<Duration>) -> Option<Duration> {
        match self {
            Loops::Count(n) => one.map(|d| d * n.max(1)),
            Loops::Infinite => None,
        }
    }
}

/// A controllable animation. Implemented by the animation types of this
/// module (and only by them: the hidden methods are the protocol of
/// groups).
pub trait Animation {
    /// Starts from the beginning (restarts when running), on its clock.
    fn start(&self);
    /// Stops where it is (the target keeps its current value; `finished`
    /// is not emitted).
    fn stop(&self);
    /// Jumps to the end (the target gets its end value) and emits
    /// `finished`.
    fn complete(&self);
    /// Pauses (no time passes while paused).
    fn pause(&self);
    /// Resumes after `pause`.
    fn resume(&self);
    /// Whether it runs (tracked; paused counts as running, as in QML).
    fn running(&self) -> Memo<bool>;
    /// Emitted when it ends by itself or through `complete`.
    fn finished(&self) -> Signal<()>;
    /// The clock to run on (default: see the module documentation).
    fn set_clock(&self, clock: FrameClock);
    /// The total duration (`None`: springs and infinite loops).
    #[doc(hidden)]
    fn total_duration(&self) -> Option<Duration>;
    /// Group protocol: starts as part of a group at `time` without
    /// registering a ticker of its own.
    #[doc(hidden)]
    fn group_start(&self, time: Duration);
    /// Group protocol: advances to `time`; false once finished.
    #[doc(hidden)]
    fn group_advance(&self, time: Duration) -> bool;
    /// Group protocol: jumps to the end as part of a group's `complete`.
    #[doc(hidden)]
    fn group_complete(&self) {}
}

/// What every standalone animation needs to run on a clock.
struct Driver {
    running: Prop<bool>,
    finished: Signal<()>,
    clock: RefCell<Option<FrameClock>>,
    active_clock: RefCell<Option<FrameClock>>,
    ticker: RefCell<Option<Subscription>>,
    /// Animation time = clock time − offset (time spent paused).
    offset: Cell<Duration>,
    paused_at: Cell<Option<Duration>>,
    started: Cell<bool>,
}

impl Driver {
    fn new() -> Driver {
        Driver {
            running: Prop::new(false),
            finished: Signal::new(),
            clock: RefCell::new(None),
            active_clock: RefCell::new(None),
            ticker: RefCell::new(None),
            offset: Cell::new(Duration::ZERO),
            paused_at: Cell::new(None),
            started: Cell::new(false),
        }
    }

    fn take_ticker(&self) {
        let ticker = self.ticker.borrow_mut().take();
        drop(ticker);
    }
}

/// The protocol of the animation types' shared state.
trait Proto: 'static {
    fn driver(&self) -> &Driver;
    fn proto_start(&self, time: Duration);
    fn proto_advance(&self, time: Duration) -> bool;
    fn proto_complete(&self);
    fn proto_total(&self) -> Option<Duration>;
    fn default_clock(&self) -> FrameClock {
        FrameClock::app()
    }
}

fn register_ticker<P: Proto>(this: &Rc<P>, clock: &FrameClock) {
    let weak = Rc::downgrade(this);
    let ticker = clock.add_ticker(move |time| match weak.upgrade() {
        Some(proto) => drive_tick(&*proto, time),
        None => false,
    });
    let old = this.driver().ticker.borrow_mut().replace(ticker);
    drop(old);
}

fn drive_start<P: Proto>(this: &Rc<P>) {
    let driver = this.driver();
    driver.take_ticker();
    driver.offset.set(Duration::ZERO);
    driver.paused_at.set(None);
    driver.started.set(false);
    let clock = driver
        .clock
        .borrow()
        .clone()
        .unwrap_or_else(|| this.default_clock());
    register_ticker(this, &clock);
    *driver.active_clock.borrow_mut() = Some(clock);
    driver.running.set(true);
}

fn drive_tick<P: Proto + ?Sized>(proto: &P, time: Duration) -> bool {
    let driver = proto.driver();
    if driver.paused_at.get().is_some() {
        return false;
    }
    let time = time.saturating_sub(driver.offset.get());
    if !driver.started.replace(true) {
        proto.proto_start(time);
    }
    if proto.proto_advance(time) {
        return true;
    }
    driver.take_ticker();
    driver.running.set(false);
    driver.finished.emit(());
    false
}

fn drive_stop<P: Proto>(this: &Rc<P>) {
    let driver = this.driver();
    driver.take_ticker();
    driver.paused_at.set(None);
    driver.running.set(false);
}

fn drive_complete<P: Proto>(this: &Rc<P>) {
    let driver = this.driver();
    driver.take_ticker();
    driver.paused_at.set(None);
    batch(|| {
        this.proto_complete();
        driver.running.set(false);
        driver.finished.emit(());
    });
}

fn drive_pause<P: Proto>(this: &Rc<P>) {
    let driver = this.driver();
    if driver.ticker.borrow().is_none() || driver.paused_at.get().is_some() {
        return;
    }
    let clock = driver.active_clock.borrow().clone();
    let now = clock.map_or_else(monotonic_now, |clock| clock.now());
    driver.paused_at.set(Some(now));
    driver.take_ticker();
}

fn drive_resume<P: Proto>(this: &Rc<P>) {
    let driver = this.driver();
    let Some(paused_at) = driver.paused_at.take() else {
        return;
    };
    let clock = driver
        .active_clock
        .borrow()
        .clone()
        .unwrap_or_else(|| this.default_clock());
    let now = clock.now();
    driver
        .offset
        .set(driver.offset.get() + now.saturating_sub(paused_at));
    register_ticker(this, &clock);
}

macro_rules! impl_animation {
    ($ty:ty $(, $generic:ident)?) => {
        impl$(<$generic: Animatable>)? Animation for $ty {
            fn start(&self) {
                drive_start(&self.inner);
            }
            fn stop(&self) {
                drive_stop(&self.inner);
            }
            fn complete(&self) {
                drive_complete(&self.inner);
            }
            fn pause(&self) {
                drive_pause(&self.inner);
            }
            fn resume(&self) {
                drive_resume(&self.inner);
            }
            fn running(&self) -> Memo<bool> {
                self.inner.driver().running.read_only()
            }
            fn finished(&self) -> Signal<()> {
                self.inner.driver().finished.clone()
            }
            fn set_clock(&self, clock: FrameClock) {
                *self.inner.driver().clock.borrow_mut() = Some(clock);
            }
            fn total_duration(&self) -> Option<Duration> {
                self.inner.proto_total()
            }
            fn group_start(&self, time: Duration) {
                let driver = self.inner.driver();
                driver.take_ticker();
                driver.started.set(true);
                self.inner.proto_start(time);
                driver.running.set(true);
            }
            fn group_advance(&self, time: Duration) -> bool {
                let more = self.inner.proto_advance(time);
                if !more {
                    self.inner.driver().running.set(false);
                }
                more
            }
            fn group_complete(&self) {
                self.inner.proto_complete();
                self.inner.driver().running.set(false);
            }
        }
    };
}

// PropertyAnimation -----------------------------------------------------------

struct PropertyRun<T> {
    motion: Motion,
    from: T,
    to: T,
}

struct PropertyInner<T: Animatable> {
    driver: Driver,
    target: RefCell<Option<Prop<T>>>,
    from: RefCell<Option<T>>,
    to: RefCell<Option<T>>,
    anim: RefCell<Anim>,
    loops: Cell<Loops>,
    run: RefCell<Option<PropertyRun<T>>>,
}

impl<T: Animatable> PropertyInner<T> {
    fn ends(&self) -> Option<(Prop<T>, T, T)> {
        let target = self.target.borrow().clone()?;
        let current = target.get_untracked();
        let from = self
            .from
            .borrow()
            .clone()
            .unwrap_or_else(|| current.clone());
        let to = self.to.borrow().clone().unwrap_or(current);
        Some((target, from, to))
    }
}

impl<T: Animatable> Proto for PropertyInner<T> {
    fn driver(&self) -> &Driver {
        &self.driver
    }

    fn proto_start(&self, time: Duration) {
        let Some((target, from, to)) = self.ends() else {
            *self.run.borrow_mut() = None;
            return;
        };
        let anim = self.anim.borrow().clone();
        let mut motion = Motion::new(&anim, &from, &to, self.loops.get(), None);
        motion.start_at(time);
        *self.run.borrow_mut() = Some(PropertyRun {
            motion,
            from: from.clone(),
            to,
        });
        target.write_raw(from);
    }

    fn proto_advance(&self, time: Duration) -> bool {
        let (value, done) = {
            let mut slot = self.run.borrow_mut();
            let Some(run) = slot.as_mut() else {
                return false;
            };
            let (value, done) = run.motion.step(time, &run.from, &run.to);
            if done {
                *slot = None;
            }
            (value, done)
        };
        let target = self.target.borrow().clone();
        if let Some(target) = target {
            target.write_raw(value);
        }
        !done
    }

    fn proto_complete(&self) {
        let run = self.run.borrow_mut().take();
        let end = match run {
            Some(run) => match run.motion {
                Motion::Tween(mut animator) => {
                    let frame = animator.end();
                    if frame.fraction == 1.0 {
                        run.to
                    } else {
                        run.from.lerp(&run.to, f64::from(frame.fraction))
                    }
                }
                Motion::Spring { .. } => run.to,
            },
            None => match self.ends() {
                Some((_, _, to)) => to,
                None => return,
            },
        };
        let target = self.target.borrow().clone();
        if let Some(target) = target {
            target.write_raw(end);
        }
    }

    fn proto_total(&self) -> Option<Duration> {
        let anim = self.anim.borrow();
        let one = anim.tween_duration()?;
        let total = self.loops.get().total(Some(one))?;
        Some(scaled(anim.delay + total))
    }

    fn default_clock(&self) -> FrameClock {
        let target = self.target.borrow().clone();
        target
            .and_then(|target| target.owner_item())
            .and_then(|item| untracked(|| item.window()))
            .map_or_else(FrameClock::app, |window| window.clock())
    }
}

/// Animates a prop (QML `NumberAnimation`, `ColorAnimation`,
/// `PropertyAnimation`, `SpringAnimation`). Cheap to clone.
pub struct PropertyAnimation<T: Animatable> {
    inner: Rc<PropertyInner<T>>,
}

impl<T: Animatable> Clone for PropertyAnimation<T> {
    fn clone(&self) -> Self {
        PropertyAnimation {
            inner: self.inner.clone(),
        }
    }
}

impl<T: Animatable> PropertyAnimation<T> {
    /// An animation of `target` with `anim`; `to` must be set before
    /// `start` (else it animates to the current value).
    pub fn new(target: &Prop<T>, anim: Anim) -> PropertyAnimation<T> {
        PropertyAnimation {
            inner: Rc::new(PropertyInner {
                driver: Driver::new(),
                target: RefCell::new(Some(target.clone())),
                from: RefCell::new(None),
                to: RefCell::new(None),
                anim: RefCell::new(anim),
                loops: Cell::new(Loops::Count(1)),
                run: RefCell::new(None),
            }),
        }
    }

    /// The start value (`None`: the target's value when it starts).
    pub fn set_from(&self, from: Option<T>) {
        *self.inner.from.borrow_mut() = from;
    }

    /// The end value.
    pub fn set_to(&self, to: T) {
        *self.inner.to.borrow_mut() = Some(to);
    }

    /// The motion (takes effect at the next start).
    pub fn set_anim(&self, anim: Anim) {
        *self.inner.anim.borrow_mut() = anim;
    }

    /// The prop to animate.
    pub fn set_target(&self, target: &Prop<T>) {
        *self.inner.target.borrow_mut() = Some(target.clone());
    }

    /// How often to run (tweens only).
    pub fn set_loops(&self, loops: Loops) {
        self.inner.loops.set(loops);
    }
}

impl_animation!(PropertyAnimation<T>, T);

// Groups ----------------------------------------------------------------------

struct GroupInner {
    driver: Driver,
    sequential: bool,
    children: RefCell<Vec<Rc<dyn Animation>>>,
    loops: Cell<Loops>,
    current: Cell<usize>,
    child_start: Cell<Duration>,
    iteration: Cell<u32>,
}

impl GroupInner {
    fn new(sequential: bool) -> GroupInner {
        GroupInner {
            driver: Driver::new(),
            sequential,
            children: RefCell::new(Vec::new()),
            loops: Cell::new(Loops::Count(1)),
            current: Cell::new(0),
            child_start: Cell::new(Duration::ZERO),
            iteration: Cell::new(0),
        }
    }

    fn children(&self) -> Vec<Rc<dyn Animation>> {
        self.children.borrow().clone()
    }

    fn start_iteration(&self, time: Duration) {
        let children = self.children();
        self.current.set(0);
        self.child_start.set(time);
        if self.sequential {
            if let Some(first) = children.first() {
                first.group_start(time);
            }
        } else {
            for child in &children {
                child.group_start(time);
            }
        }
    }

    /// One iteration ended at `end`: the next one starts, or false.
    fn next_iteration(&self, end: Duration) -> bool {
        let iteration = self.iteration.get() + 1;
        self.iteration.set(iteration);
        if self.loops.get().done(iteration) {
            return false;
        }
        self.start_iteration(end);
        true
    }
}

impl Proto for GroupInner {
    fn driver(&self) -> &Driver {
        &self.driver
    }

    fn proto_start(&self, time: Duration) {
        self.iteration.set(0);
        self.start_iteration(time);
    }

    fn proto_advance(&self, time: Duration) -> bool {
        let children = self.children();
        if children.is_empty() {
            return false;
        }
        // Iterations that end within this step without consuming time
        // (only zero-length children) wait for the next step.
        let mut restarts = 0;
        loop {
            if self.sequential {
                let index = self.current.get();
                if index >= children.len() {
                    let end = self.child_start.get();
                    restarts += 1;
                    if !self.next_iteration(end) {
                        return false;
                    }
                    if restarts > 1 && end >= time {
                        return true;
                    }
                    continue;
                }
                let child = &children[index];
                if child.group_advance(time) {
                    return true;
                }
                let start = self.child_start.get();
                let end = child
                    .total_duration()
                    .map(|d| start + d)
                    .filter(|end| *end <= time)
                    .unwrap_or(time);
                self.child_start.set(end);
                self.current.set(index + 1);
                if let Some(next) = children.get(index + 1) {
                    next.group_start(end);
                }
            } else {
                let mut any = false;
                for child in &children {
                    if child.group_advance(time) {
                        any = true;
                    }
                }
                if any {
                    return true;
                }
                let start = self.child_start.get();
                let end = self
                    .proto_total_once()
                    .map(|d| start + d)
                    .filter(|end| *end <= time)
                    .unwrap_or(time);
                restarts += 1;
                if !self.next_iteration(end) {
                    return false;
                }
                if restarts > 1 && end >= time {
                    return true;
                }
            }
        }
    }

    fn proto_complete(&self) {
        let children = self.children();
        let from = if self.sequential {
            self.current.get()
        } else {
            0
        };
        for child in children.iter().skip(from) {
            child.group_complete();
        }
        self.current.set(children.len());
    }

    fn proto_total(&self) -> Option<Duration> {
        self.loops.get().total(self.proto_total_once())
    }
}

impl GroupInner {
    fn proto_total_once(&self) -> Option<Duration> {
        let children = self.children();
        let mut total = Duration::ZERO;
        for child in &children {
            let duration = child.total_duration()?;
            total = if self.sequential {
                total + duration
            } else {
                total.max(duration)
            };
        }
        Some(total)
    }
}

/// Runs its animations one after another (QML `SequentialAnimation`).
#[derive(Clone)]
pub struct SequentialAnimation {
    inner: Rc<GroupInner>,
}

/// Runs its animations together and finishes with the last (QML
/// `ParallelAnimation`).
#[derive(Clone)]
pub struct ParallelAnimation {
    inner: Rc<GroupInner>,
}

impl SequentialAnimation {
    /// An empty sequence.
    pub fn new() -> SequentialAnimation {
        SequentialAnimation {
            inner: Rc::new(GroupInner::new(true)),
        }
    }

    /// Appends an animation (a clone of the handle).
    pub fn add(&self, animation: impl Animation + 'static) {
        self.inner.children.borrow_mut().push(Rc::new(animation));
    }

    /// How often to run the whole sequence.
    pub fn set_loops(&self, loops: Loops) {
        self.inner.loops.set(loops);
    }
}

impl ParallelAnimation {
    /// An empty group.
    pub fn new() -> ParallelAnimation {
        ParallelAnimation {
            inner: Rc::new(GroupInner::new(false)),
        }
    }

    /// Adds an animation (a clone of the handle).
    pub fn add(&self, animation: impl Animation + 'static) {
        self.inner.children.borrow_mut().push(Rc::new(animation));
    }

    /// How often to run the whole group.
    pub fn set_loops(&self, loops: Loops) {
        self.inner.loops.set(loops);
    }
}

impl_animation!(SequentialAnimation);
impl_animation!(ParallelAnimation);

// Pause and script ------------------------------------------------------------

struct PauseInner {
    driver: Driver,
    duration: Duration,
    start: Cell<Duration>,
}

impl Proto for PauseInner {
    fn driver(&self) -> &Driver {
        &self.driver
    }

    fn proto_start(&self, time: Duration) {
        self.start.set(time);
    }

    fn proto_advance(&self, time: Duration) -> bool {
        time < self.start.get() + scaled(self.duration)
    }

    fn proto_complete(&self) {}

    fn proto_total(&self) -> Option<Duration> {
        Some(scaled(self.duration))
    }
}

/// Waits (QML `PauseAnimation`), for use in a sequence.
#[derive(Clone)]
pub struct PauseAnimation {
    inner: Rc<PauseInner>,
}

impl PauseAnimation {
    /// A pause of `duration` (scaled by the duration scale).
    pub fn new(duration: Duration) -> PauseAnimation {
        PauseAnimation {
            inner: Rc::new(PauseInner {
                driver: Driver::new(),
                duration,
                start: Cell::new(Duration::ZERO),
            }),
        }
    }
}

struct ScriptInner {
    driver: Driver,
    f: Rc<dyn Fn()>,
    done: Cell<bool>,
}

impl Proto for ScriptInner {
    fn driver(&self) -> &Driver {
        &self.driver
    }

    fn proto_start(&self, _time: Duration) {
        self.done.set(false);
    }

    fn proto_advance(&self, _time: Duration) -> bool {
        if !self.done.replace(true) {
            let f = self.f.clone();
            f();
        }
        false
    }

    fn proto_complete(&self) {
        self.proto_advance(Duration::ZERO);
    }

    fn proto_total(&self) -> Option<Duration> {
        Some(Duration::ZERO)
    }
}

/// Runs a closure when reached (QML `ScriptAction`), for use in a sequence.
#[derive(Clone)]
pub struct ScriptAction {
    inner: Rc<ScriptInner>,
}

impl ScriptAction {
    /// An action running `f`.
    pub fn new(f: impl Fn() + 'static) -> ScriptAction {
        ScriptAction {
            inner: Rc::new(ScriptInner {
                driver: Driver::new(),
                f: Rc::new(f),
                done: Cell::new(false),
            }),
        }
    }
}

impl_animation!(PauseAnimation);
impl_animation!(ScriptAction);

// Frame animations ------------------------------------------------------------

/// One tick of a [`FrameAnimation`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FrameTick {
    /// The time since the previous tick (zero on the first).
    pub delta: Duration,
    /// The time since it started.
    pub elapsed: Duration,
    /// The number of ticks so far (1 on the first).
    pub count: u64,
}

struct FrameInner {
    triggered: Signal<FrameTick>,
    running: Prop<bool>,
    clock: RefCell<Option<FrameClock>>,
    ticker: RefCell<Option<Subscription>>,
    start: Cell<Option<Duration>>,
    last: Cell<Option<Duration>>,
    count: Cell<u64>,
}

impl FrameInner {
    fn tick(&self, time: Duration) -> bool {
        let start = *self.start.get().get_or_insert(time);
        self.start.set(Some(start));
        let delta = self
            .last
            .get()
            .map_or(Duration::ZERO, |last| time.saturating_sub(last));
        self.last.set(Some(time));
        let count = self.count.get() + 1;
        self.count.set(count);
        self.triggered.emit(FrameTick {
            delta,
            elapsed: time.saturating_sub(start),
            count,
        });
        self.ticker.borrow().is_some()
    }
}

/// Calls its handlers on every tick of its clock while running (Qt's
/// `FrameAnimation`, as hyper-shell's `Spring.qml` uses it). Cheap to clone.
#[derive(Clone)]
pub struct FrameAnimation {
    /// Emitted on every tick while running.
    pub triggered: Signal<FrameTick>,
    inner: Rc<FrameInner>,
}

impl FrameAnimation {
    /// A stopped frame animation on the app clock.
    pub fn new() -> FrameAnimation {
        let triggered = Signal::new();
        FrameAnimation {
            triggered: triggered.clone(),
            inner: Rc::new(FrameInner {
                triggered,
                running: Prop::new(false),
                clock: RefCell::new(None),
                ticker: RefCell::new(None),
                start: Cell::new(None),
                last: Cell::new(None),
                count: Cell::new(0),
            }),
        }
    }

    /// Starts (the first tick comes with the clock's next frame).
    pub fn start(&self) {
        self.stop();
        let inner = &self.inner;
        inner.start.set(None);
        inner.last.set(None);
        inner.count.set(0);
        let clock = inner.clock.borrow().clone().unwrap_or_else(FrameClock::app);
        let weak = Rc::downgrade(inner);
        let ticker = clock.add_ticker(move |time| match weak.upgrade() {
            Some(inner) => inner.tick(time),
            None => false,
        });
        *inner.ticker.borrow_mut() = Some(ticker);
        inner.running.set(true);
    }

    /// Stops.
    pub fn stop(&self) {
        let ticker = self.inner.ticker.borrow_mut().take();
        drop(ticker);
        self.inner.running.set(false);
    }

    /// Whether it runs (tracked).
    pub fn running(&self) -> Memo<bool> {
        self.inner.running.read_only()
    }

    /// The clock to run on.
    pub fn set_clock(&self, clock: FrameClock) {
        *self.inner.clock.borrow_mut() = Some(clock);
    }
}

impl Default for SequentialAnimation {
    fn default() -> Self {
        SequentialAnimation::new()
    }
}

impl Default for ParallelAnimation {
    fn default() -> Self {
        ParallelAnimation::new()
    }
}

impl Default for FrameAnimation {
    fn default() -> Self {
        FrameAnimation::new()
    }
}

#[cfg(test)]
mod tests;
