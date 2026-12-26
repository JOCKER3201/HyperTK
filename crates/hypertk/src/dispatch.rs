//! HyperTK, no upstream counterpart: input from a window into its item
//! tree. Group B (tk-interaction); crate-private.
//!
//! The window (group C) owns one [`WindowInput`] and calls
//! [`WindowInput::handle_event`] for every seat event that names its
//! surface, inside `crate::reactive::batch`, after updating its own state
//! (pointer inside, keyboard focus). [`WindowInput`]:
//! - `Motion`: hover bookkeeping for `HoverHandler`s and the cursor (then
//!   `Window::set_cursor` with the topmost hovered handler's shape, or
//!   `Default`), then the dispatcher (`crate::handlers` documents the tree
//!   it implements), then re-arms the handler timer at the earliest
//!   deadline;
//! - `Key`, `Modifiers`, `KeyboardEnter`, `KeyboardLeave`: the focus model
//!   of `crate::focus` (C has already set `Window::active`);
//! - `Gesture`: nothing (batch 2).
//!
//! It never holds a `RefCell` borrow while calling a handler, a signal or
//! a prop setter (handlers re-enter: they destroy items, move focus, open
//! popups). The dispatcher is moved out of the state while it dispatches;
//! an event delivered re-entrantly from a handler meets an empty
//! dispatcher, and `cancel_all` called from a handler runs once the
//! current event is done.
//!
//! Hover is HyperTK's own (every hover handler under the pointer, with
//! QML's `blocking`), recomputed on every event of a hovering device;
//! items moving under a still pointer update it at the next pointer event.
//!
//! A `ButtonPress` (a second mouse button) while no item has the gesture
//! is delivered as a `Down` of that button, and the release of that button
//! as its `Up`, so that e.g. a right click while the left button is held
//! on an empty area still reaches a handler of the right button.
//!
//! Handler deadlines are on the compositor's clock (`MotionEvent::time`);
//! the window maps them to the monotonic clock with the offset seen at the
//! last motion event. Deadlines that passed are also served before each
//! new motion event.
//!
//! `ItemInteraction` is group B's part of every item (`ItemData`), created
//! with `Default` by group A's `Item::new`.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use hypertk_core::geom::{Point, Rect};
use hypertk_core::{EventLoop, Timer};
use hypertk_input::dispatch::{Dispatcher, InputTree};
use hypertk_input::{
    Button, CursorShape, DeviceClass, DeviceSet, InputEvent, KeyEvent, MotionAction, MotionEvent,
    ViewConfiguration,
};

use crate::handlers::{Handler, PointerEvent, Response, TapHandlerData, same_handler};
use crate::item::{Item, ItemId, WeakItem};
use crate::window::Window;

#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;

/// A key handler registered with `Item::on_key`.
pub(crate) type KeyHandler = Rc<dyn Fn(&KeyEvent) -> bool>;

/// Group B's per-item state (handlers, key handlers, focus flags).
#[derive(Default)]
pub(crate) struct ItemInteraction {
    /// The pointer handlers in attachment order.
    pub(crate) handlers: RefCell<Vec<Rc<dyn Handler>>>,
    /// The handlers that took the current gesture of this item.
    pub(crate) gesture: RefCell<Vec<Rc<dyn Handler>>>,
    /// The item's hover handlers (`blocking`).
    pub(crate) hovers: RefCell<Vec<Weak<crate::handlers::HoverHandlerData>>>,
    /// The item's tap handlers (accessibility `Click`).
    pub(crate) taps: RefCell<Vec<Weak<TapHandlerData>>>,
    /// The flickable whose viewport this item is (accessibility scrolls).
    pub(crate) flickable: RefCell<Option<Weak<crate::flickable::FlickableData>>>,
    /// Focus props, created on first use.
    pub(crate) focus: OnceCell<crate::focus::ItemFocus>,
    /// Key handlers: (id, handler).
    pub(crate) keys: RefCell<Vec<(u64, KeyHandler)>>,
    /// The item is a focus scope.
    pub(crate) focus_scope: Cell<bool>,
}

thread_local! {
    /// Set by a handler's `on_time` that takes its gesture exclusively
    /// (a long press).
    static EXCLUSIVE_REQUEST: Cell<bool> = const { Cell::new(false) };
}

/// Called by a handler from `on_time` to take its gesture exclusively
/// (the dispatcher cancels the item's other handlers and keeps ancestors
/// from intercepting).
pub(crate) fn request_exclusive() {
    EXCLUSIVE_REQUEST.with(|r| r.set(true));
}

/// The touch constants of the window of `item` (Android's defaults at 1 px
/// per dp without a window).
pub(crate) fn config_for(item: &Item) -> ViewConfiguration {
    crate::reactive::untracked(|| item.window())
        .map(|window| window.input().view_configuration())
        .unwrap_or_default()
}

/// The children of `item` in paint order (stable by `z`).
pub(crate) fn paint_order(item: &Item) -> Vec<Item> {
    let mut children = item.children();
    children.sort_by(|a, b| {
        a.z.get_untracked()
            .partial_cmp(&b.z.get_untracked())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    children
}

/// Whether input may reach `item` (and its subtree) at `point` (window
/// coordinates), given that its ancestors accept it.
fn accepts_at(item: &Item, point: Point) -> bool {
    if item.is_destroyed() || !item.visible.get_untracked() || !item.enabled.get_untracked() {
        return false;
    }
    if item.clip.get_untracked() {
        let local = item.map_from_item(point, None);
        let rect = Rect::new(
            0.0,
            0.0,
            item.width.get_untracked(),
            item.height.get_untracked(),
        );
        return rect.contains(local);
    }
    true
}

/// The items under `point`, topmost and deepest first, each before its
/// ancestors (the root last); only items whose own shape contains the
/// point.
pub(crate) fn items_under(root: &Item, point: Point) -> Vec<Item> {
    fn walk(item: &Item, point: Point, out: &mut Vec<Item>) {
        if !accepts_at(item, point) {
            return;
        }
        for child in paint_order(item).iter().rev() {
            walk(child, point, out);
        }
        if item.contains(item.map_from_item(point, None)) {
            out.push(item.clone());
        }
    }
    let mut out = Vec::new();
    walk(root, point, &mut out);
    out
}

/// A handler's event: the pointers mapped into the item.
fn pointer_event<'a>(item: &'a Item, motion: &'a MotionEvent) -> PointerEvent<'a> {
    let pointers: Vec<_> = motion
        .pointers
        .iter()
        .map(|p| {
            let mut p = *p;
            p.position = item.map_from_item(p.position, None);
            p
        })
        .collect();
    let index = match motion.action {
        MotionAction::PointerDown | MotionAction::PointerUp => motion.action_index,
        _ => 0,
    };
    let position = pointers.get(index).map_or(Point::ZERO, |p| p.position);
    PointerEvent {
        motion,
        item,
        position,
        pointers,
    }
}

/// The handlers of `item` that may see an event of `device`.
fn live_handlers(item: &Item, device: DeviceClass, passive: bool) -> Vec<Rc<dyn Handler>> {
    let handlers = item.interaction.handlers.borrow().clone();
    handlers
        .into_iter()
        .filter(|h| h.is_passive() == passive && h.is_enabled() && h.devices().contains(device))
        .collect()
}

/// Cancels a list of handlers.
fn cancel_handlers(handlers: Vec<Rc<dyn Handler>>) {
    for handler in handlers {
        handler.cancel();
    }
}

/// Group B's per-window input state.
pub(crate) struct WindowInput {
    inner: Rc<RefCell<InputState>>,
    focus: crate::focus::WindowFocus,
}

/// The state of a window's input (behind `WindowInput`).
struct InputState {
    dispatcher: Dispatcher<ItemId>,
    registry: HashMap<ItemId, WeakItem>,
    config: ViewConfiguration,
    /// Items whose `gesture` list is not empty.
    gesture_items: Vec<WeakItem>,
    /// Passive handlers following the current press.
    passive: Vec<(WeakItem, Rc<dyn Handler>)>,
    /// Passive handlers that are hovered (they got `HoverEnter`).
    hovered: Vec<(WeakItem, Rc<dyn Handler>)>,
    last_cursor: Option<CursorShape>,
    /// (compositor time, monotonic instant) of the last motion event.
    clock: Option<(Duration, Instant)>,
    /// The button of a `ButtonPress` delivered as a `Down`.
    synth_button: Option<Button>,
    /// The last motion event (the template for cancels).
    last_motion: Option<MotionEvent>,
    dispatching: bool,
    cancel_pending: bool,
    /// Wakes the window at the earliest handler deadline.
    timer: Option<Timer>,
}

impl WindowInput {
    /// The input state of a window (timers on `event_loop`).
    pub(crate) fn new(event_loop: &EventLoop) -> WindowInput {
        let inner = Rc::new(RefCell::new(InputState {
            dispatcher: Dispatcher::new(),
            registry: HashMap::new(),
            config: ViewConfiguration::new(1.0),
            gesture_items: Vec::new(),
            passive: Vec::new(),
            hovered: Vec::new(),
            last_cursor: None,
            clock: None,
            synth_button: None,
            last_motion: None,
            dispatching: false,
            cancel_pending: false,
            timer: None,
        }));
        let weak = Rc::downgrade(&inner);
        let timer = match Timer::new(event_loop, move || {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let now = {
                let state = inner.borrow();
                match state.clock {
                    Some((time, instant)) => time + instant.elapsed(),
                    None => return,
                }
            };
            crate::reactive::batch(|| {
                crate::reactive::untracked(|| fire_due(&inner, now));
            });
            rearm(&inner);
        }) {
            Ok(timer) => Some(timer),
            Err(err) => {
                log::warn!("no input timer (long presses need a pointer event): {err}");
                None
            }
        };
        inner.borrow_mut().timer = timer;
        WindowInput {
            inner,
            focus: crate::focus::WindowFocus::default(),
        }
    }

    /// The touch and gesture constants for the window's dp; called by the
    /// window when `Window::dp` changes (default `ViewConfiguration::new(1.0)`).
    pub(crate) fn set_view_configuration(&self, config: ViewConfiguration) {
        self.inner.borrow_mut().config = config;
    }

    /// The window's touch and gesture constants.
    pub(crate) fn view_configuration(&self) -> ViewConfiguration {
        self.inner.borrow().config
    }

    /// Delivers one seat event to the window's item tree (see the module
    /// documentation).
    pub(crate) fn handle_event(&self, window: &Window, event: &InputEvent) {
        crate::reactive::untracked(|| match event {
            InputEvent::Motion(motion) => self.handle_motion(window, motion),
            InputEvent::Key(key) => crate::focus::handle_key(window, key),
            InputEvent::Modifiers(_) => {}
            InputEvent::KeyboardEnter { .. } | InputEvent::KeyboardLeave { .. } => {
                self.focus.ensure(window);
            }
            InputEvent::Gesture { .. } => {}
        });
    }

    /// Cancels every gesture and clears hover (the window was unmapped,
    /// closed, or a popup grab ended); handlers get `cancel`.
    pub(crate) fn cancel_all(&self, window: &Window) {
        {
            let mut state = self.inner.borrow_mut();
            if state.dispatching {
                state.cancel_pending = true;
                return;
            }
        }
        crate::reactive::untracked(|| self.cancel_now(window));
    }

    /// The focus state (shortcuts, tab chain).
    pub(crate) fn focus(&self) -> &crate::focus::WindowFocus {
        &self.focus
    }

    /// Runs the handler deadlines due at `now` (compositor clock), as the
    /// timer does (tests).
    #[cfg(test)]
    pub(crate) fn advance_time(&self, now: Duration) {
        crate::reactive::batch(|| crate::reactive::untracked(|| fire_due(&self.inner, now)));
    }

    /// The cursor shape last set on the window (tests).
    #[cfg(test)]
    pub(crate) fn last_cursor(&self) -> Option<CursorShape> {
        self.inner.borrow().last_cursor
    }

    fn cancel_now(&self, window: &Window) {
        let (mut dispatcher, registry, template, passive, hovered, gesture_items) = {
            let mut state = self.inner.borrow_mut();
            state.synth_button = None;
            state.last_cursor = None;
            (
                std::mem::take(&mut state.dispatcher),
                std::mem::take(&mut state.registry),
                state.last_motion.clone(),
                std::mem::take(&mut state.passive),
                std::mem::take(&mut state.hovered),
                std::mem::take(&mut state.gesture_items),
            )
        };
        let mut tree = Tree::new(window.content_item(), registry);
        if let Some(template) = &template {
            dispatcher.cancel(&mut tree, template);
        }
        for (_, handler) in passive {
            handler.cancel();
        }
        for (_, handler) in hovered {
            handler.cancel();
        }
        for item in gesture_items.iter().filter_map(WeakItem::upgrade) {
            let handlers = std::mem::take(&mut *item.interaction.gesture.borrow_mut());
            cancel_handlers(handlers);
        }
        let mut state = self.inner.borrow_mut();
        state.dispatcher = dispatcher;
        state.registry = tree.registry.into_inner();
    }

    fn handle_motion(&self, window: &Window, motion: &MotionEvent) {
        {
            let mut state = self.inner.borrow_mut();
            state.clock = Some((motion.time, Instant::now()));
            state.last_motion = Some(motion.clone());
        }
        // Deadlines that passed before this event first.
        fire_due(&self.inner, motion.time);

        let hovering_device = DeviceSet::POINTER.contains(motion.device)
            || matches!(motion.device, DeviceClass::Stylus | DeviceClass::Eraser);
        if hovering_device {
            self.update_hover(window, motion);
        }
        if matches!(
            motion.action,
            MotionAction::HoverEnter | MotionAction::HoverMove | MotionAction::HoverExit
        ) {
            self.rearm();
            return;
        }

        // A second button with no target starts a gesture of its own.
        let mut event = motion.clone();
        {
            let mut state = self.inner.borrow_mut();
            match motion.action {
                MotionAction::ButtonPress => {
                    let id = motion.pointers.first().map_or(0, |p| p.id);
                    if state.synth_button.is_none() && state.dispatcher.targets(id).is_empty() {
                        state.synth_button = motion.action_button;
                        event.action = MotionAction::Down;
                        event.down_time = motion.time;
                    }
                }
                MotionAction::ButtonRelease | MotionAction::Up => {
                    if state.synth_button.is_some() && state.synth_button == motion.action_button {
                        state.synth_button = None;
                        event.action = MotionAction::Up;
                    } else if motion.action == MotionAction::Up {
                        state.synth_button = None;
                    }
                }
                MotionAction::Down | MotionAction::Cancel => state.synth_button = None,
                _ => {}
            }
        }

        let (mut dispatcher, registry, passive) = {
            let mut state = self.inner.borrow_mut();
            state.dispatching = true;
            (
                std::mem::take(&mut state.dispatcher),
                std::mem::take(&mut state.registry),
                std::mem::take(&mut state.passive),
            )
        };
        let mut tree = Tree::new(window.content_item(), registry);
        tree.passive = passive;
        dispatcher.dispatch(&mut tree, &event);
        for id in tree.disallow.drain(..) {
            dispatcher.request_disallow_intercept(id, true);
        }
        let cancel_pending = {
            let mut state = self.inner.borrow_mut();
            state.dispatcher = dispatcher;
            let mut registry = std::mem::take(&mut *tree.registry.borrow_mut());
            if event.action == MotionAction::Down {
                registry.retain(|_, item| item.upgrade().is_some());
            }
            state.registry = registry;
            // Handlers may have added passive followers re-entrantly.
            let mut passive = std::mem::take(&mut tree.passive);
            passive.append(&mut state.passive);
            state.passive = passive;
            for item in tree.gesture_items.drain(..) {
                if !state.gesture_items.contains(&item) {
                    state.gesture_items.push(item);
                }
            }
            state.gesture_items.retain(|item| {
                item.upgrade()
                    .is_some_and(|item| !item.interaction.gesture.borrow().is_empty())
            });
            state.dispatching = false;
            std::mem::replace(&mut state.cancel_pending, false)
        };
        if cancel_pending {
            self.cancel_now(window);
        }
        self.rearm();
    }

    /// Re-arms the timer at the earliest handler deadline.
    fn rearm(&self) {
        rearm(&self.inner);
    }

    /// Hover bookkeeping and the cursor for an event of a hovering device.
    fn update_hover(&self, window: &Window, motion: &MotionEvent) {
        let position = motion.position();
        let leaving = motion.action == MotionAction::HoverExit;
        let root = window.content_item();
        let under = if leaving {
            Vec::new()
        } else {
            items_under(&root, position)
        };

        // The hovered items: topmost first, minus those under a blocking
        // hover handler of an item above them that is not their ancestor.
        let mut blockers: Vec<Item> = Vec::new();
        let mut hovered_items: Vec<Item> = Vec::new();
        for item in &under {
            let blocked = blockers.iter().any(|b| !is_ancestor_of(item, b));
            if blocked {
                continue;
            }
            let blocking = item
                .interaction
                .hovers
                .borrow()
                .iter()
                .filter_map(Weak::upgrade)
                .any(|h| h.is_enabled() && h.devices().contains(motion.device) && h.blocks());
            hovered_items.push(item.clone());
            if blocking {
                blockers.push(item.clone());
            }
        }

        let mut now_hovered: Vec<(WeakItem, Rc<dyn Handler>)> = Vec::new();
        for item in &hovered_items {
            for handler in live_handlers(item, motion.device, true) {
                now_hovered.push((item.downgrade(), handler));
            }
        }
        let previous = std::mem::take(&mut self.inner.borrow_mut().hovered);
        for (item, handler) in &previous {
            if !now_hovered.iter().any(|(_, h)| same_handler(h, handler)) {
                let mut exit = motion.clone();
                exit.action = MotionAction::HoverExit;
                match item.upgrade() {
                    Some(item) => {
                        handler.handle(&pointer_event(&item, &exit));
                    }
                    None => handler.cancel(),
                }
            }
        }
        for (item, handler) in &now_hovered {
            let Some(item) = item.upgrade() else {
                continue;
            };
            let mut hover = motion.clone();
            hover.action = if previous.iter().any(|(_, h)| same_handler(h, handler)) {
                MotionAction::HoverMove
            } else {
                MotionAction::HoverEnter
            };
            handler.handle(&pointer_event(&item, &hover));
        }

        // The cursor: the topmost hovered handler that has an opinion.
        let shape = if leaving {
            None
        } else {
            Some(
                hovered_items
                    .iter()
                    .find_map(|item| {
                        let handlers = item.interaction.handlers.borrow().clone();
                        handlers.iter().find_map(|h| {
                            (h.is_enabled() && h.devices().contains(motion.device))
                                .then(|| h.cursor_shape())
                                .flatten()
                        })
                    })
                    .unwrap_or(CursorShape::Default),
            )
        };
        let changed = {
            let mut state = self.inner.borrow_mut();
            state.hovered = now_hovered;
            let changed = shape.is_some() && state.last_cursor != shape;
            state.last_cursor = shape;
            changed
        };
        if changed && let Some(shape) = shape {
            window.set_cursor(shape);
        }
    }
}

/// Re-arms the window's timer at the earliest handler deadline.
fn rearm(inner: &Rc<RefCell<InputState>>) {
    let state = inner.borrow();
    let Some(timer) = &state.timer else {
        return;
    };
    match (earliest_deadline(&state), state.clock) {
        (Some(deadline), Some((time, instant))) => {
            timer.start_at(instant + deadline.saturating_sub(time));
        }
        _ => timer.stop(),
    }
}

/// Whether `ancestor` is an ancestor of `item` (or the item itself).
fn is_ancestor_of(ancestor: &Item, item: &Item) -> bool {
    let mut current = Some(item.clone());
    while let Some(node) = current {
        if &node == ancestor {
            return true;
        }
        current = node.parent();
    }
    false
}

/// The earliest deadline of the handlers in gestures.
fn earliest_deadline(state: &InputState) -> Option<Duration> {
    let mut earliest: Option<Duration> = None;
    let mut consider = |d: Option<Duration>| {
        if let Some(d) = d {
            earliest = Some(earliest.map_or(d, |e| e.min(d)));
        }
    };
    for item in state.gesture_items.iter().filter_map(WeakItem::upgrade) {
        for handler in item.interaction.gesture.borrow().iter() {
            consider(handler.deadline());
        }
    }
    for (_, handler) in &state.passive {
        consider(handler.deadline());
    }
    earliest
}

/// Calls `on_time` of every handler in a gesture whose deadline is due.
fn fire_due(inner: &Rc<RefCell<InputState>>, now: Duration) {
    let (items, passive) = {
        let state = inner.borrow();
        (
            state
                .gesture_items
                .iter()
                .filter_map(WeakItem::upgrade)
                .collect::<Vec<_>>(),
            state.passive.clone(),
        )
    };
    for item in items {
        let handlers = item.interaction.gesture.borrow().clone();
        for handler in handlers {
            if handler.deadline().is_some_and(|d| d <= now) {
                EXCLUSIVE_REQUEST.with(|r| r.set(false));
                handler.on_time(now);
                if EXCLUSIVE_REQUEST.with(|r| r.replace(false)) {
                    let others: Vec<_> = {
                        let mut gesture = item.interaction.gesture.borrow_mut();
                        let (keep, others): (Vec<_>, Vec<_>) = std::mem::take(&mut *gesture)
                            .into_iter()
                            .partition(|h| same_handler(h, &handler));
                        *gesture = keep;
                        others
                    };
                    cancel_handlers(others);
                    inner
                        .borrow_mut()
                        .dispatcher
                        .request_disallow_intercept(item.id(), true);
                }
            }
        }
    }
    for (_, handler) in passive {
        if handler.deadline().is_some_and(|d| d <= now) {
            handler.on_time(now);
        }
    }
}

/// The item tree as the dispatcher sees it, for one event.
struct Tree {
    root: Item,
    registry: RefCell<HashMap<ItemId, WeakItem>>,
    /// Items that asked that no ancestor intercepts.
    disallow: Vec<ItemId>,
    /// Passive handlers following the current press.
    passive: Vec<(WeakItem, Rc<dyn Handler>)>,
    /// Items that took a gesture during this event.
    gesture_items: Vec<WeakItem>,
}

impl Tree {
    fn new(root: Item, mut registry: HashMap<ItemId, WeakItem>) -> Tree {
        registry.insert(root.id(), root.downgrade());
        Tree {
            root,
            registry: RefCell::new(registry),
            disallow: Vec::new(),
            passive: Vec::new(),
            gesture_items: Vec::new(),
        }
    }

    fn lookup(&self, id: ItemId) -> Option<Item> {
        let weak = self.registry.borrow().get(&id).cloned();
        weak.and_then(|w| w.upgrade())
    }

    /// Records that `item` has a gesture.
    fn note_gesture(&mut self, item: &Item) {
        let weak = item.downgrade();
        if !self.gesture_items.contains(&weak) {
            self.gesture_items.push(weak);
        }
    }

    /// Starts an exclusive gesture of `handler` on `item`.
    fn make_exclusive(&mut self, item: &Item, handler: &Rc<dyn Handler>) {
        let others: Vec<_> = {
            let mut gesture = item.interaction.gesture.borrow_mut();
            let (keep, others): (Vec<_>, Vec<_>) = std::mem::take(&mut *gesture)
                .into_iter()
                .partition(|h| same_handler(h, handler));
            *gesture = if keep.is_empty() {
                vec![handler.clone()]
            } else {
                keep
            };
            others
        };
        cancel_handlers(others);
        self.disallow.push(item.id());
    }

    /// A `Down` (or a synthesized one) on `item`.
    fn handle_down(&mut self, item: &Item, event: &MotionEvent) -> bool {
        let pe = pointer_event(item, event);
        if !item.contains(pe.position) {
            return false;
        }
        // A new gesture: forget a stale one.
        let stale = std::mem::take(&mut *item.interaction.gesture.borrow_mut());
        cancel_handlers(stale);
        let mut taken = Vec::new();
        let mut exclusive = None;
        for handler in live_handlers(item, event.device, false) {
            match handler.handle(&pe) {
                Response::Ignore => {}
                Response::Take => taken.push(handler),
                Response::Exclusive => {
                    if exclusive.is_none() {
                        exclusive = Some(handler.clone());
                    }
                    taken.push(handler);
                }
            }
        }
        if taken.is_empty() {
            return false;
        }
        *item.interaction.gesture.borrow_mut() = taken;
        if let Some(handler) = exclusive {
            self.make_exclusive(item, &handler);
        }
        self.note_gesture(item);
        true
    }

    /// A later event of the gesture of `item`.
    fn handle_gesture(&mut self, item: &Item, event: &MotionEvent) -> bool {
        let handlers = item.interaction.gesture.borrow().clone();
        if handlers.is_empty() {
            return false;
        }
        if event.action == MotionAction::Cancel {
            let handlers = std::mem::take(&mut *item.interaction.gesture.borrow_mut());
            cancel_handlers(handlers);
            return true;
        }
        let pe = pointer_event(item, event);
        for handler in handlers {
            // A handler cancelled by an earlier one's exclusive grab is out.
            if !item
                .interaction
                .gesture
                .borrow()
                .iter()
                .any(|h| same_handler(h, &handler))
            {
                continue;
            }
            if handler.handle(&pe) == Response::Exclusive {
                self.make_exclusive(item, &handler);
            }
        }
        if event.action == MotionAction::Up {
            item.interaction.gesture.borrow_mut().clear();
        } else {
            self.note_gesture(item);
        }
        true
    }
}

impl InputTree for Tree {
    type Node = ItemId;

    fn root(&self) -> ItemId {
        self.root.id()
    }

    fn children(&self, node: ItemId) -> Vec<ItemId> {
        let Some(item) = self.lookup(node) else {
            return Vec::new();
        };
        if item.is_destroyed() {
            return Vec::new();
        }
        let children = paint_order(&item);
        let mut registry = self.registry.borrow_mut();
        children
            .iter()
            .map(|child| {
                registry.insert(child.id(), child.downgrade());
                child.id()
            })
            .collect()
    }

    fn accepts(&self, node: ItemId, point: Point) -> bool {
        self.lookup(node)
            .is_some_and(|item| accepts_at(&item, point))
    }

    fn intercept(&mut self, node: ItemId, event: &MotionEvent) -> bool {
        let Some(item) = self.lookup(node) else {
            return false;
        };
        if item.is_destroyed() {
            return false;
        }
        let candidates = live_handlers(&item, event.device, false);
        if candidates.is_empty() {
            return false;
        }
        let pe = pointer_event(&item, event);
        let mut stealing = Vec::new();
        for handler in candidates {
            if handler.intercept(&pe) {
                stealing.push(handler);
            }
        }
        if stealing.is_empty() {
            return false;
        }
        let stale = std::mem::replace(&mut *item.interaction.gesture.borrow_mut(), stealing);
        let stale: Vec<_> = stale
            .into_iter()
            .filter(|h| {
                !item
                    .interaction
                    .gesture
                    .borrow()
                    .iter()
                    .any(|s| same_handler(s, h))
            })
            .collect();
        cancel_handlers(stale);
        self.note_gesture(&item);
        true
    }

    fn handle(&mut self, node: ItemId, event: &MotionEvent) -> bool {
        let Some(item) = self.lookup(node) else {
            return false;
        };
        if item.is_destroyed() {
            // The target is gone: its gesture ends here.
            let handlers = std::mem::take(&mut *item.interaction.gesture.borrow_mut());
            cancel_handlers(handlers);
            return false;
        }
        match event.action {
            MotionAction::Down => self.handle_down(&item, event),
            MotionAction::Scroll => {
                let pe = pointer_event(&item, event);
                if !item.contains(pe.position) {
                    return false;
                }
                live_handlers(&item, event.device, false)
                    .into_iter()
                    .any(|handler| handler.handle(&pe) != Response::Ignore)
            }
            MotionAction::HoverEnter | MotionAction::HoverMove | MotionAction::HoverExit => false,
            _ => self.handle_gesture(&item, event),
        }
    }

    fn observe(&mut self, event: &MotionEvent) {
        match event.action {
            MotionAction::HoverEnter
            | MotionAction::HoverMove
            | MotionAction::HoverExit
            | MotionAction::Scroll => {}
            MotionAction::Down => {
                let stale = std::mem::take(&mut self.passive);
                for (_, handler) in stale {
                    handler.cancel();
                }
                for item in items_under(&self.root, event.position()) {
                    self.registry
                        .borrow_mut()
                        .insert(item.id(), item.downgrade());
                    let handlers = live_handlers(&item, event.device, true);
                    if handlers.is_empty() {
                        continue;
                    }
                    let pe = pointer_event(&item, event);
                    for handler in handlers {
                        if handler.handle(&pe) != Response::Ignore {
                            self.passive.push((item.downgrade(), handler));
                        }
                    }
                }
            }
            MotionAction::Cancel => {
                for (_, handler) in std::mem::take(&mut self.passive) {
                    handler.cancel();
                }
            }
            _ => {
                let followers = self.passive.clone();
                for (item, handler) in followers {
                    match item.upgrade() {
                        Some(item) if !item.is_destroyed() => {
                            handler.handle(&pointer_event(&item, event));
                        }
                        _ => handler.cancel(),
                    }
                }
                if event.action == MotionAction::Up {
                    self.passive.clear();
                }
            }
        }
    }
}
