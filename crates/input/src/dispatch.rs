// Translated from AOSP android17-qpr2-release (Apache-2.0):
//   frameworks/base/core/java/android/view/ViewGroup.java
//     (dispatchTouchEvent, dispatchTransformedTouchEvent,
//      cancelAndClearTouchTargets, removePointersFromTouchTargets,
//      requestDisallowInterceptTouchEvent)
//   frameworks/base/core/java/android/view/MotionEvent.java (split)
// See LICENSE (Apache-2.0) and NOTICE.
//
// PORT: Android keeps the touch targets in each ViewGroup; here one
//   `Dispatcher` keeps them per node of an abstract `InputTree`, so the tree
//   holds no dispatch state.
// PORT: events stay in root (surface) coordinates; nodes convert with their
//   own transforms (`dispatchTransformedTouchEvent` offsets the event).
// PORT: accessibility focus, security filtering, custom drawing order and
//   the consistency verifier are left out; `PFLAG_CANCEL_NEXT_UP_EVENT` has
//   no counterpart (nodes are never detached mid-gesture by the toolkit).
// PORT: `requestDisallowInterceptTouchEvent` walks up the parents recorded
//   while dispatching (the tree has no parent links); like `capture`, a node
//   requests it after `handle` returns, and it applies from the next event.
// PORT: hover follows `dispatchHoverEvent` loosely: one hovered node (the
//   topmost, deepest that answers `HoverEnter` with true) with enter/exit
//   pairs. Scroll goes to the topmost, deepest node that handles it
//   (`dispatchGenericMotionEvent`).
// PORT: pointer capture is HyperTK's (Android's is for relative pointers).

//! Touch dispatch over any tree. Events stay in surface (root) coordinates;
//! nodes convert with their own transforms.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use hypertk_core::geom::Point;

use crate::events::{DeviceClass, MotionAction, MotionEvent};

/// The tree dispatch runs over (the item tree in batch 2; tests use a
/// small one).
pub trait InputTree {
    /// A node handle.
    type Node: Copy + Eq + Hash + std::fmt::Debug;

    /// The root.
    fn root(&self) -> Self::Node;

    /// The children of `node` in paint order (last = topmost).
    fn children(&self, node: Self::Node) -> Vec<Self::Node>;

    /// Whether `node` can take an event at `point` (root coordinates):
    /// visible, enabled, inside its clip and input region.
    fn accepts(&self, node: Self::Node, point: Point) -> bool;

    /// Android's `onInterceptTouchEvent`: a parent returns `true` once its
    /// own gesture is recognised (past the touch slop); the child that had
    /// the gesture gets `Cancel`, the parent gets the rest.
    fn intercept(&mut self, node: Self::Node, event: &MotionEvent) -> bool {
        let _ = (node, event);
        false
    }

    /// Android's `onTouchEvent`: `true` when the node handles the gesture
    /// (only the answer to `Down` and `HoverEnter` matters for targeting).
    fn handle(&mut self, node: Self::Node, event: &MotionEvent) -> bool;

    /// Passive observers see every event before dispatch, without taking it
    /// (the shell's "touchWatch").
    fn observe(&mut self, event: &MotionEvent) {
        let _ = event;
    }
}

/// `TouchTarget.ALL_POINTER_IDS`.
const ALL_POINTER_IDS: u64 = u64::MAX;

/// The bit of a pointer id in a target's id set.
fn id_bit(id: i32) -> u64 {
    1u64 << id.rem_euclid(64)
}

/// Android's `TouchTarget`: a child and the pointers it takes.
#[derive(Clone, Copy, Debug)]
struct TouchTarget<N> {
    child: N,
    pointer_id_bits: u64,
}

/// The dispatch state of one node with children (a `ViewGroup`).
#[derive(Debug)]
struct GroupState<N> {
    /// `mFirstTouchTarget` and its list: the most recently added first.
    targets: Vec<TouchTarget<N>>,
    /// `FLAG_DISALLOW_INTERCEPT`.
    disallow_intercept: bool,
    /// The group took the gesture's `Down` itself (no child did).
    handles_itself: bool,
}

impl<N> Default for GroupState<N> {
    fn default() -> Self {
        GroupState {
            targets: Vec::new(),
            disallow_intercept: false,
            handles_itself: false,
        }
    }
}

/// Android's touch-target bookkeeping: per pointer id the chain that took
/// the `Down`, interception, disallow flags and pointer capture.
#[derive(Debug)]
pub struct Dispatcher<N> {
    groups: HashMap<N, GroupState<N>>,
    /// Child → parent, recorded while dispatching.
    parents: HashMap<N, N>,
    root: Option<N>,
    hovered: Option<N>,
    /// Nodes that answered `HoverEnter` with false in this hover session.
    hover_declined: HashSet<N>,
    captured: Option<N>,
    /// The capture still has to be resolved against the targets.
    capture_pending: bool,
    /// The captured node gets the events directly (it was not the target).
    capture_direct: bool,
}

impl<N: Copy + Eq + Hash + std::fmt::Debug> Default for Dispatcher<N> {
    fn default() -> Self {
        Dispatcher::new()
    }
}

impl<N: Copy + Eq + Hash + std::fmt::Debug> Dispatcher<N> {
    /// No targets.
    pub fn new() -> Dispatcher<N> {
        Dispatcher {
            groups: HashMap::new(),
            parents: HashMap::new(),
            root: None,
            hovered: None,
            hover_declined: HashSet::new(),
            captured: None,
            capture_pending: false,
            capture_direct: false,
        }
    }

    /// Dispatches one event (`ViewGroup.dispatchTouchEvent` from the root);
    /// returns whether a node handled it. Hover events go to the topmost
    /// accepting node with enter/exit pairs as the hovered node changes.
    pub fn dispatch<T: InputTree<Node = N>>(&mut self, tree: &mut T, event: &MotionEvent) -> bool {
        tree.observe(event);
        let root = tree.root();
        self.root = Some(root);
        match event.action {
            MotionAction::HoverEnter | MotionAction::HoverMove => self.dispatch_hover(tree, event),
            MotionAction::HoverExit => {
                self.hover_declined.clear();
                match self.hovered.take() {
                    Some(old) => tree.handle(old, event),
                    None => false,
                }
            }
            MotionAction::Scroll => {
                let mut candidates = Vec::new();
                self.collect_candidates(tree, root, event.position(), &mut candidates);
                candidates.into_iter().any(|node| tree.handle(node, event))
            }
            _ => self.dispatch_touch(tree, root, event),
        }
    }

    /// `requestDisallowInterceptTouchEvent` from `node`: its ancestors do
    /// not intercept until the gesture ends.
    pub fn request_disallow_intercept(&mut self, node: N, disallow: bool) {
        let mut current = node;
        while let Some(&parent) = self.parents.get(&current) {
            self.groups.entry(parent).or_default().disallow_intercept = disallow;
            if Some(parent) == self.root {
                break;
            }
            current = parent;
        }
    }

    /// Sends every pointer's events to `node` until the pointers are up
    /// (drags that leave the node).
    pub fn capture(&mut self, node: N) {
        self.captured = Some(node);
        self.capture_pending = true;
        self.capture_direct = false;
    }

    /// Cancels the current gesture: every target gets `Cancel`.
    pub fn cancel<T: InputTree<Node = N>>(&mut self, tree: &mut T, template: &MotionEvent) {
        let mut cancel = template.clone();
        cancel.action = MotionAction::Cancel;
        cancel.action_index = 0;
        cancel.scroll = None;
        if let (Some(node), true) = (self.captured, self.capture_direct) {
            tree.handle(node, &cancel);
        } else {
            let root = tree.root();
            self.root = Some(root);
            if self.has_gesture(root) {
                self.dispatch_node(tree, root, &cancel);
            }
        }
        self.clear_capture();
        for state in self.groups.values_mut() {
            Self::reset_state(state);
        }
    }

    /// The nodes that currently receive pointer `id`'s events: the chain
    /// from the root to the node that handles them (the last), empty when
    /// no node took the pointer.
    pub fn targets(&self, id: i32) -> Vec<N> {
        if let (Some(node), true) = (self.captured, self.capture_direct) {
            return vec![node];
        }
        let Some(root) = self.root else {
            return Vec::new();
        };
        let bit = id_bit(id);
        let mut chain = Vec::new();
        let mut node = root;
        loop {
            let state = self.groups.get(&node);
            match state.and_then(|s| s.targets.iter().find(|t| t.pointer_id_bits & bit != 0)) {
                Some(target) => {
                    chain.push(node);
                    node = target.child;
                    if chain.len() > self.groups.len() + 1 {
                        // A cycle would be a bug of the tree; stop.
                        break;
                    }
                }
                None => {
                    if !chain.is_empty() || state.is_some_and(|s| s.handles_itself) {
                        chain.push(node);
                    }
                    break;
                }
            }
        }
        chain
    }

    // --------------------------------------------------------------
    // Touch path
    // --------------------------------------------------------------

    fn dispatch_touch<T: InputTree<Node = N>>(
        &mut self,
        tree: &mut T,
        root: N,
        event: &MotionEvent,
    ) -> bool {
        let action = event.action;
        if action == MotionAction::Down {
            // A new gesture ends any capture of the previous one.
            self.clear_capture();
        }
        if let Some(node) = self.captured {
            if self.capture_pending {
                self.capture_pending = false;
                let id = event.pointers.first().map_or(0, |p| p.id);
                if self.targets(id).contains(&node) {
                    // The node already gets the events: keep its ancestors
                    // from intercepting.
                    self.request_disallow_intercept(node, true);
                } else {
                    // Take the gesture from the current targets.
                    let mut cancel = event.clone();
                    cancel.action = MotionAction::Cancel;
                    if self.has_gesture(root) {
                        self.dispatch_node(tree, root, &cancel);
                    }
                    self.capture_direct = true;
                }
            }
            if self.capture_direct {
                let handled = tree.handle(node, event);
                if matches!(action, MotionAction::Up | MotionAction::Cancel) {
                    self.clear_capture();
                }
                return handled;
            }
        }
        let handled = self.dispatch_node(tree, root, event);
        if matches!(action, MotionAction::Up | MotionAction::Cancel) {
            self.clear_capture();
        }
        handled
    }

    fn clear_capture(&mut self) {
        self.captured = None;
        self.capture_pending = false;
        self.capture_direct = false;
    }

    /// Whether `node` (a group) has a gesture in progress.
    fn has_gesture(&self, node: N) -> bool {
        self.groups
            .get(&node)
            .is_some_and(|s| !s.targets.is_empty() || s.handles_itself)
    }

    /// `View.dispatchTouchEvent` for leaves, `ViewGroup.dispatchTouchEvent`
    /// for nodes with children.
    fn dispatch_node<T: InputTree<Node = N>>(
        &mut self,
        tree: &mut T,
        node: N,
        event: &MotionEvent,
    ) -> bool {
        let children = tree.children(node);
        if children.is_empty() {
            tree.handle(node, event)
        } else {
            self.dispatch_group(tree, node, &children, event)
        }
    }

    /// `ViewGroup.dispatchTouchEvent`.
    fn dispatch_group<T: InputTree<Node = N>>(
        &mut self,
        tree: &mut T,
        group: N,
        children: &[N],
        event: &MotionEvent,
    ) -> bool {
        let action = event.action;

        // Handle an initial down: throw away all previous state.
        if action == MotionAction::Down {
            self.cancel_and_clear_touch_targets(tree, group, event);
            Self::reset_state(self.groups.entry(group).or_default());
        }

        // Check for interception.
        let state = self.groups.entry(group).or_default();
        let has_targets = !state.targets.is_empty();
        let intercepted = if action == MotionAction::Down || has_targets {
            if !state.disallow_intercept {
                tree.intercept(group, event)
            } else {
                false
            }
        } else {
            // No touch targets and not an initial down: this group keeps
            // the gesture.
            true
        };

        let canceled = action == MotionAction::Cancel;
        // Mice are never split (Android: `isMouseEvent`).
        let split = event.device == DeviceClass::TouchScreen;
        let mut new_target: Option<N> = None;
        let mut already_dispatched_to_new_target = false;

        if !canceled
            && !intercepted
            && (action == MotionAction::Down || (split && action == MotionAction::PointerDown))
        {
            let action_index = if action == MotionAction::Down {
                0
            } else {
                event.action_index
            };
            if let Some(pointer) = event.pointers.get(action_index) {
                let id_bits_to_assign = if split {
                    id_bit(pointer.id)
                } else {
                    ALL_POINTER_IDS
                };
                // Clean up earlier touch targets for this pointer id.
                self.remove_pointers_from_touch_targets(group, id_bits_to_assign);

                let point = pointer.position;
                // Scan children from front to back.
                for &child in children.iter().rev() {
                    if !tree.accepts(child, point) {
                        continue;
                    }
                    let state = self.groups.entry(group).or_default();
                    if let Some(target) = state.targets.iter_mut().find(|t| t.child == child) {
                        // Already receiving touch: give it the new pointer.
                        target.pointer_id_bits |= id_bits_to_assign;
                        new_target = Some(child);
                        break;
                    }
                    self.parents.insert(child, group);
                    if self.dispatch_transformed_touch_event(
                        tree,
                        event,
                        false,
                        child,
                        id_bits_to_assign,
                    ) {
                        // addTouchTarget: at the head of the list.
                        self.groups.entry(group).or_default().targets.insert(
                            0,
                            TouchTarget {
                                child,
                                pointer_id_bits: id_bits_to_assign,
                            },
                        );
                        new_target = Some(child);
                        already_dispatched_to_new_target = true;
                        break;
                    }
                }

                if new_target.is_none() {
                    // No child took it: assign the pointer to the least
                    // recently added target.
                    let state = self.groups.entry(group).or_default();
                    if let Some(last) = state.targets.last_mut() {
                        last.pointer_id_bits |= id_bits_to_assign;
                        new_target = Some(last.child);
                    }
                }
            }
        }

        // Dispatch to touch targets.
        let mut handled = false;
        let targets = self
            .groups
            .get(&group)
            .map(|s| s.targets.clone())
            .unwrap_or_default();
        if targets.is_empty() {
            // No touch targets: the group handles the event itself.
            handled = tree.handle(group, event);
            if action == MotionAction::Down && handled {
                self.groups.entry(group).or_default().handles_itself = true;
            }
        } else {
            for target in targets {
                if already_dispatched_to_new_target && Some(target.child) == new_target {
                    handled = true;
                    continue;
                }
                let cancel_child = intercepted;
                if self.dispatch_transformed_touch_event(
                    tree,
                    event,
                    cancel_child,
                    target.child,
                    target.pointer_id_bits,
                ) {
                    handled = true;
                }
                if cancel_child {
                    let state = self.groups.entry(group).or_default();
                    state.targets.retain(|t| t.child != target.child);
                    // mFirstTouchTarget is null now: the group receives the
                    // rest of the gesture itself.
                    if state.targets.is_empty() {
                        state.handles_itself = true;
                    }
                }
            }
        }

        // Update the targets for pointer up or cancel.
        if canceled || action == MotionAction::Up {
            Self::reset_state(self.groups.entry(group).or_default());
        } else if split
            && action == MotionAction::PointerUp
            && let Some(pointer) = event.pointers.get(event.action_index)
        {
            self.remove_pointers_from_touch_targets(group, id_bit(pointer.id));
        }
        handled
    }

    /// `dispatchTransformedTouchEvent`: a cancel goes out as it is; other
    /// events are split to the target's pointers.
    fn dispatch_transformed_touch_event<T: InputTree<Node = N>>(
        &mut self,
        tree: &mut T,
        event: &MotionEvent,
        cancel: bool,
        child: N,
        desired_pointer_id_bits: u64,
    ) -> bool {
        if cancel || event.action == MotionAction::Cancel {
            let mut cancel_event = event.clone();
            cancel_event.action = MotionAction::Cancel;
            return self.dispatch_node(tree, child, &cancel_event);
        }
        match split(event, desired_pointer_id_bits) {
            Some(split_event) => self.dispatch_node(tree, child, &split_event),
            // The event has none of the target's pointers.
            None => false,
        }
    }

    /// `cancelAndClearTouchTargets`.
    fn cancel_and_clear_touch_targets<T: InputTree<Node = N>>(
        &mut self,
        tree: &mut T,
        group: N,
        event: &MotionEvent,
    ) {
        let targets = match self.groups.get_mut(&group) {
            Some(state) => std::mem::take(&mut state.targets),
            None => return,
        };
        for target in targets {
            self.dispatch_transformed_touch_event(
                tree,
                event,
                true,
                target.child,
                target.pointer_id_bits,
            );
        }
    }

    /// `removePointersFromTouchTargets`.
    fn remove_pointers_from_touch_targets(&mut self, group: N, pointer_id_bits: u64) {
        if let Some(state) = self.groups.get_mut(&group) {
            for target in &mut state.targets {
                target.pointer_id_bits &= !pointer_id_bits;
            }
            state.targets.retain(|t| t.pointer_id_bits != 0);
        }
    }

    /// `resetTouchState`.
    fn reset_state(state: &mut GroupState<N>) {
        state.targets.clear();
        state.disallow_intercept = false;
        state.handles_itself = false;
    }

    // --------------------------------------------------------------
    // Hover and scroll
    // --------------------------------------------------------------

    /// The nodes under `point`, topmost and deepest first, each before its
    /// ancestors.
    fn collect_candidates<T: InputTree<Node = N>>(
        &self,
        tree: &T,
        node: N,
        point: Point,
        out: &mut Vec<N>,
    ) {
        if !tree.accepts(node, point) {
            return;
        }
        for child in tree.children(node).into_iter().rev() {
            self.collect_candidates(tree, child, point, out);
        }
        out.push(node);
    }

    fn dispatch_hover<T: InputTree<Node = N>>(
        &mut self,
        tree: &mut T,
        event: &MotionEvent,
    ) -> bool {
        let root = tree.root();
        let mut candidates = Vec::new();
        self.collect_candidates(tree, root, event.position(), &mut candidates);
        for node in candidates {
            if self.hover_declined.contains(&node) {
                continue;
            }
            if Some(node) == self.hovered {
                let mut moved = event.clone();
                moved.action = MotionAction::HoverMove;
                return tree.handle(node, &moved);
            }
            self.exit_hovered(tree, event);
            let mut enter = event.clone();
            enter.action = MotionAction::HoverEnter;
            if tree.handle(node, &enter) {
                self.hovered = Some(node);
                return true;
            }
            self.hover_declined.insert(node);
        }
        self.exit_hovered(tree, event);
        false
    }

    fn exit_hovered<T: InputTree<Node = N>>(&mut self, tree: &mut T, event: &MotionEvent) {
        if let Some(old) = self.hovered.take() {
            let mut exit = event.clone();
            exit.action = MotionAction::HoverExit;
            tree.handle(old, &exit);
        }
    }
}

/// `MotionEvent.split`: the event restricted to the pointers in `id_bits`,
/// with `PointerDown`/`PointerUp` turned into `Down`/`Up` for a target's
/// only pointer and into `Move` for pointers the target does not have.
/// `None` when no pointer is left.
fn split(event: &MotionEvent, id_bits: u64) -> Option<MotionEvent> {
    if id_bits == ALL_POINTER_IDS || event.pointers.iter().all(|p| id_bits & id_bit(p.id) != 0) {
        return Some(event.clone());
    }
    let pointers: Vec<_> = event
        .pointers
        .iter()
        .filter(|p| id_bits & id_bit(p.id) != 0)
        .copied()
        .collect();
    if pointers.is_empty() {
        return None;
    }
    let mut out = event.clone();
    match event.action {
        MotionAction::PointerDown | MotionAction::PointerUp => {
            let action_id = event.pointers.get(event.action_index).map(|p| p.id);
            match action_id.and_then(|id| pointers.iter().position(|p| p.id == id)) {
                Some(index) if pointers.len() == 1 => {
                    out.action = if event.action == MotionAction::PointerDown {
                        MotionAction::Down
                    } else {
                        MotionAction::Up
                    };
                    out.action_index = index;
                }
                Some(index) => out.action_index = index,
                None => {
                    out.action = MotionAction::Move;
                    out.action_index = 0;
                }
            }
        }
        _ => out.action_index = 0,
    }
    out.pointers = pointers;
    Some(out)
}
