// HyperTK, no upstream counterpart: who gets a recognised gesture
// (ARCHITECTURE.md section 2: the embedded shell is offered its gestures
// first, the bindings get the rest).
//
// Owner in the build phase: gestures-touchpad. The public items below are
// the contract (docs/api/hypertk-gestures.md section 7).

//! The router: a gesture's `Begin` is offered to the consumer, who takes or
//! declines it, then to the bindings; the owner keeps the whole gesture.

use crate::bindings::{BindingId, Bindings};
use crate::types::{GestureEvent, GestureId, Phase, Source};

/// The consumer's answer to an offered gesture.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Offer {
    /// It takes the whole gesture.
    Take,
    /// It leaves it to the bindings.
    Decline,
}

/// Who is offered gestures first (the embedded shell).
pub trait Consumer {
    /// A gesture began (`event.phase` is `Begin`): take it or decline it.
    fn offer(&mut self, event: &GestureEvent) -> Offer;
}

impl<F: FnMut(&GestureEvent) -> Offer> Consumer for F {
    fn offer(&mut self, event: &GestureEvent) -> Offer {
        self(event)
    }
}

/// Who owns a gesture.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Owner {
    /// The consumer took it.
    Consumer,
    /// The consumer declined it and this binding matched.
    Binding(BindingId),
    /// Nobody: the input stays with the client (touchscreen) or goes to it
    /// as pointer gestures (touchpad).
    Nobody,
}

/// The state the bindings depend on, given with each event.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct RouteContext {
    /// The compositor's modifier mask now.
    pub modifiers: u32,
    /// The session is locked: gestures go to the consumer only (the lock
    /// screen), never to bindings.
    pub locked: bool,
    /// A client inhibits shortcuts: only bindings with `ignore_inhibit`
    /// match.
    pub shortcuts_inhibited: bool,
}

/// Where an event goes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Routed {
    /// The gesture's owner (decided at its `Begin`).
    pub owner: Owner,
    /// Only at `Begin` of a touchscreen gesture with an owner other than
    /// `Nobody`: cancel the event's `slots` at the client (`wl_touch.cancel`)
    /// and consume the rest of those fingers' events.
    pub cancel_client_touch: bool,
}

/// The router, shared by every recogniser of a seat.
#[derive(Clone, Debug, Default)]
pub struct Router {
    bindings: Bindings,
    active: Vec<(GestureId, Owner)>,
}

impl Router {
    /// A router with `bindings`.
    pub fn new(bindings: Bindings) -> Router {
        Router {
            bindings,
            active: Vec::new(),
        }
    }

    /// The bindings.
    pub fn bindings(&self) -> &Bindings {
        &self.bindings
    }

    /// The bindings, to change them (gestures under way keep their owner).
    pub fn bindings_mut(&mut self) -> &mut Bindings {
        &mut self.bindings
    }

    /// Routes an event. `Begin`: offered to `consumer` (`Take` → the
    /// consumer), else to the bindings unless `context.locked`, else nobody;
    /// the decision is kept for the gesture. `Update` and `End` of a known
    /// gesture: its owner (`End` forgets it). An event of a gesture whose
    /// `Begin` this router never saw: `None`.
    pub fn route(
        &mut self,
        event: &GestureEvent,
        context: &RouteContext,
        consumer: &mut dyn Consumer,
    ) -> Option<Routed> {
        match event.phase {
            Phase::Begin => {
                let owner = if consumer.offer(event) == Offer::Take {
                    Owner::Consumer
                } else if context.locked {
                    Owner::Nobody
                } else {
                    self.bindings
                        .find(&event.kind, context.modifiers, context.shortcuts_inhibited)
                        .map_or(Owner::Nobody, Owner::Binding)
                };
                // A repeated begin of one id replaces the earlier decision.
                self.active.retain(|(id, _)| *id != event.id);
                self.active.push((event.id, owner));
                Some(Routed {
                    owner,
                    cancel_client_touch: owner != Owner::Nobody
                        && event.kind.source() == Source::Touchscreen,
                })
            }
            Phase::Update => self.owner(event.id).map(|owner| Routed {
                owner,
                cancel_client_touch: false,
            }),
            Phase::End { .. } => {
                let index = self.active.iter().position(|(id, _)| *id == event.id)?;
                let (_, owner) = self.active.remove(index);
                Some(Routed {
                    owner,
                    cancel_client_touch: false,
                })
            }
        }
    }

    /// The owner of a gesture under way.
    pub fn owner(&self, id: GestureId) -> Option<Owner> {
        self.active
            .iter()
            .find(|(active, _)| *active == id)
            .map(|(_, owner)| *owner)
    }

    /// Forgets every gesture under way (the consumer re-registered, the
    /// seat was reset).
    pub fn clear(&mut self) {
        self.active.clear();
    }
}
