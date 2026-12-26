// HyperTK integration test, no upstream counterpart.
//
// The input method against a fake compositor (HyperWM's server core on a
// thread, no compositor needed). Expected values come from
// input-method-unstable-v2 (the double-buffered state of `activate`,
// `surrounding_text`, `text_change_cause` and `content_type`, applied by
// `done`; `commit`'s serial as the number of `done` events; `unavailable`;
// popups and `text_input_rectangle`) and text-input-unstable-v3 (the
// content hint and purpose values).

mod im_support;

use std::cell::RefCell;
use std::rc::Rc;

use hypertk_core::geom::IRect;
use hypertk_protocols::BindError;
use hypertk_protocols::wayland::{
    CcWlCompositor, CcWlSeat, WL_COMPOSITOR_INTERFACE, WL_SEAT_INTERFACE,
};
use hypertk_svc_wayland::{
    Availability, ChangeCause, ContentHint, ContentPurpose, DoneChanges, Error, InputMethod,
    InputMethodEvent, InputMethodState, SurroundingText, UnavailableReason,
};
use hypertk_wayland_client::Sp;
use hyperwm_wayland_server::RawArgument;
use im_support::{
    ACTIVATE, CONTENT_TYPE, DEACTIVATE, DONE, Fake, Offer, Request, SURROUNDING_TEXT,
    TEXT_CHANGE_CAUSE, TEXT_INPUT_RECTANGLE, UNAVAILABLE, string,
};

fn start() -> Fake {
    Fake::start(
        "im_input_method",
        Offer {
            input_method: true,
            virtual_keyboard: false,
        },
    )
}

fn seat(fake: &Fake) -> Sp<CcWlSeat> {
    CcWlSeat::new(
        fake.globals
            .bind(&WL_SEAT_INTERFACE, 1..=5)
            .expect("bind wl_seat"),
    )
}

/// An input method with its events recorded.
fn input_method(fake: &Fake) -> (InputMethod, Rc<RefCell<Vec<InputMethodEvent>>>) {
    let seat = seat(fake);
    let input_method = InputMethod::new(&fake.conn, &fake.globals, &seat).expect("input method");
    let events = Rc::new(RefCell::new(Vec::new()));
    {
        let events = events.clone();
        input_method
            .subscribe(move |event| events.borrow_mut().push(event.clone()))
            .detach();
    }
    fake.roundtrip();
    (input_method, events)
}

/// The events of an activation with a surrounding text and a content type.
fn activation() -> Vec<(u16, Vec<RawArgument>)> {
    vec![
        (ACTIVATE, vec![]),
        (
            SURROUNDING_TEXT,
            vec![string("héllo"), RawArgument::Uint(6), RawArgument::Uint(6)],
        ),
        (TEXT_CHANGE_CAUSE, vec![RawArgument::Uint(1)]),
        (
            CONTENT_TYPE,
            vec![RawArgument::Uint(0x2 | 0x200), RawArgument::Uint(6)],
        ),
    ]
}

/// The requests of the input method objects (not the manager's binding).
fn requests(fake: &Fake) -> Vec<Request> {
    fake.roundtrip();
    fake.recorder.all()
}

#[test]
fn new_without_the_manager_fails_with_bind() {
    let fake = Fake::start(
        "im_input_method",
        Offer {
            input_method: false,
            virtual_keyboard: false,
        },
    );
    let seat = seat(&fake);
    match InputMethod::new(&fake.conn, &fake.globals, &seat) {
        Err(Error::Bind(BindError::Missing(name))) => {
            assert_eq!(name, "zwp_input_method_manager_v2");
        }
        other => panic!("expected Error::Bind, got {other:?}"),
    }
}

#[test]
fn new_asks_for_the_seats_input_method() {
    let fake = start();
    let seat = seat(&fake);
    let input_method = InputMethod::new(&fake.conn, &fake.globals, &seat).expect("input method");
    let seat_id = seat.proxy().expect("seat").id();
    let requests = requests(&fake);
    assert!(
        matches!(requests.as_slice(), [Request::GetInputMethod { seat, .. }] if *seat == seat_id),
        "{requests:?}"
    );
    assert_eq!(input_method.availability(), Availability::Available);
    assert!(input_method.is_available());
    assert!(input_method.is_enabled());
    assert!(!input_method.is_active());
    assert_eq!(input_method.state(), InputMethodState::default());
}

#[test]
fn the_state_changes_only_at_done() {
    let fake = start();
    let (input_method, events) = input_method(&fake);
    fake.run(|state| state.send(activation()));
    fake.roundtrip();
    assert_eq!(input_method.state(), InputMethodState::default());
    assert!(events.borrow().is_empty(), "{:?}", events.borrow());

    fake.run(|state| state.send(vec![(DONE, vec![])]));
    fake.roundtrip();
    assert_eq!(
        input_method.state(),
        InputMethodState {
            active: true,
            content_hint: ContentHint(0x2 | 0x200),
            content_purpose: ContentPurpose::EMAIL,
            surrounding_text: Some(SurroundingText {
                text: "héllo".to_owned(),
                cursor: 6,
                anchor: 6,
            }),
            text_change_cause: ChangeCause::Other,
            serial: 1,
        }
    );
    let state = input_method.state();
    assert!(state.content_hint.contains(ContentHint::SPELLCHECK));
    assert!(state.content_hint.contains(ContentHint::MULTILINE));
    assert!(!state.content_hint.contains(ContentHint::HIDDEN_TEXT));
    assert_eq!(
        *events.borrow(),
        [
            InputMethodEvent::Activated,
            InputMethodEvent::Done(DoneChanges {
                active: true,
                surrounding_text: true,
                cursor_moved: true,
                content_type: true,
                text_change_cause: true,
            }),
        ]
    );
}

#[test]
fn reactivation_deactivation_and_the_reset_of_activate() {
    let fake = start();
    let (input_method, events) = input_method(&fake);
    fake.run(|state| {
        let mut batch = activation();
        batch.push((DONE, vec![]));
        state.send(batch);
    });
    fake.roundtrip();
    events.borrow_mut().clear();

    // Activated again while active: `Activated` before `Done`, and the
    // values sent before `activate` in the same batch are reset by it.
    fake.run(|state| {
        state.send(vec![
            (
                SURROUNDING_TEXT,
                vec![string("before"), RawArgument::Uint(1), RawArgument::Uint(1)],
            ),
            (
                CONTENT_TYPE,
                vec![RawArgument::Uint(0x80), RawArgument::Uint(8)],
            ),
            (ACTIVATE, vec![]),
            (DONE, vec![]),
        ])
    });
    fake.roundtrip();
    let state = input_method.state();
    assert!(state.active);
    assert_eq!(state.surrounding_text, None);
    assert_eq!(state.content_hint, ContentHint::NONE);
    assert_eq!(state.content_purpose, ContentPurpose::NORMAL);
    assert_eq!(state.text_change_cause, ChangeCause::InputMethod);
    assert_eq!(state.serial, 2);
    assert_eq!(
        *events.borrow(),
        [
            InputMethodEvent::Activated,
            InputMethodEvent::Done(DoneChanges {
                active: false,
                surrounding_text: true,
                cursor_moved: true,
                content_type: true,
                text_change_cause: true,
            }),
        ]
    );
    events.borrow_mut().clear();

    // A new surrounding text alone: only that changes.
    fake.run(|state| {
        state.send(vec![
            (
                SURROUNDING_TEXT,
                vec![string("ab"), RawArgument::Uint(2), RawArgument::Uint(0)],
            ),
            (DONE, vec![]),
        ])
    });
    fake.roundtrip();
    assert_eq!(
        input_method.state().surrounding_text,
        Some(SurroundingText {
            text: "ab".to_owned(),
            cursor: 2,
            anchor: 0,
        })
    );
    assert_eq!(
        *events.borrow(),
        [InputMethodEvent::Done(DoneChanges {
            surrounding_text: true,
            cursor_moved: true,
            ..DoneChanges::default()
        })]
    );
    events.borrow_mut().clear();

    // Deactivated: the state is reset.
    fake.run(|state| state.send(vec![(DEACTIVATE, vec![]), (DONE, vec![])]));
    fake.roundtrip();
    assert_eq!(
        input_method.state(),
        InputMethodState {
            serial: 4,
            ..InputMethodState::default()
        }
    );
    assert_eq!(
        *events.borrow(),
        [
            InputMethodEvent::Deactivated,
            InputMethodEvent::Done(DoneChanges {
                active: true,
                surrounding_text: true,
                cursor_moved: true,
                ..DoneChanges::default()
            }),
        ]
    );
}

#[test]
fn requests_carry_their_arguments_and_the_serial() {
    let fake = start();
    let (input_method, _events) = input_method(&fake);

    // Inactive: refused, nothing reaches the compositor.
    fake.recorder.clear();
    assert!(matches!(
        input_method.commit_string("zażółć"),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        input_method.set_preedit_string("ab", 1, 2),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        input_method.delete_surrounding_text(2, 0),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(input_method.commit(), Err(Error::Invalid(_))));
    assert!(matches!(
        input_method.commit_text("x"),
        Err(Error::Invalid(_))
    ));
    assert_eq!(requests(&fake), []);

    // Two `done`s (the second a plain update): the serial is 2.
    fake.run(|state| {
        let mut batch = activation();
        batch.push((DONE, vec![]));
        batch.push((TEXT_CHANGE_CAUSE, vec![RawArgument::Uint(0)]));
        batch.push((DONE, vec![]));
        state.send(batch);
    });
    fake.roundtrip();
    assert_eq!(input_method.state().serial, 2);
    input_method.commit_string("zażółć").expect("commit_string");
    input_method
        .set_preedit_string("ab", 1, 2)
        .expect("set_preedit_string");
    input_method
        .delete_surrounding_text(2, 0)
        .expect("delete_surrounding_text");
    input_method.commit().expect("commit");
    input_method.commit_text("ę").expect("commit_text");
    assert_eq!(
        requests(&fake),
        [
            Request::CommitString("zażółć".to_owned()),
            Request::SetPreeditString("ab".to_owned(), 1, 2),
            Request::DeleteSurroundingText(2, 0),
            Request::Commit(2),
            Request::CommitString("ę".to_owned()),
            Request::Commit(2),
        ]
    );

    // A text no message can carry is refused before anything is sent.
    fake.recorder.clear();
    assert!(matches!(
        input_method.commit_string(&"a".repeat(4096)),
        Err(Error::Invalid(_))
    ));
    assert_eq!(requests(&fake), []);
}

#[test]
fn unavailable_disabled_and_gone() {
    let fake = start();
    let (input_method, events) = input_method(&fake);

    // Another input method runs: taken, and the inert object destroyed.
    fake.run(|state| state.send(vec![(UNAVAILABLE, vec![])]));
    fake.roundtrip();
    assert_eq!(
        input_method.availability(),
        Availability::Unavailable(UnavailableReason::Taken)
    );
    assert!(input_method.is_enabled());
    assert_eq!(
        *events.borrow(),
        [InputMethodEvent::Availability(Availability::Unavailable(
            UnavailableReason::Taken
        ))]
    );
    let first_id = match requests(&fake).as_slice() {
        [
            Request::GetInputMethod { id, .. },
            Request::InputMethodDestroy(destroyed),
        ] => {
            assert_eq!(id, destroyed);
            *id
        }
        other => panic!("{other:?}"),
    };
    assert!(matches!(input_method.commit_string("x"), Err(Error::Gone)));

    // Asked again: a new object, its serial counting from 0.
    fake.recorder.clear();
    events.borrow_mut().clear();
    input_method.set_enabled(true);
    assert_eq!(input_method.availability(), Availability::Available);
    let requests_now = requests(&fake);
    assert!(
        matches!(requests_now.as_slice(), [Request::GetInputMethod { .. }]),
        "{requests_now:?}"
    );
    assert_eq!(input_method.state().serial, 0);
    fake.run(|state| {
        let mut batch = activation();
        batch.push((DONE, vec![]));
        state.send(batch);
    });
    fake.roundtrip();
    assert_eq!(input_method.state().serial, 1);
    let _ = first_id;

    // Disabled while active: destroyed, then the events in order.
    fake.recorder.clear();
    events.borrow_mut().clear();
    input_method.set_enabled(false);
    assert!(!input_method.is_enabled());
    assert!(matches!(
        requests(&fake).as_slice(),
        [Request::InputMethodDestroy(_)]
    ));
    assert_eq!(
        input_method.availability(),
        Availability::Unavailable(UnavailableReason::Disabled)
    );
    assert!(!input_method.is_active());
    let seen = events.borrow().clone();
    assert!(
        matches!(
            seen.as_slice(),
            [
                InputMethodEvent::Availability(Availability::Unavailable(
                    UnavailableReason::Disabled
                )),
                InputMethodEvent::Deactivated,
                InputMethodEvent::Done(DoneChanges { active: true, .. }),
            ]
        ),
        "{seen:?}"
    );
    // Unchanged: nothing.
    events.borrow_mut().clear();
    input_method.set_enabled(false);
    assert!(events.borrow().is_empty());

    // Enabled again, then the manager global goes.
    input_method.set_enabled(true);
    fake.roundtrip();
    events.borrow_mut().clear();
    fake.run(|state| state.remove_global("zwp_input_method_manager_v2"));
    fake.roundtrip();
    assert_eq!(
        input_method.availability(),
        Availability::Unavailable(UnavailableReason::Gone)
    );
    assert_eq!(
        *events.borrow(),
        [InputMethodEvent::Availability(Availability::Unavailable(
            UnavailableReason::Gone
        ))]
    );
    // Gone stays gone.
    input_method.set_enabled(false);
    input_method.set_enabled(true);
    assert_eq!(
        input_method.availability(),
        Availability::Unavailable(UnavailableReason::Gone)
    );
}

#[test]
fn popups_get_the_role_and_the_cursor_rectangle() {
    let fake = start();
    let (input_method, _events) = input_method(&fake);
    let compositor = CcWlCompositor::new(
        fake.globals
            .bind(&WL_COMPOSITOR_INTERFACE, 4..=4)
            .expect("compositor"),
    );
    let surface = hypertk_protocols::wayland::CcWlSurface::new(
        compositor.send_create_surface().expect("surface"),
    );
    let surface_id = surface.proxy().expect("surface").id();
    fake.recorder.clear();

    let popup = input_method.popup_surface(&surface).expect("popup");
    let popup_id = match requests(&fake).as_slice() {
        [Request::GetInputPopupSurface { id, surface }] => {
            assert_eq!(*surface, surface_id);
            *id
        }
        other => panic!("{other:?}"),
    };
    assert!(popup.is_alive());
    assert_eq!(popup.text_input_rectangle(), None);

    let rectangles = Rc::new(RefCell::new(Vec::new()));
    let _subscription = {
        let rectangles = rectangles.clone();
        popup.subscribe(move |rectangle| rectangles.borrow_mut().push(*rectangle))
    };
    fake.run(|state| {
        let popup = state.popups.borrow().last().cloned().expect("popup");
        popup.post_event(
            TEXT_INPUT_RECTANGLE,
            vec![
                RawArgument::Int(10),
                RawArgument::Int(20),
                RawArgument::Int(1),
                RawArgument::Int(18),
            ],
        );
    });
    fake.roundtrip();
    let expected = IRect {
        x: 10,
        y: 20,
        width: 1,
        height: 18,
    };
    assert_eq!(popup.text_input_rectangle(), Some(expected));
    assert_eq!(*rectangles.borrow(), [expected]);

    // Its input method goes: inert; dropping it destroys the role object.
    fake.recorder.clear();
    input_method.set_enabled(false);
    assert!(!popup.is_alive());
    assert!(matches!(
        input_method.popup_surface(&surface),
        Err(Error::Gone)
    ));
    drop(popup);
    assert_eq!(
        requests(&fake)
            .into_iter()
            .filter(|request| matches!(request, Request::PopupDestroy(_)))
            .collect::<Vec<_>>(),
        [Request::PopupDestroy(popup_id)]
    );
    // Dropping the input method (and the last handle of the seat) leaves
    // the connection intact.
    drop(surface);
    drop(input_method);
    fake.roundtrip();
    assert!(requests(&fake).contains(&Request::InputMethodManagerDestroy));
}

#[test]
fn surrounding_text_and_change_cause_reset_at_every_done() {
    // input-method-unstable-v2: the surrounding text and the change cause
    // "will get applied and set to initial values on the next done"; the
    // content type and the activation stay until changed.
    let fake = start();
    let (input_method, events) = input_method(&fake);
    fake.run(|state| {
        let mut batch = activation();
        batch.push((DONE, vec![]));
        state.send(batch);
    });
    fake.roundtrip();
    events.borrow_mut().clear();

    fake.run(|state| state.send(vec![(DONE, vec![])]));
    fake.roundtrip();
    assert_eq!(
        input_method.state(),
        InputMethodState {
            active: true,
            content_hint: ContentHint(0x2 | 0x200),
            content_purpose: ContentPurpose::EMAIL,
            surrounding_text: None,
            text_change_cause: ChangeCause::InputMethod,
            serial: 2,
        }
    );
    assert_eq!(
        *events.borrow(),
        [InputMethodEvent::Done(DoneChanges {
            active: false,
            surrounding_text: true,
            cursor_moved: true,
            content_type: false,
            text_change_cause: true,
        })]
    );
}
