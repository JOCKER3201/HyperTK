// HyperTK, no upstream counterpart: gesture bindings.
//
// Matching and shadowing follow Hyprland 0.57.2's trackpad gestures
// (BSD-3-Clause, read for behaviour:
// src/managers/input/trackpad/TrackpadGestures.cpp, GestureTypes.hpp: a
// binding names a finger count, a direction class and a modifier mask; the
// first match in insertion order wins; a binding that an earlier one would
// always shadow is refused). See LICENSES/BSD-3-Clause-Hyprland.txt and
// NOTICE.
//
// Owner in the build phase: gestures-touchpad. The public items below are
// the contract (docs/api/hypertk-gestures.md section 7).

//! Gesture bindings: what the compositor does with a gesture its consumer
//! declined.

use std::fmt;

use crate::types::{Direction, Edge, GestureKind, PinchDirection};

/// What a binding reacts to.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Trigger {
    /// [`GestureKind::TouchpadSwipe`].
    TouchpadSwipe,
    /// [`GestureKind::TouchpadPinch`].
    TouchpadPinch,
    /// [`GestureKind::TouchpadHold`].
    TouchpadHold,
    /// [`GestureKind::EdgeSwipe`] from this edge.
    EdgeSwipe(Edge),
    /// [`GestureKind::TouchSwipe`].
    TouchSwipe,
    /// [`GestureKind::TouchPinch`].
    TouchPinch,
    /// [`GestureKind::LongPress`].
    LongPress,
}

/// Which directions a binding accepts (Hyprland's direction classes).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum DirectionFilter {
    /// Any (Hyprland's `swipe` for swipes, `pinch` for pinches); the only
    /// filter for edge swipes, holds and long presses.
    Any,
    /// Left or right (swipes).
    Horizontal,
    /// Up or down (swipes).
    Vertical,
    /// Left (swipes).
    Left,
    /// Right (swipes).
    Right,
    /// Up (swipes).
    Up,
    /// Down (swipes).
    Down,
    /// [`PinchDirection::In`](crate::PinchDirection::In) (pinches).
    PinchIn,
    /// [`PinchDirection::Out`](crate::PinchDirection::Out) (pinches).
    PinchOut,
}

/// A binding.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Binding {
    /// What it reacts to.
    pub trigger: Trigger,
    /// The exact finger count (1 for edge swipes and long presses).
    pub fingers: u32,
    /// The directions.
    pub direction: DirectionFilter,
    /// The exact modifier mask the compositor reports (xkb's depressed,
    /// latched and locked modifiers as the compositor combines them).
    pub modifiers: u32,
    /// It also acts while shortcuts are inhibited (Hyprland's
    /// `disable_inhibit` per gesture).
    pub ignore_inhibit: bool,
}

/// A binding's handle in its [`Bindings`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct BindingId(pub u32);

/// Why a binding was refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BindError {
    /// An earlier binding with the same trigger, finger count and modifiers
    /// accepts every direction this one does.
    Shadowed(BindingId),
    /// The direction does not fit the trigger (a pinch direction for a
    /// swipe, a swipe direction for a pinch, anything but `Any` for an edge
    /// swipe, a hold or a long press), or the finger count is 0, or not 1
    /// for an edge swipe or a long press.
    Invalid,
}

impl fmt::Display for BindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BindError::Shadowed(id) => write!(f, "shadowed by gesture binding {}", id.0),
            BindError::Invalid => f.write_str("direction or finger count does not fit the trigger"),
        }
    }
}

impl std::error::Error for BindError {}

/// The bindings, in insertion order.
#[derive(Clone, Debug, Default)]
pub struct Bindings {
    entries: Vec<(BindingId, Binding)>,
    next_id: u32,
}

impl Bindings {
    /// No bindings.
    pub fn new() -> Bindings {
        Bindings::default()
    }

    /// Adds a binding after the others.
    pub fn add(&mut self, binding: Binding) -> Result<BindingId, BindError> {
        if !binding.is_valid() {
            return Err(BindError::Invalid);
        }
        // Hyprland's "overshadowed" check: only an earlier binding over the
        // new one, never the other way round.
        if let Some((earlier, _)) = self.entries.iter().find(|(_, other)| {
            other.trigger == binding.trigger
                && other.fingers == binding.fingers
                && other.modifiers == binding.modifiers
                && covers(other.direction, binding.direction)
        }) {
            return Err(BindError::Shadowed(*earlier));
        }
        let id = BindingId(self.next_id);
        // Ids are never reused; running out of them is out of reach (four
        // billion bindings) but must not wrap onto a live id.
        self.next_id = self.next_id.checked_add(1).ok_or(BindError::Invalid)?;
        self.entries.push((id, binding));
        Ok(id)
    }

    /// Removes a binding.
    pub fn remove(&mut self, id: BindingId) -> Option<Binding> {
        let index = self.entries.iter().position(|(entry, _)| *entry == id)?;
        Some(self.entries.remove(index).1)
    }

    /// A binding.
    pub fn get(&self, id: BindingId) -> Option<&Binding> {
        self.entries
            .iter()
            .find(|(entry, _)| *entry == id)
            .map(|(_, binding)| binding)
    }

    /// Every binding in order.
    pub fn iter(&self) -> impl Iterator<Item = (BindingId, &Binding)> + '_ {
        self.entries.iter().map(|(id, binding)| (*id, binding))
    }

    /// Removes every binding.
    pub fn clear(&mut self) {
        // `next_id` stays: ids are never reused.
        self.entries.clear();
    }

    /// The first binding for a gesture of `kind` under `modifiers`;
    /// bindings without `ignore_inhibit` are skipped while `inhibited`.
    pub fn find(&self, kind: &GestureKind, modifiers: u32, inhibited: bool) -> Option<BindingId> {
        let (trigger, direction) = trigger_of(kind);
        self.entries
            .iter()
            .find(|(_, binding)| {
                binding.trigger == trigger
                    && binding.fingers == kind.fingers()
                    && binding.modifiers == modifiers
                    && covers(binding.direction, direction)
                    && (!inhibited || binding.ignore_inhibit)
            })
            .map(|(id, _)| *id)
    }
}

impl Binding {
    /// The finger count and direction fit the trigger.
    fn is_valid(&self) -> bool {
        use DirectionFilter as D;
        let single_finger = matches!(self.trigger, Trigger::EdgeSwipe(_) | Trigger::LongPress);
        if self.fingers == 0 || (single_finger && self.fingers != 1) {
            return false;
        }
        match self.trigger {
            Trigger::TouchpadSwipe | Trigger::TouchSwipe => matches!(
                self.direction,
                D::Any | D::Horizontal | D::Vertical | D::Left | D::Right | D::Up | D::Down
            ),
            Trigger::TouchpadPinch | Trigger::TouchPinch => {
                matches!(self.direction, D::Any | D::PinchIn | D::PinchOut)
            }
            Trigger::EdgeSwipe(_) | Trigger::TouchpadHold | Trigger::LongPress => {
                self.direction == D::Any
            }
        }
    }
}

/// `a` accepts every direction `b` does: equal, `a` is `Any`, or `a` is the
/// axis of `b`.
fn covers(a: DirectionFilter, b: DirectionFilter) -> bool {
    use DirectionFilter as D;
    a == b
        || a == D::Any
        || (a == D::Horizontal && matches!(b, D::Left | D::Right))
        || (a == D::Vertical && matches!(b, D::Up | D::Down))
}

/// The trigger a gesture of `kind` matches and its direction as a filter
/// value (`Any` for kinds without a direction).
fn trigger_of(kind: &GestureKind) -> (Trigger, DirectionFilter) {
    match *kind {
        GestureKind::TouchpadSwipe { direction, .. } => {
            (Trigger::TouchpadSwipe, swipe_filter(direction))
        }
        GestureKind::TouchpadPinch { direction, .. } => {
            (Trigger::TouchpadPinch, pinch_filter(direction))
        }
        GestureKind::TouchpadHold { .. } => (Trigger::TouchpadHold, DirectionFilter::Any),
        GestureKind::EdgeSwipe { edge } => (Trigger::EdgeSwipe(edge), DirectionFilter::Any),
        GestureKind::TouchSwipe { direction, .. } => (Trigger::TouchSwipe, swipe_filter(direction)),
        GestureKind::TouchPinch { direction, .. } => (Trigger::TouchPinch, pinch_filter(direction)),
        GestureKind::LongPress => (Trigger::LongPress, DirectionFilter::Any),
    }
}

fn swipe_filter(direction: Direction) -> DirectionFilter {
    match direction {
        Direction::Left => DirectionFilter::Left,
        Direction::Right => DirectionFilter::Right,
        Direction::Up => DirectionFilter::Up,
        Direction::Down => DirectionFilter::Down,
    }
}

fn pinch_filter(direction: PinchDirection) -> DirectionFilter {
    match direction {
        PinchDirection::In => DirectionFilter::PinchIn,
        PinchDirection::Out => DirectionFilter::PinchOut,
    }
}
