//! HyperTK, no upstream counterpart: reactive properties (QML's property
//! model in Rust). Group A (tk-items).
//!
//! # Model
//!
//! A [`Prop<T>`] holds a value or a binding (a closure). Reading a prop
//! with [`Prop::get`] or [`Prop::with`] while a binding, memo or effect
//! evaluates records a dependency of that evaluation on the prop. When a
//! dependency changes, dependents are marked dirty; a binding is
//! re-evaluated lazily: when it is read, or in the settle step when
//! something observes it (an `on_change` handler, an effect, or a binding
//! that is itself observed). Dependencies are dynamic: each evaluation
//! replaces the recorded set.
//!
//! Every read is consistent: reading a dirty binding re-evaluates it first
//! (and, recursively, its dirty dependencies), so no code ever sees a value
//! computed from stale inputs.
//!
//! # Changes, batches and settling
//!
//! - A change is a `set`, an `update`, a binding installed with `bind`, or
//!   a binding whose re-evaluation produced a value `!=` the old one
//!   (`PartialEq` cut-off: equal values propagate nothing).
//! - Outside a batch every `set`/`bind`/`update` settles at once before it
//!   returns. Inside [`batch`] (nested batches count as one; the toolkit
//!   wraps every input event, timer callback, IPC command, frame and
//!   service callback in one), changes are queued and [`settle`] runs
//!   when the outermost batch ends.
//! - [`settle`] runs rounds until nothing is pending: (1) every dirty
//!   binding or memo that has observers is re-evaluated in increasing
//!   height (height = 1 + the largest height of its dependencies; plain
//!   values have height 0), so a value is computed after everything it
//!   depends on; (2) the `on_change` handlers of every prop whose value
//!   changed in the round run, in increasing height, then in subscription
//!   order, each once per round with the final value; (3) effects whose
//!   dependencies changed run in creation order. Writes made by handlers
//!   and effects start the next round. After [`MAX_SETTLE_ROUNDS`] rounds
//!   the rest is dropped with `log::error!("binding loop: ...")`.
//! - A binding that reads itself, directly or through others, while it
//!   evaluates (a cycle) gets the value it had before the evaluation and
//!   logs `log::warn!("binding loop ...")` once per prop. (A binding that
//!   has never produced a value has none to fall back to: such a cycle on
//!   the very first evaluation is a bug of the caller and panics.)
//!
//! # Behaviors
//!
//! A prop with a [`crate::Behavior`] (`Prop::behavior`, for
//! `T: Animatable`) animates every change that is not made with
//! `set_immediate`: the prop keeps the target (`target_value`) and its
//! visible value (`get`) moves from the current value to the target on the
//! frame clock of the prop's item's window (the app clock for props that
//! belong to no item, `crate::animation`). Each animation step is a change
//! (handlers see the intermediate values, as in QML). A change while
//! animating retargets from the current value (a spring keeps its
//! velocity). Changes are not animated while the prop's item is not in a
//! mapped window (they jump), nor while the Behavior's `enabled` is false.
//! A prop with a Behavior counts as observed: its binding is re-evaluated
//! in the settle step, so its animation starts without a reader.
//!
//! # Ownership
//!
//! `Prop` is a shared handle (`Rc`): clones alias one property (QML's
//! `property alias`). A binding owns its closure; a closure that captures
//! a strong handle of the prop it is bound to leaks: capture a
//! [`WeakProp`]. On-change handlers live in the prop
//! ([`Subscription::detach`] keeps them for the prop's lifetime) or in a
//! [`Scope`]. Items own their props, and destroying an item clears every
//! binding, handler and effect it owns (`crate::Item::destroy`), which
//! breaks cycles through captured item handles.
//!
//! # Implementation
//!
//! Every prop, effect and item sync tracker is a node of one dependency
//! graph per thread: a node keeps strong handles of its sources and weak
//! handles of its sinks. A change marks direct sinks `Dirty` and their
//! transitive sinks `Check` ("push"); reading a node brings it up to date
//! by first updating its `Check` sources in order and re-evaluating only
//! when one of them really changed ("pull"), so evaluation is lazy, in
//! dependency order and free of glitches.
//!
//! Everything here is main-thread only (`!Send`).

use std::cell::{Cell, OnceCell, RefCell};
use std::fmt;
use std::rc::{Rc, Weak};

use hypertk_anim::Animatable;

use crate::animation::{Anim, Behavior, BehaviorHook};
use crate::item::{Item, WeakItem};

/// Settle gives up after this many rounds (a binding loop).
pub const MAX_SETTLE_ROUNDS: u32 = 100;

/// A guard for a registration (a handler, an effect, a timer, ...):
/// dropping it cancels the registration; [`Subscription::detach`] keeps it
/// as long as its source lives.
#[must_use = "dropping a Subscription cancels it; call detach() to keep it"]
pub struct Subscription {
    cancel: Option<Box<dyn FnOnce()>>,
}

impl Subscription {
    /// A subscription that runs `cancel` when dropped (not when detached).
    pub fn new(cancel: impl FnOnce() + 'static) -> Subscription {
        Subscription {
            cancel: Some(Box::new(cancel)),
        }
    }

    /// A subscription that cancels nothing.
    pub fn empty() -> Subscription {
        Subscription { cancel: None }
    }

    /// Keeps the registration for the lifetime of its source.
    pub fn detach(mut self) {
        self.cancel = None;
    }

    /// Cancels now (the same as dropping it).
    pub fn cancel(mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel();
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel();
        }
    }
}

impl fmt::Debug for Subscription {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Subscription")
            .field("active", &self.cancel.is_some())
            .finish()
    }
}

/// An owner of subscriptions and effects: dropping or clearing it cancels
/// them, in reverse order of addition. Every item has one
/// (`crate::Item::scope`).
#[derive(Default)]
pub struct Scope {
    owned: RefCell<Vec<Subscription>>,
}

impl Scope {
    /// An empty scope.
    pub fn new() -> Scope {
        Scope::default()
    }

    /// Keeps `subscription` until the scope is cleared or dropped.
    pub fn add(&self, subscription: Subscription) {
        self.owned.borrow_mut().push(subscription);
    }

    /// Runs `f` when the scope is cleared or dropped.
    pub fn on_drop(&self, f: impl FnOnce() + 'static) {
        self.add(Subscription::new(f));
    }

    /// An effect owned by the scope (see [`effect`]).
    pub fn effect(&self, f: impl FnMut() + 'static) {
        self.add(effect(f).into_subscription());
    }

    /// `prop.on_change(handler)` owned by the scope.
    pub fn on_change<T: Clone + PartialEq + 'static>(
        &self,
        prop: &Prop<T>,
        handler: impl Fn(&T) + 'static,
    ) {
        self.add(prop.on_change(handler));
    }

    /// Cancels everything (in reverse order); the scope stays usable.
    pub fn clear(&self) {
        // Cancelling may add to the scope again (a handler that registers
        // something while being torn down): loop until it stays empty.
        loop {
            let owned = std::mem::take(&mut *self.owned.borrow_mut());
            if owned.is_empty() {
                break;
            }
            for subscription in owned.into_iter().rev() {
                drop(subscription);
            }
        }
    }

    /// The number of registrations it holds.
    pub fn len(&self) -> usize {
        self.owned.borrow().len()
    }

    /// Whether it holds none.
    pub fn is_empty(&self) -> bool {
        self.owned.borrow().is_empty()
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        self.clear();
    }
}

// ---------------------------------------------------------------------------
// The dependency graph
// ---------------------------------------------------------------------------

/// How up to date a node is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    /// Up to date.
    Clean,
    /// A transitive source may have changed: check the sources first.
    Check,
    /// A direct source changed (or it was never evaluated).
    Dirty,
}

/// What a node is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Role {
    /// A plain value (no sources).
    Value,
    /// A binding or memo.
    Binding,
    /// An effect.
    Effect,
    /// An item's sync tracker (re-run by the frame pass, not by settle).
    Sink,
}

const QUEUED_OBSERVED: u8 = 1;
const QUEUED_CHANGED: u8 = 2;
const QUEUED_EFFECT: u8 = 4;
const QUEUED_SYNC: u8 = 8;

/// The typed object behind a node.
trait Reactive {
    /// Re-evaluates a binding (returns whether its value changed) or runs
    /// an effect.
    fn recompute(&self) -> bool;
    /// Runs the on-change handlers of a prop.
    fn run_handlers(&self) {}
    /// A sync tracker went stale.
    fn notify(&self) {}
    /// A name for logs.
    fn describe(&self) -> String;
}

/// A node of the dependency graph (type-erased part of every prop, effect
/// and sync tracker).
pub(crate) struct Node {
    id: u64,
    state: Cell<State>,
    role: Cell<Role>,
    evaluating: Cell<bool>,
    height: Cell<u32>,
    /// On-change handlers plus Behaviors: settle keeps such a binding
    /// evaluated.
    observers: Cell<u32>,
    queued: Cell<u8>,
    loop_warned: Cell<bool>,
    mark: Cell<u64>,
    sources: RefCell<Vec<Rc<Node>>>,
    sinks: RefCell<Vec<Weak<Node>>>,
    owner: RefCell<Option<Weak<dyn Reactive>>>,
}

impl Node {
    fn new(role: Role, state: State) -> Rc<Node> {
        Rc::new(Node {
            id: RT.with(|rt| rt.next_id()),
            state: Cell::new(state),
            role: Cell::new(role),
            evaluating: Cell::new(false),
            height: Cell::new(0),
            observers: Cell::new(0),
            queued: Cell::new(0),
            loop_warned: Cell::new(false),
            mark: Cell::new(0),
            sources: RefCell::new(Vec::new()),
            sinks: RefCell::new(Vec::new()),
            owner: RefCell::new(None),
        })
    }

    fn owner(&self) -> Option<Rc<dyn Reactive>> {
        self.owner.borrow().as_ref().and_then(Weak::upgrade)
    }

    fn describe(&self) -> String {
        self.owner()
            .map(|owner| owner.describe())
            .unwrap_or_else(|| format!("node {}", self.id))
    }

    fn take_queued(&self, flag: u8) {
        self.queued.set(self.queued.get() & !flag);
    }
}

struct Frame {
    epoch: u64,
    deps: Vec<Rc<Node>>,
}

/// The per-thread reactive runtime.
struct Runtime {
    batch_depth: Cell<u32>,
    settling: Cell<bool>,
    next_id: Cell<u64>,
    epoch: Cell<u64>,
    /// Tracking frames; `None` is an untracked region.
    frames: RefCell<Vec<Option<Frame>>>,
    observed: RefCell<Vec<Rc<Node>>>,
    changed: RefCell<Vec<Rc<Node>>>,
    effects: RefCell<Vec<Rc<Node>>>,
    sync: RefCell<Vec<Rc<Node>>>,
    /// Effects kept alive by `Effect::detach`.
    detached: RefCell<Vec<Rc<EffectCell>>>,
    next_handler: Cell<u64>,
}

impl Runtime {
    fn next_id(&self) -> u64 {
        let id = self.next_id.get() + 1;
        self.next_id.set(id);
        id
    }

    fn next_epoch(&self) -> u64 {
        let epoch = self.epoch.get() + 1;
        self.epoch.set(epoch);
        epoch
    }

    fn has_pending(&self) -> bool {
        !self.observed.borrow().is_empty()
            || !self.changed.borrow().is_empty()
            || !self.effects.borrow().is_empty()
    }
}

thread_local! {
    static RT: Runtime = const {
        Runtime {
            batch_depth: Cell::new(0),
            settling: Cell::new(false),
            next_id: Cell::new(0),
            epoch: Cell::new(0),
            frames: RefCell::new(Vec::new()),
            observed: RefCell::new(Vec::new()),
            changed: RefCell::new(Vec::new()),
            effects: RefCell::new(Vec::new()),
            sync: RefCell::new(Vec::new()),
            detached: RefCell::new(Vec::new()),
            next_handler: Cell::new(0),
        }
    };
}

fn next_handler_id() -> u64 {
    RT.with(|rt| {
        let id = rt.next_handler.get() + 1;
        rt.next_handler.set(id);
        id
    })
}

/// Pops a tracking frame when dropped (also on unwinding).
struct FrameGuard;

impl Drop for FrameGuard {
    fn drop(&mut self) {
        RT.with(|rt| {
            rt.frames.borrow_mut().pop();
        });
    }
}

fn push_untracked() -> FrameGuard {
    RT.with(|rt| rt.frames.borrow_mut().push(None));
    FrameGuard
}

/// Records a read of `node` in the innermost tracking frame.
fn track_read(node: &Rc<Node>) {
    RT.with(|rt| {
        let mut frames = rt.frames.borrow_mut();
        if let Some(Some(frame)) = frames.last_mut()
            && node.mark.get() != frame.epoch
        {
            node.mark.set(frame.epoch);
            frame.deps.push(node.clone());
        }
    });
}

/// Runs `f` as the evaluation of `node`, then makes what it read the
/// node's sources.
fn run_tracked<R>(node: &Rc<Node>, f: impl FnOnce() -> R) -> R {
    struct Evaluating<'a>(&'a Node);
    impl Drop for Evaluating<'_> {
        fn drop(&mut self) {
            self.0.evaluating.set(false);
        }
    }

    let epoch = RT.with(|rt| {
        let epoch = rt.next_epoch();
        rt.frames.borrow_mut().push(Some(Frame {
            epoch,
            deps: Vec::new(),
        }));
        epoch
    });
    let frame = TrackingFrame { epoch };
    node.evaluating.set(true);
    let evaluating = Evaluating(node);
    let result = f();
    drop(evaluating);
    let deps = frame.take();
    drop(frame);
    set_sources(node, deps);
    result
}

/// Pops the tracking frame pushed by `run_tracked` (also on unwinding) and
/// hands out its dependencies.
struct TrackingFrame {
    epoch: u64,
}

impl TrackingFrame {
    fn take(&self) -> Vec<Rc<Node>> {
        RT.with(|rt| {
            let mut frames = rt.frames.borrow_mut();
            match frames.last_mut() {
                Some(Some(frame)) if frame.epoch == self.epoch => std::mem::take(&mut frame.deps),
                _ => Vec::new(),
            }
        })
    }
}

impl Drop for TrackingFrame {
    fn drop(&mut self) {
        RT.with(|rt| {
            let mut frames = rt.frames.borrow_mut();
            if let Some(Some(frame)) = frames.last()
                && frame.epoch == self.epoch
            {
                frames.pop();
            }
        });
    }
}

/// Replaces the sources of `node` with `deps` (deduplicated), updating the
/// sinks of old and new sources and the node's height.
fn set_sources(node: &Rc<Node>, mut deps: Vec<Rc<Node>>) {
    let (new_mark, old_mark) = RT.with(|rt| (rt.next_epoch(), rt.next_epoch()));
    // Deduplicate and mark the new set.
    deps.retain(|dep| {
        if dep.mark.get() == new_mark || Rc::ptr_eq(dep, node) {
            false
        } else {
            dep.mark.set(new_mark);
            true
        }
    });
    let old = std::mem::take(&mut *node.sources.borrow_mut());
    for source in &old {
        if source.mark.get() != new_mark {
            remove_sink(source, node);
        }
    }
    for source in &old {
        source.mark.set(old_mark);
    }
    let mut height = 0;
    for dep in &deps {
        if dep.mark.get() != old_mark {
            add_sink(dep, node);
        }
        height = height.max(dep.height.get());
    }
    node.height
        .set(if deps.is_empty() && node.role.get() == Role::Value {
            0
        } else {
            height + 1
        });
    *node.sources.borrow_mut() = deps;
}

fn add_sink(source: &Node, sink: &Rc<Node>) {
    let mut sinks = source.sinks.borrow_mut();
    if sinks.len() >= 8 && sinks.len().is_power_of_two() {
        sinks.retain(|weak| weak.strong_count() > 0);
    }
    sinks.push(Rc::downgrade(sink));
}

fn remove_sink(source: &Node, sink: &Node) {
    let target: *const Node = sink;
    source
        .sinks
        .borrow_mut()
        .retain(|weak| weak.strong_count() > 0 && !std::ptr::eq(weak.as_ptr(), target));
}

/// Drops every source of `node`.
fn clear_sources(node: &Rc<Node>) {
    let old = std::mem::take(&mut *node.sources.borrow_mut());
    for source in &old {
        remove_sink(source, node);
    }
}

/// Queues a node that just went stale where its role needs it.
fn on_stale(node: &Rc<Node>) {
    let (flag, role) = match node.role.get() {
        Role::Binding if node.observers.get() > 0 => (QUEUED_OBSERVED, 0),
        Role::Effect => (QUEUED_EFFECT, 1),
        Role::Sink => (QUEUED_SYNC, 2),
        _ => return,
    };
    if node.queued.get() & flag != 0 {
        return;
    }
    node.queued.set(node.queued.get() | flag);
    RT.with(|rt| {
        let list = match role {
            0 => &rt.observed,
            1 => &rt.effects,
            _ => &rt.sync,
        };
        list.borrow_mut().push(node.clone());
    });
}

/// Marks `node` stale (`Check` or `Dirty`). A node that is evaluating is
/// not marked: what changes under it now is a source brought up to date by
/// its own read, so it already sees the new value.
fn mark(node: &Rc<Node>, to: State) {
    if node.evaluating.get() {
        return;
    }
    match node.state.get() {
        State::Clean => {
            node.state.set(to);
            on_stale(node);
            propagate_check(node);
        }
        State::Check if to == State::Dirty => node.state.set(State::Dirty),
        _ => {}
    }
}

fn propagate_check(node: &Node) {
    let sinks = node.sinks.borrow();
    for weak in sinks.iter() {
        if let Some(sink) = weak.upgrade() {
            mark(&sink, State::Check);
        }
    }
}

/// The value of `node` changed: queue its handlers and dirty its sinks.
fn value_changed(node: &Rc<Node>) {
    if node.observers.get() > 0 && node.queued.get() & QUEUED_CHANGED == 0 {
        node.queued.set(node.queued.get() | QUEUED_CHANGED);
        RT.with(|rt| rt.changed.borrow_mut().push(node.clone()));
    }
    let sinks = node.sinks.borrow();
    for weak in sinks.iter() {
        if let Some(sink) = weak.upgrade() {
            mark(&sink, State::Dirty);
        }
    }
}

/// Brings `node` up to date (see the module documentation).
fn update(node: &Rc<Node>) {
    if node.evaluating.get() || node.role.get() == Role::Sink {
        return;
    }
    if node.state.get() == State::Check {
        check_sources(node);
    }
    if node.state.get() == State::Dirty {
        node.state.set(State::Clean);
        if let Some(owner) = node.owner() {
            owner.recompute();
        }
    }
}

/// Updates the sources of a `Check` node in order until one of them
/// changed (the node becomes `Dirty`) or all are up to date (`Clean`).
fn check_sources(node: &Rc<Node>) {
    let mut index = 0;
    loop {
        let source = node.sources.borrow().get(index).cloned();
        let Some(source) = source else { break };
        update(&source);
        if node.state.get() == State::Dirty {
            return;
        }
        index += 1;
    }
    if node.state.get() == State::Check {
        node.state.set(State::Clean);
    }
}

// ---------------------------------------------------------------------------
// Batches and settling
// ---------------------------------------------------------------------------

/// Runs `f` as one batch: changes made inside are settled when the
/// outermost batch ends (before `batch` returns).
pub fn batch<R>(f: impl FnOnce() -> R) -> R {
    struct BatchGuard;
    impl Drop for BatchGuard {
        fn drop(&mut self) {
            let outermost = RT.with(|rt| {
                let depth = rt.batch_depth.get() - 1;
                rt.batch_depth.set(depth);
                depth == 0
            });
            if outermost && !std::thread::panicking() {
                settle();
            }
        }
    }

    RT.with(|rt| rt.batch_depth.set(rt.batch_depth.get() + 1));
    let _guard = BatchGuard;
    f()
}

/// Settles pending changes now (see the module documentation); a no-op
/// inside a batch (the batch settles when it ends) and when nothing is
/// pending.
pub fn settle() {
    let start = RT.with(|rt| {
        if rt.batch_depth.get() > 0 || rt.settling.get() {
            false
        } else {
            rt.settling.set(true);
            true
        }
    });
    if !start {
        return;
    }

    struct SettleGuard;
    impl Drop for SettleGuard {
        fn drop(&mut self) {
            RT.with(|rt| rt.settling.set(false));
        }
    }
    let _settling = SettleGuard;
    let _untracked = push_untracked();

    let mut rounds = 0u32;
    loop {
        if !RT.with(Runtime::has_pending) {
            // Sync notifications last: they only mark items dirty and
            // schedule frames.
            let sync = RT.with(|rt| std::mem::take(&mut *rt.sync.borrow_mut()));
            if sync.is_empty() {
                break;
            }
            for node in sync {
                node.take_queued(QUEUED_SYNC);
                if let Some(owner) = node.owner() {
                    owner.notify();
                }
            }
            continue;
        }
        rounds += 1;
        if rounds > MAX_SETTLE_ROUNDS {
            drop_pending();
            break;
        }

        // (1) Observed bindings, lowest first.
        let mut observed = RT.with(|rt| std::mem::take(&mut *rt.observed.borrow_mut()));
        for node in &observed {
            node.take_queued(QUEUED_OBSERVED);
        }
        observed.sort_by_key(|node| node.height.get());
        for node in &observed {
            update(node);
        }

        // (2) Handlers of changed props, lowest first.
        let mut changed = RT.with(|rt| std::mem::take(&mut *rt.changed.borrow_mut()));
        for node in &changed {
            node.take_queued(QUEUED_CHANGED);
        }
        changed.sort_by_key(|node| node.height.get());
        for node in &changed {
            if let Some(owner) = node.owner() {
                owner.run_handlers();
            }
        }

        // (3) Effects in creation order.
        let mut effects = RT.with(|rt| std::mem::take(&mut *rt.effects.borrow_mut()));
        for node in &effects {
            node.take_queued(QUEUED_EFFECT);
        }
        effects.sort_by_key(|node| node.id);
        for node in &effects {
            update(node);
        }
    }
}

/// Drops everything pending after too many rounds.
fn drop_pending() {
    let (observed, changed, effects) = RT.with(|rt| {
        (
            std::mem::take(&mut *rt.observed.borrow_mut()),
            std::mem::take(&mut *rt.changed.borrow_mut()),
            std::mem::take(&mut *rt.effects.borrow_mut()),
        )
    });
    let mut names: Vec<String> = Vec::new();
    for node in observed.iter().chain(&changed).chain(&effects) {
        node.take_queued(QUEUED_OBSERVED | QUEUED_CHANGED | QUEUED_EFFECT);
        if names.len() < 8 {
            names.push(node.describe());
        }
    }
    log::error!(
        "binding loop: changes still pending after {MAX_SETTLE_ROUNDS} settle rounds, dropped ({})",
        names.join(", ")
    );
}

/// Whether a batch is open on this thread.
pub fn in_batch() -> bool {
    RT.with(|rt| rt.batch_depth.get() > 0)
}

/// Runs `f` without recording dependencies (reads inside are untracked).
pub fn untracked<R>(f: impl FnOnce() -> R) -> R {
    let _guard = push_untracked();
    f()
}

// ---------------------------------------------------------------------------
// Props
// ---------------------------------------------------------------------------

/// A handler of a prop: (connection id, handler).
type PropHandler<T> = (u64, Rc<dyn Fn(&T)>);

/// The shared state of a prop.
struct PropCell<T> {
    node: Rc<Node>,
    value: RefCell<Option<T>>,
    binding: RefCell<Option<Rc<dyn Fn() -> T>>>,
    /// The binding is the default one (`width` bound to `implicit_width`);
    /// any assignment or other binding clears it.
    default_binding: Cell<bool>,
    handlers: RefCell<Vec<PropHandler<T>>>,
    behavior: RefCell<Option<Rc<dyn BehaviorHook<T>>>>,
    owner: OnceCell<WeakItem>,
}

impl<T: Clone + PartialEq + 'static> PropCell<T> {
    fn create(value: Option<T>, binding: Option<Rc<dyn Fn() -> T>>) -> Rc<PropCell<T>> {
        let (role, state) = if binding.is_some() {
            (Role::Binding, State::Dirty)
        } else {
            (Role::Value, State::Clean)
        };
        let cell = Rc::new(PropCell {
            node: Node::new(role, state),
            value: RefCell::new(value),
            binding: RefCell::new(binding),
            default_binding: Cell::new(false),
            handlers: RefCell::new(Vec::new()),
            behavior: RefCell::new(None),
            owner: OnceCell::new(),
        });
        let weak: Weak<dyn Reactive> = Rc::downgrade(&(cell.clone() as Rc<dyn Reactive>));
        *cell.node.owner.borrow_mut() = Some(weak);
        cell
    }

    /// Brings the value up to date (or warns about a binding loop).
    fn refresh(&self) {
        if self.node.evaluating.get() {
            if !self.node.loop_warned.replace(true) {
                log::warn!(
                    "binding loop: {} reads itself while it evaluates; it keeps its old value",
                    self.describe()
                );
            }
            return;
        }
        update(&self.node);
    }

    fn read<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        let value = self.value.borrow();
        match value.as_ref() {
            Some(value) => f(value),
            None => panic!(
                "binding loop: {} reads itself during its first evaluation (it has no value yet)",
                self.describe()
            ),
        }
    }

    /// Writes the visible value; returns whether it changed.
    fn write_value(&self, value: T) -> bool {
        let changed = self.value.borrow().as_ref() != Some(&value);
        if changed {
            *self.value.borrow_mut() = Some(value);
            value_changed(&self.node);
        }
        changed
    }

    /// A new value from an assignment or a binding (Behaviors animate it).
    fn assign(&self, value: T, animate: bool) -> bool {
        let hook = self.behavior.borrow().clone();
        let Some(hook) = hook else {
            return self.write_value(value);
        };
        let target = hook.target();
        let same_target = target.cell.value.borrow().as_ref() == Some(&value);
        if same_target && animate {
            return false;
        }
        target.cell.write_value(value.clone());
        if animate {
            let from = self.value.borrow().clone();
            if let Some(from) = from
                && hook.animate_to(from, value.clone())
            {
                return false;
            }
        }
        hook.stop();
        self.write_value(value)
    }

    /// Removes a binding (the value stays).
    fn drop_binding(&self) {
        self.default_binding.set(false);
        if self.binding.borrow_mut().take().is_some() {
            self.node.role.set(Role::Value);
            clear_sources(&self.node);
            self.node.height.set(0);
            self.node.state.set(State::Clean);
        }
    }
}

impl<T: Clone + PartialEq + 'static> Reactive for PropCell<T> {
    fn recompute(&self) -> bool {
        let binding = self.binding.borrow().clone();
        let Some(binding) = binding else {
            return false;
        };
        let value = run_tracked(&self.node, || binding());
        let first = self.value.borrow().is_none();
        self.assign(value, !first)
    }

    fn run_handlers(&self) {
        let handlers: Vec<PropHandler<T>> = self.handlers.borrow().clone();
        if handlers.is_empty() {
            return;
        }
        for (id, handler) in handlers {
            let alive = self.handlers.borrow().iter().any(|(i, _)| *i == id);
            if !alive {
                continue;
            }
            let Some(value) = self.value.borrow().clone() else {
                return;
            };
            handler(&value);
        }
    }

    fn describe(&self) -> String {
        match self.owner.get().and_then(WeakItem::upgrade) {
            Some(item) => {
                let name = item.debug_name();
                if name.is_empty() {
                    format!("a prop of item {}", item.id().0)
                } else {
                    format!("a prop of item {} ({name})", item.id().0)
                }
            }
            None => format!(
                "a prop of type {} (node {})",
                std::any::type_name::<T>(),
                self.node.id
            ),
        }
    }
}

/// What item destruction needs from a prop of any type.
pub(crate) trait OwnedProp {
    /// Clears the binding (keeping the last value), the handlers and the
    /// Behavior.
    fn clear_for_destroy(&self);
}

impl<T: Clone + PartialEq + 'static> OwnedProp for PropCell<T> {
    fn clear_for_destroy(&self) {
        if self.value.borrow().is_none() && !self.node.evaluating.get() {
            update(&self.node);
        }
        self.drop_binding();
        let handlers = std::mem::take(&mut *self.handlers.borrow_mut());
        if !handlers.is_empty() {
            self.node.observers.set(
                self.node
                    .observers
                    .get()
                    .saturating_sub(handlers.len() as u32),
            );
        }
        drop(handlers);
        let hook = self.behavior.borrow_mut().take();
        if let Some(hook) = hook {
            hook.stop();
            self.node
                .observers
                .set(self.node.observers.get().saturating_sub(1));
        }
    }
}

/// A reactive property: a value or a binding (see the module
/// documentation). Cloning shares the property.
pub struct Prop<T: 'static> {
    cell: Rc<PropCell<T>>,
}

impl<T: 'static> Clone for Prop<T> {
    fn clone(&self) -> Self {
        Prop {
            cell: self.cell.clone(),
        }
    }
}

impl<T: Clone + PartialEq + 'static> Prop<T> {
    /// A prop holding `value`.
    pub fn new(value: T) -> Prop<T> {
        Prop {
            cell: PropCell::create(Some(value), None),
        }
    }

    /// A prop bound to `binding` (evaluated on the first read).
    pub fn bound(binding: impl Fn() -> T + 'static) -> Prop<T> {
        Prop {
            cell: PropCell::create(None, Some(Rc::new(binding))),
        }
    }

    /// The value (re-evaluating a dirty binding first); records a
    /// dependency when called inside a binding, memo or effect.
    pub fn get(&self) -> T {
        self.with(T::clone)
    }

    /// The value without recording a dependency.
    pub fn get_untracked(&self) -> T {
        self.cell.refresh();
        self.cell.read(T::clone)
    }

    /// Calls `f` with a reference to the value (tracked like `get`). `f`
    /// must not write this prop.
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        self.cell.refresh();
        track_read(&self.cell.node);
        self.cell.read(f)
    }

    /// Assigns a value, removing a binding (QML assignment). Animated by a
    /// Behavior.
    pub fn set(&self, value: T) {
        batch(|| {
            self.cell.drop_binding();
            self.cell.assign(value, true);
        });
    }

    /// Assigns a value without animating (a running Behavior animation
    /// stops), removing a binding.
    pub fn set_immediate(&self, value: T) {
        batch(|| {
            self.cell.drop_binding();
            self.cell.assign(value, false);
        });
    }

    /// Mutates the value in place (a change if the result differs);
    /// removes a binding.
    pub fn update(&self, f: impl FnOnce(&mut T)) {
        let hook = self.cell.behavior.borrow().clone();
        let mut value = match hook {
            Some(hook) => hook.target().get_untracked(),
            None => self.get_untracked(),
        };
        f(&mut value);
        self.set(value);
    }

    /// Installs a binding (replacing a value or another binding). Its
    /// result changes are animated by a Behavior.
    pub fn bind(&self, binding: impl Fn() -> T + 'static) {
        self.install_binding(Rc::new(binding), false);
    }

    /// Removes the binding, keeping the current value.
    pub fn unbind(&self) {
        if self.cell.binding.borrow().is_some() {
            self.cell.refresh();
        }
        self.cell.drop_binding();
    }

    /// Whether a binding is installed.
    pub fn is_bound(&self) -> bool {
        self.cell.binding.borrow().is_some()
    }

    /// Calls `handler` with the new value after every change (in the
    /// settle step; see the module documentation). The handler may write
    /// props, including this one.
    pub fn on_change(&self, handler: impl Fn(&T) + 'static) -> Subscription {
        // A binding must have been evaluated once to know its sources.
        self.cell.refresh();
        let id = next_handler_id();
        self.cell.handlers.borrow_mut().push((id, Rc::new(handler)));
        let node = &self.cell.node;
        node.observers.set(node.observers.get() + 1);
        let weak = Rc::downgrade(&self.cell);
        Subscription::new(move || {
            if let Some(cell) = weak.upgrade() {
                // Dropped outside the borrow: a handler may own props whose
                // handlers go with it.
                let removed = {
                    let mut handlers = cell.handlers.borrow_mut();
                    let index = handlers.iter().position(|(i, _)| *i == id);
                    index.map(|index| handlers.remove(index))
                };
                if removed.is_some() {
                    cell.node
                        .observers
                        .set(cell.node.observers.get().saturating_sub(1));
                }
                drop(removed);
            }
        })
    }

    /// A weak handle (for bindings that refer to their own prop or owner).
    pub fn downgrade(&self) -> WeakProp<T> {
        WeakProp {
            cell: Rc::downgrade(&self.cell),
        }
    }

    /// A read-only view of this prop.
    pub fn read_only(&self) -> Memo<T> {
        Memo { prop: self.clone() }
    }

    /// Whether both handles are the same property.
    pub fn ptr_eq(&self, other: &Prop<T>) -> bool {
        Rc::ptr_eq(&self.cell, &other.cell)
    }

    // Crate-private API -----------------------------------------------------

    fn install_binding(&self, binding: Rc<dyn Fn() -> T>, default: bool) {
        batch(|| {
            let cell = &self.cell;
            *cell.binding.borrow_mut() = Some(binding);
            cell.default_binding.set(default);
            let node = &cell.node;
            node.role.set(Role::Binding);
            clear_sources(node);
            let previous = node.state.replace(State::Dirty);
            on_stale(node);
            if previous == State::Clean {
                propagate_check(node);
            }
        });
    }

    /// Installs the default binding (`width` to `implicit_width`): an
    /// assignment or another binding replaces it and clears the mark.
    pub(crate) fn bind_default(&self, binding: impl Fn() -> T + 'static) {
        self.install_binding(Rc::new(binding), true);
    }

    /// Whether the prop still has the binding installed with
    /// [`Prop::bind_default`] (QML: "the width was not assigned").
    pub(crate) fn has_default_binding(&self) -> bool {
        self.cell.default_binding.get()
    }

    /// Writes the visible value without touching the binding or the
    /// Behavior (animation steps, model-driven updates).
    pub(crate) fn write_raw(&self, value: T) {
        batch(|| {
            self.cell.write_value(value);
        });
    }

    /// Makes `item` the owner of this prop (Behaviors use its window's
    /// clock; destroying the item clears the prop). Once per prop.
    pub(crate) fn set_owner(&self, item: WeakItem) -> Weak<dyn OwnedProp> {
        let _ = self.cell.owner.set(item);
        let cell: Rc<dyn OwnedProp> = self.cell.clone();
        Rc::downgrade(&cell)
    }

    /// The owning item.
    pub(crate) fn owner_item(&self) -> Option<Item> {
        self.cell.owner.get().and_then(WeakItem::upgrade)
    }
}

impl<T: Animatable> Prop<T> {
    /// Installs a Behavior that animates changes with `anim` (replacing an
    /// existing one); returns its handle (`enabled`, `animating`). QML's
    /// `Behavior on x { NumberAnimation { ... } }`.
    pub fn behavior(&self, anim: Anim) -> Behavior {
        self.remove_behavior();
        self.cell.refresh();
        let current = self.cell.read(T::clone);
        let (behavior, hook) = crate::animation::new_behavior(self, current, anim);
        *self.cell.behavior.borrow_mut() = Some(hook);
        let node = &self.cell.node;
        node.observers.set(node.observers.get() + 1);
        behavior
    }

    /// Removes the Behavior (a running animation jumps to its target).
    pub fn remove_behavior(&self) {
        let hook = self.cell.behavior.borrow_mut().take();
        if let Some(hook) = hook {
            let node = &self.cell.node;
            node.observers.set(node.observers.get().saturating_sub(1));
            hook.stop();
            let target = hook.target().get_untracked();
            self.write_raw(target);
        }
    }

    /// The value the Behavior animates to (the value itself without one);
    /// QML's `targetValue`. Tracked.
    pub fn target_value(&self) -> T {
        let hook = self.cell.behavior.borrow().clone();
        match hook {
            Some(hook) => {
                // The binding may have a new target to hand over first.
                self.cell.refresh();
                hook.target().get()
            }
            None => self.get(),
        }
    }
}

impl<T: Clone + PartialEq + Default + 'static> Default for Prop<T> {
    fn default() -> Self {
        Prop::new(T::default())
    }
}

impl<T: Clone + PartialEq + fmt::Debug + 'static> fmt::Debug for Prop<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.cell.value.try_borrow() {
            Ok(value) => f.debug_tuple("Prop").field(&*value).finish(),
            Err(_) => f.write_str("Prop(<borrowed>)"),
        }
    }
}

/// A weak handle of a [`Prop`].
pub struct WeakProp<T: 'static> {
    cell: Weak<PropCell<T>>,
}

impl<T: 'static> Clone for WeakProp<T> {
    fn clone(&self) -> Self {
        WeakProp {
            cell: self.cell.clone(),
        }
    }
}

impl<T: Clone + PartialEq + 'static> WeakProp<T> {
    /// The prop, if it still exists.
    pub fn upgrade(&self) -> Option<Prop<T>> {
        self.cell.upgrade().map(|cell| Prop { cell })
    }
}

/// A read-only derived value (QML `readonly property var x: expr`): a
/// binding that cannot be assigned, re-evaluated lazily like any binding.
pub struct Memo<T: 'static> {
    prop: Prop<T>,
}

impl<T: 'static> Clone for Memo<T> {
    fn clone(&self) -> Self {
        Memo {
            prop: self.prop.clone(),
        }
    }
}

impl<T: Clone + PartialEq + 'static> Memo<T> {
    /// A memo computing `f`.
    pub fn new(f: impl Fn() -> T + 'static) -> Memo<T> {
        Memo {
            prop: Prop::bound(f),
        }
    }

    /// The value (tracked).
    pub fn get(&self) -> T {
        self.prop.get()
    }

    /// The value without recording a dependency.
    pub fn get_untracked(&self) -> T {
        self.prop.get_untracked()
    }

    /// Calls `f` with a reference to the value (tracked).
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        self.prop.with(f)
    }

    /// Calls `handler` after every change (see [`Prop::on_change`]).
    pub fn on_change(&self, handler: impl Fn(&T) + 'static) -> Subscription {
        self.prop.on_change(handler)
    }

    /// The prop behind it (crate-private: owners register it).
    pub(crate) fn prop(&self) -> &Prop<T> {
        &self.prop
    }
}

impl<T: Clone + PartialEq + fmt::Debug + 'static> fmt::Debug for Memo<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Memo").field(&self.prop).finish()
    }
}

// ---------------------------------------------------------------------------
// Signals
// ---------------------------------------------------------------------------

/// A signal (QML `signal done(int n)`): handlers run synchronously in
/// connection order when it is emitted (inside the emitter's batch, if
/// any). Emitting from a handler of the same signal is allowed (nested
/// emission). Cloning shares the signal.
pub struct Signal<T: 'static = ()> {
    handlers: Rc<RefCell<Vec<SignalHandler<T>>>>,
}

/// A connected handler: (connection id, handler).
type SignalHandler<T> = (u64, Rc<dyn Fn(&T)>);

impl<T: 'static> Clone for Signal<T> {
    fn clone(&self) -> Self {
        Signal {
            handlers: self.handlers.clone(),
        }
    }
}

impl<T: 'static> Default for Signal<T> {
    fn default() -> Self {
        Signal {
            handlers: Rc::default(),
        }
    }
}

impl<T: 'static> Signal<T> {
    /// A signal without handlers.
    pub fn new() -> Signal<T> {
        Signal::default()
    }

    /// Calls every handler connected now with `value` (handlers connected
    /// during the emission are not called by it).
    pub fn emit(&self, value: T) {
        let snapshot: Vec<SignalHandler<T>> = self.handlers.borrow().clone();
        for (id, handler) in snapshot {
            let connected = self.handlers.borrow().iter().any(|(i, _)| *i == id);
            if connected {
                handler(&value);
            }
        }
    }

    /// Connects a handler.
    pub fn connect(&self, handler: impl Fn(&T) + 'static) -> Subscription {
        let id = next_handler_id();
        self.handlers.borrow_mut().push((id, Rc::new(handler)));
        let weak = Rc::downgrade(&self.handlers);
        Subscription::new(move || {
            if let Some(handlers) = weak.upgrade() {
                let removed = {
                    let mut handlers = handlers.borrow_mut();
                    let index = handlers.iter().position(|(i, _)| *i == id);
                    index.map(|index| handlers.remove(index))
                };
                drop(removed);
            }
        })
    }

    /// The number of connected handlers.
    pub fn handler_count(&self) -> usize {
        self.handlers.borrow().len()
    }
}

impl<T: 'static> fmt::Debug for Signal<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Signal")
            .field("handlers", &self.handlers.borrow().len())
            .finish()
    }
}

// ---------------------------------------------------------------------------
// Effects
// ---------------------------------------------------------------------------

/// The state of an effect.
struct EffectCell {
    node: Rc<Node>,
    f: RefCell<Option<Box<dyn FnMut()>>>,
    disposed: Cell<bool>,
}

impl EffectCell {
    fn run(&self) {
        let f = self.f.borrow_mut().take();
        let Some(mut f) = f else {
            return;
        };
        self.node.state.set(State::Clean);
        run_tracked(&self.node, &mut f);
        if !self.disposed.get() {
            *self.f.borrow_mut() = Some(f);
        }
    }

    fn dispose(&self) {
        if self.disposed.replace(true) {
            return;
        }
        clear_sources(&self.node);
        *self.node.owner.borrow_mut() = None;
        drop(self.f.borrow_mut().take());
    }
}

impl Reactive for EffectCell {
    fn recompute(&self) -> bool {
        if !self.disposed.get() {
            self.run();
        }
        false
    }

    fn describe(&self) -> String {
        format!("effect {}", self.node.id)
    }
}

/// A running effect: dropping it stops it.
#[must_use = "dropping an Effect stops it"]
pub struct Effect {
    subscription: Subscription,
    cell: Rc<EffectCell>,
}

impl Effect {
    /// Keeps the effect running for the rest of the program (prefer
    /// [`Scope::effect`]).
    pub fn detach(self) {
        RT.with(|rt| rt.detached.borrow_mut().push(self.cell.clone()));
        self.subscription.detach();
    }

    /// The effect as a subscription (for scopes).
    pub fn into_subscription(self) -> Subscription {
        self.subscription
    }
}

/// Runs `f` now (tracking what it reads) and again in the settle step
/// whenever something it read changed.
pub fn effect(f: impl FnMut() + 'static) -> Effect {
    let cell = Rc::new(EffectCell {
        node: Node::new(Role::Effect, State::Clean),
        f: RefCell::new(Some(Box::new(f))),
        disposed: Cell::new(false),
    });
    let weak: Weak<dyn Reactive> = Rc::downgrade(&(cell.clone() as Rc<dyn Reactive>));
    *cell.node.owner.borrow_mut() = Some(weak);
    batch(|| cell.run());
    let owned = cell.clone();
    Effect {
        subscription: Subscription::new(move || owned.dispose()),
        cell,
    }
}

/// `effect` that tracks only `key` and runs `action` with its value
/// untracked: for effects that create or destroy objects.
pub(crate) fn watch<K: 'static>(
    key: impl Fn() -> K + 'static,
    action: impl FnMut(K) + 'static,
) -> Effect {
    let action = RefCell::new(action);
    effect(move || {
        let value = key();
        untracked(|| (action.borrow_mut())(value));
    })
}

// ---------------------------------------------------------------------------
// Sync trackers
// ---------------------------------------------------------------------------

struct SinkCell {
    node: Rc<Node>,
    notify: Box<dyn Fn()>,
}

impl Reactive for SinkCell {
    fn recompute(&self) -> bool {
        false
    }

    fn notify(&self) {
        (self.notify)();
    }

    fn describe(&self) -> String {
        format!("sync tracker {}", self.node.id)
    }
}

/// Tracks what a frame-pass step read (an item's group nodes, an
/// element's content) and calls `notify` (at the end of the settle step)
/// when any of it may have changed. Re-run by the frame pass.
pub(crate) struct SyncSink {
    cell: Rc<SinkCell>,
}

impl SyncSink {
    /// A tracker that needs its first run.
    pub(crate) fn new(notify: impl Fn() + 'static) -> SyncSink {
        let cell = Rc::new(SinkCell {
            node: Node::new(Role::Sink, State::Dirty),
            notify: Box::new(notify),
        });
        let weak: Weak<dyn Reactive> = Rc::downgrade(&(cell.clone() as Rc<dyn Reactive>));
        *cell.node.owner.borrow_mut() = Some(weak);
        SyncSink { cell }
    }

    /// Whether something it read changed since the last run (bringing
    /// possibly changed bindings up to date to find out).
    pub(crate) fn needs_run(&self) -> bool {
        let node = &self.cell.node;
        if node.state.get() == State::Check {
            check_sources(node);
        }
        node.state.get() == State::Dirty
    }

    /// Runs `f` tracked: what it reads becomes what the tracker watches.
    pub(crate) fn run<R>(&self, f: impl FnOnce() -> R) -> R {
        let node = &self.cell.node;
        node.state.set(State::Clean);
        node.take_queued(QUEUED_SYNC);
        run_tracked(node, f)
    }

    /// Forces the next `needs_run` to be true and notifies.
    pub(crate) fn invalidate(&self) {
        mark(&self.cell.node, State::Dirty);
        settle();
    }

    /// Forces a run without notifying (the owner is dirty anyway).
    pub(crate) fn invalidate_quiet(&self) {
        self.cell.node.state.set(State::Dirty);
    }

    /// Stops watching (destroyed items).
    pub(crate) fn clear(&self) {
        clear_sources(&self.cell.node);
        self.cell.node.state.set(State::Dirty);
    }
}

#[cfg(test)]
mod tests;
