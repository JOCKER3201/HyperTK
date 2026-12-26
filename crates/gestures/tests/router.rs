// HyperTK, no upstream counterpart: tests of the gesture router and the
// bindings.
//
// Expected behaviour from docs/api/hypertk-gestures.md section 7 and, for
// matching and shadowing, Hyprland 0.57.2's trackpad gestures
// (src/managers/input/trackpad/TrackpadGestures.cpp, BSD-3-Clause:
// `addGesture` refuses a gesture an earlier one with the same finger count
// and modifiers overshadows, checking only earlier over later; the first
// matching gesture in insertion order wins).

use std::time::Duration;

use hypertk_gestures::{
    BindError, Binding, BindingId, Bindings, Consumer, Direction, DirectionFilter, Edge,
    GestureEvent, GestureId, GestureKind, Offer, Owner, Phase, PinchDirection, RouteContext,
    Routed, Router, Trigger,
};

fn binding(trigger: Trigger, fingers: u32, direction: DirectionFilter) -> Binding {
    Binding {
        trigger,
        fingers,
        direction,
        modifiers: 0,
        ignore_inhibit: false,
    }
}

fn event(id: GestureId, phase: Phase, kind: GestureKind) -> GestureEvent {
    GestureEvent::new(id, Duration::from_millis(10), phase, kind)
}

const SWIPE3_LEFT: GestureKind = GestureKind::TouchpadSwipe {
    fingers: 3,
    direction: Direction::Left,
};

fn decline(_: &GestureEvent) -> Offer {
    Offer::Decline
}

fn take(_: &GestureEvent) -> Offer {
    Offer::Take
}

/// A consumer that records what it was offered.
struct Recorder {
    answer: Offer,
    offered: Vec<(GestureId, Phase)>,
}

impl Consumer for Recorder {
    fn offer(&mut self, event: &GestureEvent) -> Offer {
        self.offered.push((event.id, event.phase));
        self.answer
    }
}

// ---------------------------------------------------------------------------
// Router

#[test]
fn consumer_takes_the_whole_gesture() {
    let mut bindings = Bindings::new();
    bindings
        .add(binding(Trigger::TouchpadSwipe, 3, DirectionFilter::Any))
        .unwrap();
    let mut router = Router::new(bindings);
    let mut consumer = Recorder {
        answer: Offer::Take,
        offered: Vec::new(),
    };
    let id = GestureId::next();
    let context = RouteContext::default();

    let routed = router.route(
        &event(id, Phase::Begin, SWIPE3_LEFT),
        &context,
        &mut consumer,
    );
    assert_eq!(
        routed,
        Some(Routed {
            owner: Owner::Consumer,
            cancel_client_touch: false
        })
    );
    assert_eq!(router.owner(id), Some(Owner::Consumer));
    let routed = router.route(
        &event(id, Phase::Update, SWIPE3_LEFT),
        &context,
        &mut consumer,
    );
    assert_eq!(routed.map(|r| r.owner), Some(Owner::Consumer));
    let routed = router.route(
        &event(id, Phase::End { cancelled: false }, SWIPE3_LEFT),
        &context,
        &mut consumer,
    );
    assert_eq!(routed.map(|r| r.owner), Some(Owner::Consumer));
    // The consumer saw only the Begin.
    assert_eq!(consumer.offered, vec![(id, Phase::Begin)]);
    // End forgets the gesture.
    assert_eq!(router.owner(id), None);
    assert_eq!(
        router.route(
            &event(id, Phase::Update, SWIPE3_LEFT),
            &context,
            &mut consumer
        ),
        None
    );
}

#[test]
fn declined_gesture_goes_to_the_matching_binding() {
    let mut bindings = Bindings::new();
    let pinch = bindings
        .add(binding(Trigger::TouchpadPinch, 3, DirectionFilter::Any))
        .unwrap();
    let swipe = bindings
        .add(binding(
            Trigger::TouchpadSwipe,
            3,
            DirectionFilter::Horizontal,
        ))
        .unwrap();
    assert_ne!(pinch, swipe);
    let mut router = Router::new(bindings);
    let id = GestureId::next();
    let routed = router
        .route(
            &event(id, Phase::Begin, SWIPE3_LEFT),
            &RouteContext::default(),
            &mut decline,
        )
        .unwrap();
    assert_eq!(routed.owner, Owner::Binding(swipe));
    assert!(!routed.cancel_client_touch);
    let routed = router
        .route(
            &event(id, Phase::End { cancelled: true }, SWIPE3_LEFT),
            &RouteContext::default(),
            &mut decline,
        )
        .unwrap();
    assert_eq!(routed.owner, Owner::Binding(swipe));
}

#[test]
fn nobody_when_no_binding_matches() {
    let mut bindings = Bindings::new();
    bindings
        .add(binding(Trigger::TouchpadSwipe, 4, DirectionFilter::Any))
        .unwrap();
    let mut router = Router::new(bindings);
    let id = GestureId::next();
    let context = RouteContext::default();
    let routed = router
        .route(
            &event(id, Phase::Begin, SWIPE3_LEFT),
            &context,
            &mut decline,
        )
        .unwrap();
    assert_eq!(
        routed,
        Routed {
            owner: Owner::Nobody,
            cancel_client_touch: false
        }
    );
    // Nobody is still routed for the rest of the gesture.
    let routed = router.route(
        &event(id, Phase::Update, SWIPE3_LEFT),
        &context,
        &mut decline,
    );
    assert_eq!(routed.map(|r| r.owner), Some(Owner::Nobody));
    let routed = router.route(
        &event(id, Phase::End { cancelled: false }, SWIPE3_LEFT),
        &context,
        &mut decline,
    );
    assert_eq!(routed.map(|r| r.owner), Some(Owner::Nobody));
    assert_eq!(router.owner(id), None);
}

#[test]
fn locked_session_skips_the_bindings() {
    let mut bindings = Bindings::new();
    let mut ignoring = binding(Trigger::TouchpadSwipe, 3, DirectionFilter::Any);
    ignoring.ignore_inhibit = true;
    bindings.add(ignoring).unwrap();
    let mut router = Router::new(bindings);
    let locked = RouteContext {
        locked: true,
        ..RouteContext::default()
    };
    let id = GestureId::next();
    let routed = router
        .route(&event(id, Phase::Begin, SWIPE3_LEFT), &locked, &mut decline)
        .unwrap();
    assert_eq!(routed.owner, Owner::Nobody);
    // The consumer (the lock screen) still gets it when it takes it.
    let id = GestureId::next();
    let routed = router
        .route(&event(id, Phase::Begin, SWIPE3_LEFT), &locked, &mut take)
        .unwrap();
    assert_eq!(routed.owner, Owner::Consumer);
}

#[test]
fn inhibited_shortcuts_leave_only_ignore_inhibit_bindings() {
    let mut bindings = Bindings::new();
    let plain = bindings
        .add(binding(Trigger::TouchpadSwipe, 3, DirectionFilter::Left))
        .unwrap();
    let mut ignoring = binding(Trigger::TouchpadSwipe, 3, DirectionFilter::Right);
    ignoring.ignore_inhibit = true;
    let ignoring = bindings.add(ignoring).unwrap();
    let mut router = Router::new(bindings);
    let inhibited = RouteContext {
        shortcuts_inhibited: true,
        ..RouteContext::default()
    };

    let routed = router
        .route(
            &event(GestureId::next(), Phase::Begin, SWIPE3_LEFT),
            &inhibited,
            &mut decline,
        )
        .unwrap();
    assert_eq!(routed.owner, Owner::Nobody);
    let right = GestureKind::TouchpadSwipe {
        fingers: 3,
        direction: Direction::Right,
    };
    let routed = router
        .route(
            &event(GestureId::next(), Phase::Begin, right),
            &inhibited,
            &mut decline,
        )
        .unwrap();
    assert_eq!(routed.owner, Owner::Binding(ignoring));
    // Not inhibited: the plain binding matches.
    let routed = router
        .route(
            &event(GestureId::next(), Phase::Begin, SWIPE3_LEFT),
            &RouteContext::default(),
            &mut decline,
        )
        .unwrap();
    assert_eq!(routed.owner, Owner::Binding(plain));
}

#[test]
fn modifiers_must_match_exactly() {
    let mut bindings = Bindings::new();
    let mut with_super = binding(Trigger::TouchpadSwipe, 3, DirectionFilter::Any);
    with_super.modifiers = 0x40;
    let id = bindings.add(with_super).unwrap();
    let mut router = Router::new(bindings);
    let routed = |router: &mut Router, modifiers: u32| {
        router
            .route(
                &event(GestureId::next(), Phase::Begin, SWIPE3_LEFT),
                &RouteContext {
                    modifiers,
                    ..RouteContext::default()
                },
                &mut decline,
            )
            .unwrap()
            .owner
    };
    assert_eq!(routed(&mut router, 0x40), Owner::Binding(id));
    assert_eq!(routed(&mut router, 0), Owner::Nobody);
    assert_eq!(routed(&mut router, 0x41), Owner::Nobody);
}

#[test]
fn unknown_gesture_is_not_routed() {
    let mut router = Router::new(Bindings::new());
    let mut consumer = Recorder {
        answer: Offer::Take,
        offered: Vec::new(),
    };
    let id = GestureId::next();
    let context = RouteContext::default();
    assert_eq!(
        router.route(
            &event(id, Phase::Update, SWIPE3_LEFT),
            &context,
            &mut consumer
        ),
        None
    );
    assert_eq!(
        router.route(
            &event(id, Phase::End { cancelled: false }, SWIPE3_LEFT),
            &context,
            &mut consumer
        ),
        None
    );
    assert!(consumer.offered.is_empty());
    assert_eq!(router.owner(id), None);
}

#[test]
fn cancel_client_touch_only_at_a_touchscreen_begin_with_an_owner() {
    let mut bindings = Bindings::new();
    let edge = bindings
        .add(binding(
            Trigger::EdgeSwipe(Edge::Left),
            1,
            DirectionFilter::Any,
        ))
        .unwrap();
    let mut router = Router::new(bindings);
    let context = RouteContext::default();
    let bottom = GestureKind::EdgeSwipe { edge: Edge::Bottom };
    let left = GestureKind::EdgeSwipe { edge: Edge::Left };

    // The consumer takes a bottom swipe: cancel at Begin only.
    let id = GestureId::next();
    let mut begin = event(id, Phase::Begin, bottom);
    begin.slots = vec![2];
    let routed = router.route(&begin, &context, &mut take).unwrap();
    assert_eq!(
        routed,
        Routed {
            owner: Owner::Consumer,
            cancel_client_touch: true
        }
    );
    let routed = router.route(&event(id, Phase::Update, bottom), &context, &mut take);
    assert_eq!(
        routed,
        Some(Routed {
            owner: Owner::Consumer,
            cancel_client_touch: false
        })
    );
    let routed = router.route(
        &event(id, Phase::End { cancelled: false }, bottom),
        &context,
        &mut take,
    );
    assert_eq!(routed.map(|r| r.cancel_client_touch), Some(false));

    // A binding owns a left swipe: cancel too.
    let routed = router
        .route(
            &event(GestureId::next(), Phase::Begin, left),
            &context,
            &mut decline,
        )
        .unwrap();
    assert_eq!(
        routed,
        Routed {
            owner: Owner::Binding(edge),
            cancel_client_touch: true
        }
    );

    // Nobody owns a bottom swipe: the touches stay with the client.
    let routed = router
        .route(
            &event(GestureId::next(), Phase::Begin, bottom),
            &context,
            &mut decline,
        )
        .unwrap();
    assert_eq!(
        routed,
        Routed {
            owner: Owner::Nobody,
            cancel_client_touch: false
        }
    );

    // Touchpad gestures never cancel touches.
    let routed = router
        .route(
            &event(GestureId::next(), Phase::Begin, SWIPE3_LEFT),
            &context,
            &mut take,
        )
        .unwrap();
    assert!(!routed.cancel_client_touch);

    // A long press the consumer takes.
    let routed = router
        .route(
            &event(GestureId::next(), Phase::Begin, GestureKind::LongPress),
            &context,
            &mut take,
        )
        .unwrap();
    assert!(routed.cancel_client_touch);
}

#[test]
fn owner_is_kept_when_the_bindings_change() {
    let mut bindings = Bindings::new();
    let first = bindings
        .add(binding(Trigger::TouchpadSwipe, 3, DirectionFilter::Any))
        .unwrap();
    let mut router = Router::new(bindings);
    let id = GestureId::next();
    let context = RouteContext::default();
    router
        .route(
            &event(id, Phase::Begin, SWIPE3_LEFT),
            &context,
            &mut decline,
        )
        .unwrap();
    router.bindings_mut().remove(first).unwrap();
    assert!(router.bindings().get(first).is_none());
    let routed = router
        .route(
            &event(id, Phase::Update, SWIPE3_LEFT),
            &context,
            &mut decline,
        )
        .unwrap();
    assert_eq!(routed.owner, Owner::Binding(first));
    // A new gesture finds nothing now.
    let routed = router
        .route(
            &event(GestureId::next(), Phase::Begin, SWIPE3_LEFT),
            &context,
            &mut decline,
        )
        .unwrap();
    assert_eq!(routed.owner, Owner::Nobody);
}

#[test]
fn clear_forgets_every_gesture() {
    let mut router = Router::new(Bindings::new());
    let context = RouteContext::default();
    let a = GestureId::next();
    let b = GestureId::next();
    router.route(&event(a, Phase::Begin, SWIPE3_LEFT), &context, &mut take);
    router.route(
        &event(b, Phase::Begin, GestureKind::TouchpadHold { fingers: 2 }),
        &context,
        &mut decline,
    );
    assert_eq!(router.owner(a), Some(Owner::Consumer));
    assert_eq!(router.owner(b), Some(Owner::Nobody));
    router.clear();
    assert_eq!(router.owner(a), None);
    assert_eq!(router.owner(b), None);
    assert_eq!(
        router.route(&event(a, Phase::Update, SWIPE3_LEFT), &context, &mut take),
        None
    );
}

#[test]
fn gestures_of_several_recognisers_are_routed_side_by_side() {
    let mut router = Router::new(Bindings::new());
    let context = RouteContext::default();
    let touchpad = GestureId::next();
    let screen = GestureId::next();
    router.route(
        &event(touchpad, Phase::Begin, SWIPE3_LEFT),
        &context,
        &mut take,
    );
    router.route(
        &event(
            screen,
            Phase::Begin,
            GestureKind::EdgeSwipe { edge: Edge::Top },
        ),
        &context,
        &mut decline,
    );
    router.route(
        &event(touchpad, Phase::End { cancelled: false }, SWIPE3_LEFT),
        &context,
        &mut take,
    );
    assert_eq!(router.owner(touchpad), None);
    assert_eq!(router.owner(screen), Some(Owner::Nobody));
}

#[test]
fn router_types_are_send_and_sync() {
    fn check<T: Send + Sync>() {}
    check::<Router>();
    check::<Bindings>();
    check::<Routed>();
    check::<RouteContext>();
}

// ---------------------------------------------------------------------------
// Bindings

#[test]
fn any_then_left_is_shadowed() {
    let mut bindings = Bindings::new();
    let any = bindings
        .add(binding(Trigger::TouchpadSwipe, 3, DirectionFilter::Any))
        .unwrap();
    assert_eq!(
        bindings.add(binding(Trigger::TouchpadSwipe, 3, DirectionFilter::Left)),
        Err(BindError::Shadowed(any))
    );
    assert_eq!(
        bindings.add(binding(
            Trigger::TouchpadSwipe,
            3,
            DirectionFilter::Vertical
        )),
        Err(BindError::Shadowed(any))
    );
    assert_eq!(
        bindings.add(binding(Trigger::TouchpadSwipe, 3, DirectionFilter::Any)),
        Err(BindError::Shadowed(any))
    );
    // Another finger count, trigger or modifier mask is not shadowed.
    bindings
        .add(binding(Trigger::TouchpadSwipe, 4, DirectionFilter::Left))
        .unwrap();
    bindings
        .add(binding(Trigger::TouchSwipe, 3, DirectionFilter::Left))
        .unwrap();
    let mut with_mod = binding(Trigger::TouchpadSwipe, 3, DirectionFilter::Left);
    with_mod.modifiers = 0x8;
    bindings.add(with_mod).unwrap();
    assert_eq!(bindings.iter().count(), 4);
}

#[test]
fn left_then_horizontal_is_accepted() {
    // Hyprland checks only an earlier binding over a later one.
    let mut bindings = Bindings::new();
    let left = bindings
        .add(binding(Trigger::TouchpadSwipe, 3, DirectionFilter::Left))
        .unwrap();
    let horizontal = bindings
        .add(binding(
            Trigger::TouchpadSwipe,
            3,
            DirectionFilter::Horizontal,
        ))
        .unwrap();
    // But an axis shadows its own directions and itself.
    assert_eq!(
        bindings.add(binding(Trigger::TouchpadSwipe, 3, DirectionFilter::Right)),
        Err(BindError::Shadowed(horizontal))
    );
    assert_eq!(
        bindings.add(binding(Trigger::TouchpadSwipe, 3, DirectionFilter::Left)),
        Err(BindError::Shadowed(left))
    );
    // Vertical is another axis.
    bindings
        .add(binding(Trigger::TouchpadSwipe, 3, DirectionFilter::Up))
        .unwrap();
    // Any after them is accepted too.
    bindings
        .add(binding(Trigger::TouchpadSwipe, 3, DirectionFilter::Any))
        .unwrap();
}

#[test]
fn pinch_directions_shadow_like_hyprland() {
    let mut bindings = Bindings::new();
    let pinch_in = bindings
        .add(binding(Trigger::TouchpadPinch, 2, DirectionFilter::PinchIn))
        .unwrap();
    bindings
        .add(binding(
            Trigger::TouchpadPinch,
            2,
            DirectionFilter::PinchOut,
        ))
        .unwrap();
    assert_eq!(
        bindings.add(binding(Trigger::TouchpadPinch, 2, DirectionFilter::PinchIn)),
        Err(BindError::Shadowed(pinch_in))
    );
    let any = bindings
        .add(binding(Trigger::TouchpadPinch, 3, DirectionFilter::Any))
        .unwrap();
    assert_eq!(
        bindings.add(binding(
            Trigger::TouchpadPinch,
            3,
            DirectionFilter::PinchOut
        )),
        Err(BindError::Shadowed(any))
    );
}

#[test]
fn edge_swipes_of_different_edges_do_not_shadow_each_other() {
    let mut bindings = Bindings::new();
    let left = bindings
        .add(binding(
            Trigger::EdgeSwipe(Edge::Left),
            1,
            DirectionFilter::Any,
        ))
        .unwrap();
    bindings
        .add(binding(
            Trigger::EdgeSwipe(Edge::Right),
            1,
            DirectionFilter::Any,
        ))
        .unwrap();
    assert_eq!(
        bindings.add(binding(
            Trigger::EdgeSwipe(Edge::Left),
            1,
            DirectionFilter::Any
        )),
        Err(BindError::Shadowed(left))
    );
}

#[test]
fn invalid_combinations_are_refused() {
    use DirectionFilter as D;
    let mut bindings = Bindings::new();
    let invalid = [
        // No fingers.
        binding(Trigger::TouchpadSwipe, 0, D::Any),
        binding(Trigger::TouchpadHold, 0, D::Any),
        // Single-finger triggers with another count.
        binding(Trigger::EdgeSwipe(Edge::Bottom), 2, D::Any),
        binding(Trigger::EdgeSwipe(Edge::Bottom), 0, D::Any),
        binding(Trigger::LongPress, 2, D::Any),
        // Pinch directions for swipes.
        binding(Trigger::TouchpadSwipe, 3, D::PinchIn),
        binding(Trigger::TouchSwipe, 3, D::PinchOut),
        // Swipe directions for pinches.
        binding(Trigger::TouchpadPinch, 2, D::Left),
        binding(Trigger::TouchPinch, 2, D::Horizontal),
        binding(Trigger::TouchPinch, 2, D::Down),
        // Anything but Any for edge swipes, holds and long presses.
        binding(Trigger::EdgeSwipe(Edge::Top), 1, D::Down),
        binding(Trigger::TouchpadHold, 2, D::Vertical),
        binding(Trigger::LongPress, 1, D::PinchIn),
    ];
    for b in invalid {
        assert_eq!(bindings.add(b), Err(BindError::Invalid), "{b:?}");
    }
    assert_eq!(bindings.iter().count(), 0);

    let valid = [
        binding(Trigger::TouchpadSwipe, 1, D::Down),
        binding(Trigger::TouchSwipe, 5, D::Vertical),
        binding(Trigger::TouchpadPinch, 4, D::PinchOut),
        binding(Trigger::TouchPinch, 2, D::Any),
        binding(Trigger::TouchpadHold, 1, D::Any),
        binding(Trigger::EdgeSwipe(Edge::Right), 1, D::Any),
        binding(Trigger::LongPress, 1, D::Any),
    ];
    for b in valid {
        bindings.add(b).unwrap_or_else(|e| panic!("{b:?}: {e}"));
    }
    assert_eq!(bindings.iter().count(), 7);
}

#[test]
fn first_match_in_insertion_order_wins() {
    let mut bindings = Bindings::new();
    let left = bindings
        .add(binding(Trigger::TouchpadSwipe, 3, DirectionFilter::Left))
        .unwrap();
    let horizontal = bindings
        .add(binding(
            Trigger::TouchpadSwipe,
            3,
            DirectionFilter::Horizontal,
        ))
        .unwrap();
    let any = bindings
        .add(binding(Trigger::TouchpadSwipe, 3, DirectionFilter::Any))
        .unwrap();
    let swipe = |direction| GestureKind::TouchpadSwipe {
        fingers: 3,
        direction,
    };
    assert_eq!(bindings.find(&swipe(Direction::Left), 0, false), Some(left));
    assert_eq!(
        bindings.find(&swipe(Direction::Right), 0, false),
        Some(horizontal)
    );
    assert_eq!(bindings.find(&swipe(Direction::Up), 0, false), Some(any));
    assert_eq!(bindings.find(&swipe(Direction::Down), 0, false), Some(any));
    // Another finger count matches nothing.
    assert_eq!(
        bindings.find(
            &GestureKind::TouchpadSwipe {
                fingers: 4,
                direction: Direction::Left
            },
            0,
            false
        ),
        None
    );
    // Removing the first lets the next one match.
    bindings.remove(left).unwrap();
    assert_eq!(
        bindings.find(&swipe(Direction::Left), 0, false),
        Some(horizontal)
    );
}

#[test]
fn find_matches_every_kind() {
    use DirectionFilter as D;
    let mut bindings = Bindings::new();
    let pinch_in = bindings
        .add(binding(Trigger::TouchpadPinch, 2, D::PinchIn))
        .unwrap();
    let hold = bindings
        .add(binding(Trigger::TouchpadHold, 3, D::Any))
        .unwrap();
    let bottom = bindings
        .add(binding(Trigger::EdgeSwipe(Edge::Bottom), 1, D::Any))
        .unwrap();
    let touch_swipe = bindings
        .add(binding(Trigger::TouchSwipe, 3, D::Up))
        .unwrap();
    let touch_pinch = bindings
        .add(binding(Trigger::TouchPinch, 2, D::PinchOut))
        .unwrap();
    let long_press = bindings
        .add(binding(Trigger::LongPress, 1, D::Any))
        .unwrap();

    let find = |kind: GestureKind| bindings.find(&kind, 0, false);
    assert_eq!(
        find(GestureKind::TouchpadPinch {
            fingers: 2,
            direction: PinchDirection::In
        }),
        Some(pinch_in)
    );
    assert_eq!(
        find(GestureKind::TouchpadPinch {
            fingers: 2,
            direction: PinchDirection::Out
        }),
        None
    );
    assert_eq!(find(GestureKind::TouchpadHold { fingers: 3 }), Some(hold));
    assert_eq!(find(GestureKind::TouchpadHold { fingers: 2 }), None);
    assert_eq!(
        find(GestureKind::EdgeSwipe { edge: Edge::Bottom }),
        Some(bottom)
    );
    assert_eq!(find(GestureKind::EdgeSwipe { edge: Edge::Top }), None);
    assert_eq!(
        find(GestureKind::TouchSwipe {
            fingers: 3,
            direction: Direction::Up
        }),
        Some(touch_swipe)
    );
    // A touchscreen swipe does not match a touchpad trigger nor the other
    // way round.
    assert_eq!(
        find(GestureKind::TouchpadSwipe {
            fingers: 3,
            direction: Direction::Up
        }),
        None
    );
    assert_eq!(
        find(GestureKind::TouchPinch {
            fingers: 2,
            direction: PinchDirection::Out
        }),
        Some(touch_pinch)
    );
    assert_eq!(find(GestureKind::LongPress), Some(long_press));
}

#[test]
fn ids_count_up_and_are_never_reused() {
    let mut bindings = Bindings::new();
    let a = bindings
        .add(binding(Trigger::TouchpadSwipe, 3, DirectionFilter::Any))
        .unwrap();
    let b = bindings
        .add(binding(Trigger::TouchpadSwipe, 4, DirectionFilter::Any))
        .unwrap();
    assert_eq!(a, BindingId(0));
    assert_eq!(b, BindingId(1));
    assert_eq!(
        bindings.get(a).map(|b| b.fingers),
        Some(3),
        "get returns the binding"
    );
    let removed = bindings.remove(a).unwrap();
    assert_eq!(removed.fingers, 3);
    assert_eq!(bindings.remove(a), None);
    assert_eq!(bindings.get(a), None);
    // Re-adding the removed binding gets a new id (it is no longer
    // shadowed).
    let c = bindings.add(removed).unwrap();
    assert_eq!(c, BindingId(2));
    bindings.clear();
    assert_eq!(bindings.iter().count(), 0);
    assert_eq!(bindings.get(b), None);
    let d = bindings.add(removed).unwrap();
    assert_eq!(d, BindingId(3));
    // Iteration follows insertion order.
    let e = bindings
        .add(binding(Trigger::TouchpadHold, 2, DirectionFilter::Any))
        .unwrap();
    let ids: Vec<BindingId> = bindings.iter().map(|(id, _)| id).collect();
    assert_eq!(ids, vec![d, e]);
}

#[test]
fn bind_error_messages() {
    assert_eq!(
        BindError::Shadowed(BindingId(4)).to_string(),
        "shadowed by gesture binding 4"
    );
    assert_eq!(
        BindError::Invalid.to_string(),
        "direction or finger count does not fit the trigger"
    );
}
