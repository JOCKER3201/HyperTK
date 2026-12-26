//! HyperTK, no upstream counterpart: gesture recognition for touchpads and
//! touchscreens, without a UI dependency.
//!
//! The binding interface is `docs/api/hypertk-gestures.md`. In short:
//!
//! - Each consumer (HyperWM's input stack later, a test now) adapts its own
//!   events to this crate's input types: [`TouchEvent`] per slot with the
//!   output's size and density ([`OutputInfo`]), and [`TouchpadEvent`] as
//!   libinput delivers its swipe, pinch and hold gestures.
//! - [`TouchpadRecognizer`] and [`TouchscreenRecognizer`] are pure state
//!   machines over those events and explicit time; they emit
//!   [`GestureEvent`]s (begin, updates, end or cancel) and say when they need
//!   to be woken ([`TouchscreenRecognizer::next_deadline`]).
//! - The bottom edge's swipe is the navigation gesture: its events carry a
//!   [`NavigationState`] (quick swipe, slow swipe, rest) from
//!   [`navigation`].
//! - A [`Router`] offers each gesture's begin to a [`Consumer`] first (the
//!   embedded shell), who takes or declines it, then to the [`Bindings`];
//!   the owner keeps the whole gesture.
//!
//! The toolkit's velocity tracker ([`velocity`]), its gesture detectors
//! (`detectors`, feature `toolkit`) and `ViewConfiguration` ([`config`])
//! live here since fleet 3; `hypertk-input` re-exports them under their old
//! paths. Without the `toolkit` feature the crate depends on no HyperTK UI
//! crate and on no HyperWM crate.

#![forbid(unsafe_code)]

// Moved from hypertk-input (fleet 3); hypertk-input re-exports them.
pub mod config;
#[cfg(feature = "toolkit")]
pub mod detectors;
pub mod motion;
pub mod velocity;

// Shared types of the recognisers (the architect's files).
mod input;
mod types;

// Build phase: gestures-touchpad owns touchpad, router and bindings;
// gestures-touchscreen owns touchscreen and navigation.
mod bindings;
pub mod navigation;
mod router;
mod touchpad;
mod touchscreen;

pub use bindings::{BindError, Binding, BindingId, Bindings, DirectionFilter, Trigger};
pub use config::ViewConfiguration;
pub use input::{TouchEvent, TouchpadEvent};
pub use navigation::{
    NavigationContext, NavigationOutcome, NavigationPhase, NavigationState, NavigationTracker,
};
pub use router::{Consumer, Offer, Owner, RouteContext, Routed, Router};
pub use touchpad::{TouchpadConfig, TouchpadRecognizer};
pub use touchscreen::{EdgeZone, EdgeZones, LongPressConfig, TouchConfig, TouchscreenRecognizer};
pub use types::{
    Direction, Edge, GestureEvent, GestureId, GestureKind, OutputInfo, Phase, PinchDirection,
    Source, Vec2,
};
pub use velocity::{Strategy, VelocityTracker};
