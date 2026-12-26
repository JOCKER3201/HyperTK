// HyperTK integration test, no upstream counterpart.
//
// The AT-SPI focus client (`hypertk_a11y::FocusTracker`) against a private
// session bus (a fake `org.a11y.Bus`) and a private accessibility bus (a fake
// registry and a fixture application). Owner: atspi-focus; the plan is
// `docs/api/hypertk-a11y.md`, section 6. The fakes and the numbers they
// serve are in `focus_support`; expected values come from the AT-SPI
// interface descriptions as `atspi` 0.29 restates them (role and state
// numbers) and from the contract's module documentation, never from the
// code under test.

mod focus_support;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use atspi::{Role, State};
use focus_support::*;
use hypertk_a11y::client::{accessibility_enabled, set_accessibility_enabled};
use hypertk_a11y::{
    Caret, FocusEvent, FocusOptions, FocusRole, FocusTracker, TrackerStatus, UnavailableReason,
};
use hypertk_core::geom::IRect;
use hypertk_core::{EventLoop, sleep};

const ENTRY: &str = "/test/entry";

fn rect((x, y, width, height): (i32, i32, i32, i32)) -> Option<IRect> {
    Some(IRect::new(x, y, width, height))
}

/// Options for tests whose fixture lives in this process.
fn own_process() -> FocusOptions {
    FocusOptions {
        ignore_own_process: false,
        ..FocusOptions::default()
    }
}

fn entry_spec(path: &str) -> Spec {
    Spec::new(
        path,
        Role::Entry as u32,
        &[
            State::Focusable,
            State::Focused,
            State::Editable,
            State::SingleLine,
        ],
        &[ACCESSIBLE, COMPONENT, TEXT, EDITABLE_TEXT],
    )
}

type Events = Rc<RefCell<Vec<FocusEvent>>>;

fn count(events: &Events, wanted: &FocusEvent) -> usize {
    events
        .borrow()
        .iter()
        .filter(|event| *event == wanted)
        .count()
}

/// A tracker with a recorder of its events, enabled.
fn tracker(
    event_loop: &EventLoop,
    bus: &hypertk_dbus::Bus,
    options: FocusOptions,
) -> (FocusTracker, Events, hypertk_core::Subscription) {
    let tracker = FocusTracker::new(event_loop, bus, options);
    let (events, callback) = record::<FocusEvent>();
    let subscription = tracker.subscribe(callback);
    tracker.set_enabled(true);
    (tracker, events, subscription)
}

async fn wait_available(tracker: &FocusTracker) {
    until(|| tracker.is_available()).await;
}

/// Waits for `wanted` to have happened `times` times.
async fn wait_events(events: &Events, wanted: FocusEvent, times: usize) {
    until(|| count(events, &wanted) >= times).await;
}

async fn settle() {
    sleep(Duration::from_millis(300)).await;
}

#[test]
fn enabling_sets_is_enabled_once_and_never_back() {
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc1") else {
        return;
    };
    world.serve_session(false);
    world.serve_registry();
    run(&event_loop, async {
        let bus = world.session_bus().await;
        let (first, _events, _sub) = tracker(&event_loop, &bus, own_process());
        wait_available(&first).await;
        assert_eq!(*world.status.sets.lock().unwrap(), vec![true]);
        assert!(world.status.enabled.load(Ordering::SeqCst));
        first.set_enabled(false);
        until(|| first.status() == TrackerStatus::Disabled).await;
        // Already true: no new set; disabling never writes false.
        let (second, _events, _sub) = tracker(&event_loop, &bus, own_process());
        wait_available(&second).await;
        second.set_enabled(false);
        settle().await;
        assert_eq!(*world.status.sets.lock().unwrap(), vec![true]);
        // The option off: nothing is written at all.
        world.status.enabled.store(false, Ordering::SeqCst);
        let quiet = FocusOptions {
            turn_on_accessibility: false,
            ..own_process()
        };
        let (third, _events, _sub) = tracker(&event_loop, &bus, quiet);
        wait_available(&third).await;
        assert_eq!(*world.status.sets.lock().unwrap(), vec![true]);
        assert!(!world.status.enabled.load(Ordering::SeqCst));
    });
}

#[test]
fn registers_three_events_and_deregisters_them() {
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc2") else {
        return;
    };
    world.serve_session(true);
    world.serve_registry();
    run(&event_loop, async {
        let bus = world.session_bus().await;
        let (tracker, events, _sub) = tracker(&event_loop, &bus, own_process());
        assert_eq!(tracker.status(), TrackerStatus::Connecting);
        wait_available(&tracker).await;
        assert_eq!(
            *events.borrow(),
            vec![
                FocusEvent::Status(TrackerStatus::Connecting),
                FocusEvent::Status(TrackerStatus::Available)
            ]
        );
        let mut registered = world.registry_log.all();
        registered.sort();
        assert_eq!(
            registered,
            vec![
                "RegisterEvent(object:state-changed:focused)",
                "RegisterEvent(object:text-caret-moved)",
                "RegisterEvent(window:deactivate)",
            ]
        );
        tracker.set_enabled(false);
        until(|| world.registry_log.count_prefix("DeregisterEvent") == 3).await;
        assert_eq!(tracker.status(), TrackerStatus::Disabled);
        assert!(!tracker.is_enabled());
        assert_eq!(
            events.borrow().last(),
            Some(&FocusEvent::Status(TrackerStatus::Disabled))
        );
        let mut deregistered: Vec<String> = world
            .registry_log
            .all()
            .into_iter()
            .filter(|call| call.starts_with("Dereg"))
            .collect();
        deregistered.sort();
        assert_eq!(
            deregistered,
            vec![
                "DeregisterEvent(object:state-changed:focused)",
                "DeregisterEvent(object:text-caret-moved)",
                "DeregisterEvent(window:deactivate)",
            ]
        );
    });
}

#[test]
fn dropping_the_tracker_deregisters() {
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc3") else {
        return;
    };
    world.serve_session(true);
    world.serve_registry();
    run(&event_loop, async {
        let bus = world.session_bus().await;
        let (tracker, _events, _sub) = tracker(&event_loop, &bus, own_process());
        wait_available(&tracker).await;
        drop(tracker);
        until(|| world.registry_log.count_prefix("DeregisterEvent") == 3).await;
    });
}

#[test]
fn focus_on_an_entry_is_resolved() {
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc4") else {
        return;
    };
    world.serve_session(true);
    world.serve_registry();
    let mut spec = entry_spec(ENTRY);
    spec.caret_offset = 3;
    let app = world.app(&[spec]);
    run(&event_loop, async {
        let bus = world.session_bus().await;
        let (tracker, events, _sub) = tracker(&event_loop, &bus, own_process());
        wait_available(&tracker).await;
        assert!(tracker.focus().is_none());
        app.emit_focus(ENTRY, true);
        wait_events(&events, FocusEvent::FocusChanged, 1).await;
        let focus = tracker.focus().expect("a focused object");
        assert_eq!(focus.sender, app.unique_name());
        assert_eq!(focus.path, ENTRY);
        assert_eq!(focus.atspi_role, 79);
        assert_eq!(focus.role, FocusRole::Entry);
        assert!(focus.editable && !focus.password && !focus.multiline);
        assert_eq!(focus.application, APP_NAME);
        assert_eq!(focus.toolkit, APP_TOOLKIT);
        assert_eq!(focus.pid, std::process::id());
        assert_eq!(focus.extents, rect(EXTENTS));
        assert_eq!(
            focus.caret,
            Some(Caret {
                offset: 3,
                screen: rect(screen_extents(3)),
                window: rect(window_extents(3)),
            })
        );
        assert!(tracker.editable_focused());
    });
}

#[test]
fn an_application_reference_without_a_name_uses_the_sender() {
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc21") else {
        return;
    };
    world.serve_session(true);
    world.serve_registry();
    let app = world.app(&[entry_spec(ENTRY)]);
    // `GetApplication` answers ("", the application's root): the QML
    // runtime reads the name and toolkit from the focused object's sender.
    app.set_application_reference("");
    run(&event_loop, async {
        let bus = world.session_bus().await;
        let (tracker, events, _sub) = tracker(&event_loop, &bus, own_process());
        wait_available(&tracker).await;
        app.emit_focus(ENTRY, true);
        wait_events(&events, FocusEvent::FocusChanged, 1).await;
        let focus = tracker.focus().unwrap();
        assert_eq!(focus.application, APP_NAME);
        assert_eq!(focus.toolkit, APP_TOOLKIT);
    });
}

#[test]
fn the_same_object_announced_again_is_no_focus_change() {
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc22") else {
        return;
    };
    world.serve_session(true);
    world.serve_registry();
    let text = "/test/text";
    let editable_text = [State::Focused, State::Editable];
    let app = world.app(&[
        entry_spec(ENTRY),
        Spec::new(text, Role::Text as u32, &editable_text, &[ACCESSIBLE, TEXT]),
    ]);
    run(&event_loop, async {
        let bus = world.session_bus().await;
        let (tracker, events, _sub) = tracker(&event_loop, &bus, own_process());
        wait_available(&tracker).await;
        app.emit_focus(text, true);
        wait_events(&events, FocusEvent::FocusChanged, 1).await;
        // The same sender, path, role and editability again (only the caret
        // differs): the focus is refreshed, but nothing is announced.
        app.set_caret(text, 5);
        app.emit_focus(text, true);
        until(|| {
            tracker
                .focus()
                .and_then(|focus| focus.caret)
                .map(|caret| caret.offset)
                == Some(5)
        })
        .await;
        settle().await;
        assert_eq!(count(&events, &FocusEvent::FocusChanged), 1);
        assert_eq!(count(&events, &FocusEvent::CaretMoved), 0);
        // The editability changed: a focus change.
        app.set_states(text, &[State::Focused]);
        app.emit_focus(text, true);
        wait_events(&events, FocusEvent::FocusChanged, 2).await;
        assert!(!tracker.focus().unwrap().editable);
        // The role changed (`Paragraph` is multi-line too): a focus change.
        app.set_role(text, Role::Paragraph as u32);
        app.emit_focus(text, true);
        wait_events(&events, FocusEvent::FocusChanged, 3).await;
        assert_eq!(tracker.focus().unwrap().role, FocusRole::Paragraph);
        // Another path of the same application: a focus change.
        app.emit_focus(ENTRY, true);
        wait_events(&events, FocusEvent::FocusChanged, 4).await;
        assert_eq!(tracker.focus().unwrap().path, ENTRY);
        // After the focus was lost, the same object again is a change.
        app.emit_focus(ENTRY, false);
        wait_events(&events, FocusEvent::FocusLost, 1).await;
        app.emit_focus(ENTRY, true);
        wait_events(&events, FocusEvent::FocusChanged, 5).await;
        settle().await;
        assert_eq!(count(&events, &FocusEvent::FocusChanged), 5);
    });
}

#[test]
fn roles_and_states_decide_editable_password_and_multiline() {
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc5") else {
        return;
    };
    world.serve_session(true);
    world.serve_registry();
    let plain = [ACCESSIBLE];
    // (path, role, states, interfaces, role, editable, password, multiline)
    let cases = [
        (
            "/c/password",
            Role::PasswordText as u32,
            vec![State::Focused, State::Editable, State::SingleLine],
            vec![ACCESSIBLE, TEXT],
            FocusRole::PasswordText,
            true,
            true,
            false,
        ),
        (
            "/c/text_readonly",
            Role::Text as u32,
            vec![State::Focused],
            plain.to_vec(),
            FocusRole::Text,
            false,
            false,
            true,
        ),
        (
            "/c/text_editable_text",
            Role::Text as u32,
            vec![State::Focused],
            vec![ACCESSIBLE, EDITABLE_TEXT],
            FocusRole::Text,
            true,
            false,
            true,
        ),
        (
            "/c/paragraph",
            Role::Paragraph as u32,
            vec![State::Focused, State::Editable],
            plain.to_vec(),
            FocusRole::Paragraph,
            true,
            false,
            true,
        ),
        (
            "/c/paragraph_single",
            Role::Paragraph as u32,
            vec![State::Focused, State::Editable, State::SingleLine],
            plain.to_vec(),
            FocusRole::Paragraph,
            true,
            false,
            false,
        ),
        (
            "/c/entry_multi",
            Role::Entry as u32,
            vec![State::Focused, State::MultiLine],
            plain.to_vec(),
            FocusRole::Entry,
            true,
            false,
            true,
        ),
        (
            "/c/terminal",
            Role::Terminal as u32,
            vec![State::Focused],
            plain.to_vec(),
            FocusRole::Terminal,
            true,
            false,
            true,
        ),
        (
            "/c/document",
            Role::DocumentWeb as u32,
            vec![State::Focused, State::Editable],
            plain.to_vec(),
            FocusRole::DocumentText,
            true,
            false,
            true,
        ),
        (
            "/c/button",
            Role::Button as u32,
            vec![State::Focused],
            plain.to_vec(),
            FocusRole::Other,
            false,
            false,
            false,
        ),
    ];
    let specs: Vec<Spec> = cases
        .iter()
        .map(|case| Spec::new(case.0, case.1, &case.2, &case.3))
        .collect();
    let app = world.app(&specs);
    run(&event_loop, async {
        let bus = world.session_bus().await;
        let (tracker, events, _sub) = tracker(&event_loop, &bus, own_process());
        wait_available(&tracker).await;
        for (index, case) in cases.iter().enumerate() {
            app.emit_focus(case.0, true);
            wait_events(&events, FocusEvent::FocusChanged, index + 1).await;
            let focus = tracker.focus().unwrap();
            assert_eq!(focus.path, case.0);
            assert_eq!(focus.role, case.4, "{}", case.0);
            assert_eq!(focus.editable, case.5, "{} editable", case.0);
            assert_eq!(focus.password, case.6, "{} password", case.0);
            assert_eq!(focus.multiline, case.7, "{} multiline", case.0);
            assert_eq!(focus.atspi_role, case.1);
        }
    });
}

#[test]
fn caret_moves_of_the_focused_object_refresh_the_caret() {
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc6") else {
        return;
    };
    world.serve_session(true);
    world.serve_registry();
    let other = "/test/other";
    let app = world.app(&[entry_spec(ENTRY), entry_spec(other)]);
    run(&event_loop, async {
        let bus = world.session_bus().await;
        let (tracker, events, _sub) = tracker(&event_loop, &bus, own_process());
        wait_available(&tracker).await;
        app.emit_focus(ENTRY, true);
        wait_events(&events, FocusEvent::FocusChanged, 1).await;
        // Another object's caret first: nothing; then the focused one's.
        app.emit_caret(other, 9);
        app.emit_caret(ENTRY, 7);
        wait_events(&events, FocusEvent::CaretMoved, 1).await;
        let caret = tracker.focus().unwrap().caret.unwrap();
        assert_eq!(caret.offset, 7);
        assert_eq!(caret.screen, rect(screen_extents(7)));
        assert_eq!(caret.window, rect(window_extents(7)));
        settle().await;
        assert_eq!(count(&events, &FocusEvent::CaretMoved), 1);
        assert_eq!(count(&events, &FocusEvent::FocusChanged), 1);
    });
}

#[test]
fn a_caret_move_stands_in_for_a_missed_focus_event() {
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc7") else {
        return;
    };
    world.serve_session(true);
    world.serve_registry();
    let unfocused = Spec::new(
        "/test/unfocused",
        Role::Entry as u32,
        &[State::Focusable, State::Editable],
        &[ACCESSIBLE, TEXT],
    );
    let app = world.app(&[entry_spec(ENTRY), unfocused]);
    run(&event_loop, async {
        let bus = world.session_bus().await;
        let (tracker, events, _sub) = tracker(&event_loop, &bus, own_process());
        wait_available(&tracker).await;
        // No focus event came; a caret move of an unfocused object: nothing.
        app.emit_caret("/test/unfocused", 1);
        settle().await;
        assert_eq!(count(&events, &FocusEvent::FocusChanged), 0);
        assert!(tracker.focus().is_none());
        // A caret move of an object whose state says focused: it is the focus.
        app.emit_caret(ENTRY, 2);
        wait_events(&events, FocusEvent::FocusChanged, 1).await;
        let focus = tracker.focus().unwrap();
        assert_eq!(focus.path, ENTRY);
        assert_eq!(focus.caret.unwrap().offset, 2);
    });
}

#[test]
fn no_stand_in_within_a_second_of_a_focus_event() {
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc8") else {
        return;
    };
    world.serve_session(true);
    world.serve_registry();
    let second = "/test/second";
    let app = world.app(&[entry_spec(ENTRY), entry_spec(second)]);
    run(&event_loop, async {
        let bus = world.session_bus().await;
        let (tracker, events, _sub) = tracker(&event_loop, &bus, own_process());
        wait_available(&tracker).await;
        app.emit_focus(ENTRY, true);
        wait_events(&events, FocusEvent::FocusChanged, 1).await;
        let started = std::time::Instant::now();
        app.emit_focus(ENTRY, false);
        wait_events(&events, FocusEvent::FocusLost, 1).await;
        // Within the quiet time, the other focused object's caret is ignored.
        app.emit_caret(second, 4);
        settle().await;
        assert!(started.elapsed() < FocusTracker::CARET_FOCUS_QUIET);
        assert_eq!(count(&events, &FocusEvent::FocusChanged), 1);
        assert!(tracker.focus().is_none());
        // After it, the stand-in works again.
        sleep(FocusTracker::CARET_FOCUS_QUIET).await;
        app.emit_caret(second, 5);
        wait_events(&events, FocusEvent::FocusChanged, 2).await;
        assert_eq!(tracker.focus().unwrap().path, second);
    });
}

/// The QML runtime's `AccessibleFocus::onStateChanged` sets
/// `lastFocusEventMs` before it looks at the value: a loss of the focus
/// starts the quiet time as a gain does, even when the gain is long past.
#[test]
fn a_focus_loss_starts_the_quiet_time_as_well() {
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc23") else {
        return;
    };
    world.serve_session(true);
    world.serve_registry();
    let second = "/test/second";
    let app = world.app(&[entry_spec(ENTRY), entry_spec(second)]);
    run(&event_loop, async {
        let bus = world.session_bus().await;
        let (tracker, events, _sub) = tracker(&event_loop, &bus, own_process());
        wait_available(&tracker).await;
        app.emit_focus(ENTRY, true);
        wait_events(&events, FocusEvent::FocusChanged, 1).await;
        // The gain's quiet time runs out before the loss comes.
        sleep(FocusTracker::CARET_FOCUS_QUIET + Duration::from_millis(100)).await;
        let lost_at = std::time::Instant::now();
        app.emit_focus(ENTRY, false);
        wait_events(&events, FocusEvent::FocusLost, 1).await;
        // Within the loss's quiet time, the other focused object's caret is
        // ignored.
        app.emit_caret(second, 4);
        settle().await;
        assert!(lost_at.elapsed() < FocusTracker::CARET_FOCUS_QUIET);
        assert_eq!(count(&events, &FocusEvent::FocusChanged), 1);
        assert!(tracker.focus().is_none());
        // After it, the stand-in works again.
        sleep(FocusTracker::CARET_FOCUS_QUIET).await;
        app.emit_caret(second, 5);
        wait_events(&events, FocusEvent::FocusChanged, 2).await;
        assert_eq!(tracker.focus().unwrap().path, second);
    });
}

#[test]
fn losing_the_focus_and_deactivating_the_window_clear_it() {
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc9") else {
        return;
    };
    world.serve_session(true);
    world.serve_registry();
    let other = "/test/other";
    let app = world.app(&[entry_spec(ENTRY), entry_spec(other)]);
    run(&event_loop, async {
        let bus = world.session_bus().await;
        let (tracker, events, _sub) = tracker(&event_loop, &bus, own_process());
        wait_available(&tracker).await;
        app.emit_focus(ENTRY, true);
        wait_events(&events, FocusEvent::FocusChanged, 1).await;
        // Losing the focus of another object, or another state: nothing.
        app.emit_focus(other, false);
        app.emit_state(ENTRY, "selected");
        settle().await;
        assert!(tracker.focus().is_some());
        assert_eq!(count(&events, &FocusEvent::FocusLost), 0);
        app.emit_focus(ENTRY, false);
        wait_events(&events, FocusEvent::FocusLost, 1).await;
        assert!(tracker.focus().is_none());
        assert!(!tracker.editable_focused());
        // Again, cleared by the window's deactivation.
        app.emit_focus(ENTRY, true);
        wait_events(&events, FocusEvent::FocusChanged, 2).await;
        app.emit_deactivate("/test/window");
        wait_events(&events, FocusEvent::FocusLost, 2).await;
        assert!(tracker.focus().is_none());
    });
}

#[test]
fn a_newer_focus_event_supersedes_a_slow_resolution() {
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc10") else {
        return;
    };
    world.serve_session(true);
    world.serve_registry();
    let mut slow = entry_spec("/test/slow");
    slow.state_delay = Duration::from_millis(300);
    let app = world.app(&[slow, entry_spec("/test/fast")]);
    run(&event_loop, async {
        let bus = world.session_bus().await;
        let (tracker, events, _sub) = tracker(&event_loop, &bus, own_process());
        wait_available(&tracker).await;
        app.emit_focus("/test/slow", true);
        app.emit_focus("/test/fast", true);
        wait_events(&events, FocusEvent::FocusChanged, 1).await;
        sleep(Duration::from_millis(600)).await;
        assert_eq!(count(&events, &FocusEvent::FocusChanged), 1);
        assert_eq!(tracker.focus().unwrap().path, "/test/fast");
    });
}

#[test]
fn objects_of_this_process_are_ignored_by_default() {
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc11") else {
        return;
    };
    world.serve_session(true);
    world.serve_registry();
    let app = world.app(&[entry_spec(ENTRY)]);
    run(&event_loop, async {
        let bus = world.session_bus().await;
        let (tracker, events, _sub) = tracker(&event_loop, &bus, FocusOptions::default());
        wait_available(&tracker).await;
        app.emit_focus(ENTRY, true);
        settle().await;
        assert!(tracker.focus().is_none());
        assert_eq!(count(&events, &FocusEvent::FocusChanged), 0);
        // A caret move cannot make it the focus either.
        app.emit_caret(ENTRY, 1);
        settle().await;
        assert!(tracker.focus().is_none());
    });
}

#[test]
fn the_focus_ends_when_the_application_leaves_the_bus() {
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc12") else {
        return;
    };
    world.serve_session(true);
    world.serve_registry();
    let app = world.app(&[entry_spec(ENTRY)]);
    run(&event_loop, async {
        let bus = world.session_bus().await;
        let (tracker, events, _sub) = tracker(&event_loop, &bus, own_process());
        wait_available(&tracker).await;
        app.emit_focus(ENTRY, true);
        wait_events(&events, FocusEvent::FocusChanged, 1).await;
        drop(app);
        wait_events(&events, FocusEvent::FocusLost, 1).await;
        assert!(tracker.focus().is_none());
    });
}

#[test]
fn without_org_a11y_bus_the_tracker_waits_for_it() {
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc13") else {
        return;
    };
    world.serve_registry();
    run(&event_loop, async {
        let bus = world.session_bus().await;
        let (tracker, events, _sub) = tracker(&event_loop, &bus, own_process());
        until(|| tracker.status() == TrackerStatus::Unavailable(UnavailableReason::NoBus)).await;
        settle().await;
        assert_eq!(world.registry_log.count_prefix("RegisterEvent"), 0);
        assert!(!tracker.is_available());
        // The name appears: the tracker connects without a call from here.
        world.serve_session(true);
        wait_available(&tracker).await;
        assert_eq!(world.registry_log.count_prefix("RegisterEvent"), 3);
        assert_eq!(
            *events.borrow(),
            vec![
                FocusEvent::Status(TrackerStatus::Connecting),
                FocusEvent::Status(TrackerStatus::Unavailable(UnavailableReason::NoBus)),
                FocusEvent::Status(TrackerStatus::Available),
            ]
        );
    });
}

#[test]
fn a_registry_that_refuses_every_event_makes_it_unavailable() {
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc14") else {
        return;
    };
    world.serve_session(true);
    world.refuse.store(true, Ordering::SeqCst);
    world.serve_registry();
    run(&event_loop, async {
        let bus = world.session_bus().await;
        let (tracker, _events, _sub) = tracker(&event_loop, &bus, own_process());
        until(|| matches!(tracker.status(), TrackerStatus::Unavailable(_))).await;
        match tracker.status() {
            TrackerStatus::Unavailable(UnavailableReason::Refused(text)) => {
                assert!(text.contains("registration refused"), "{text}");
            }
            other => panic!("unexpected status {other:?}"),
        }
        assert_eq!(world.registry_log.count_prefix("RegisterEvent"), 3);
    });
}

#[test]
fn losing_the_registry_and_getting_it_back() {
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc15") else {
        return;
    };
    world.serve_session(true);
    world.serve_registry();
    let app = world.app(&[entry_spec(ENTRY)]);
    run(&event_loop, async {
        let bus = world.session_bus().await;
        let (tracker, events, _sub) = tracker(&event_loop, &bus, own_process());
        wait_available(&tracker).await;
        app.emit_focus(ENTRY, true);
        wait_events(&events, FocusEvent::FocusChanged, 1).await;
        world.close_registry();
        until(|| tracker.status() == TrackerStatus::Unavailable(UnavailableReason::Lost)).await;
        // The focus is gone with the connection.
        assert_eq!(count(&events, &FocusEvent::FocusLost), 1);
        assert!(tracker.focus().is_none());
        // The registry is back; the retry finds it within the interval.
        world.serve_registry();
        let started = std::time::Instant::now();
        wait_available(&tracker).await;
        assert!(started.elapsed() < FocusTracker::RETRY_INTERVAL + Duration::from_secs(3));
        // And it works again.
        app.emit_focus(ENTRY, true);
        wait_events(&events, FocusEvent::FocusChanged, 2).await;
    });
}

#[test]
fn losing_the_accessibility_bus() {
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc16") else {
        return;
    };
    world.serve_session(true);
    world.serve_registry();
    run(&event_loop, async {
        let bus = world.session_bus().await;
        let (tracker, _events, _sub) = tracker(&event_loop, &bus, own_process());
        wait_available(&tracker).await;
        world.kill_a11y_bus();
        until(|| matches!(tracker.status(), TrackerStatus::Unavailable(_))).await;
        assert_eq!(
            tracker.status(),
            TrackerStatus::Unavailable(UnavailableReason::Lost)
        );
    });
}

#[test]
fn the_accessibility_flag_is_read_and_written() {
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc17") else {
        return;
    };
    run(&event_loop, async {
        let bus = world.session_bus().await;
        // No org.a11y.Bus yet: errors.
        assert!(accessibility_enabled(&bus).await.is_err());
        assert!(set_accessibility_enabled(&bus, true).await.is_err());
        world.serve_session(false);
        assert!(!accessibility_enabled(&bus).await.unwrap());
        set_accessibility_enabled(&bus, true).await.unwrap();
        assert!(world.status.enabled.load(Ordering::SeqCst));
        assert!(accessibility_enabled(&bus).await.unwrap());
        set_accessibility_enabled(&bus, false).await.unwrap();
        assert!(!world.status.enabled.load(Ordering::SeqCst));
        assert_eq!(*world.status.sets.lock().unwrap(), vec![true, false]);
    });
}

#[test]
fn a_disabled_tracker_does_nothing_and_enabling_again_works() {
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc18") else {
        return;
    };
    world.serve_session(true);
    world.serve_registry();
    let app = world.app(&[entry_spec(ENTRY)]);
    run(&event_loop, async {
        let bus = world.session_bus().await;
        let tracker = FocusTracker::new(&event_loop, &bus, own_process());
        let (events, callback) = record::<FocusEvent>();
        let _sub = tracker.subscribe(callback);
        assert!(!tracker.is_enabled());
        assert_eq!(tracker.status(), TrackerStatus::Disabled);
        settle().await;
        assert!(world.registry_log.all().is_empty());
        tracker.set_enabled(true);
        tracker.set_enabled(true);
        wait_available(&tracker).await;
        app.emit_focus(ENTRY, true);
        wait_events(&events, FocusEvent::FocusChanged, 1).await;
        // Disabling clears the focus.
        tracker.set_enabled(false);
        assert!(tracker.focus().is_none());
        assert_eq!(count(&events, &FocusEvent::FocusLost), 1);
        assert_eq!(tracker.status(), TrackerStatus::Disabled);
        tracker.set_enabled(true);
        wait_available(&tracker).await;
        app.emit_focus(ENTRY, true);
        wait_events(&events, FocusEvent::FocusChanged, 2).await;
        assert_eq!(world.registry_log.count_prefix("RegisterEvent"), 6);
    });
}

#[test]
fn a_registry_that_leaves_during_registration_is_lost() {
    // The registry gives up its name while the second `RegisterEvent` is
    // answered (300 ms later); the third finds no registry. One event was
    // registered, but the registry is gone: the tracker must not report
    // `Available` on a registry that left before it was connected.
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc19") else {
        return;
    };
    world.serve_session(true);
    world.registry_leave_at.store(2, Ordering::SeqCst);
    world.serve_registry();
    run(&event_loop, async {
        let bus = world.session_bus().await;
        let (tracker, events, _sub) = tracker(&event_loop, &bus, own_process());
        // The second call reaches the registry; the third finds no owner
        // (the bus daemon answers it). The second's answer comes 300 ms on.
        until(|| world.registry_log.count_prefix("RegisterEvent") == 2).await;
        sleep(Duration::from_millis(300)).await;
        settle().await;
        assert_eq!(
            tracker.status(),
            TrackerStatus::Unavailable(UnavailableReason::Lost)
        );
        assert_eq!(
            count(&events, &FocusEvent::Status(TrackerStatus::Available)),
            0,
            "{:?}",
            events.borrow()
        );
    });
}

#[test]
fn an_accessibility_bus_that_never_answers_is_given_up() {
    // `org.a11y.Bus` hands out the address of a socket that is listened on
    // but never answered (a stopped bus daemon): the connection attempt is
    // given up (`Unavailable(NoBus)`) instead of connecting for ever.
    let event_loop = EventLoop::new().unwrap();
    let Some(mut world) = World::start("fc20") else {
        return;
    };
    let dir = hypertk_core::testing::ShortTempDir::new("fc20h").unwrap();
    let socket = dir.path().join("bus");
    let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    world.serve_session_at(true, &format!("unix:path={}", socket.display()));
    run(&event_loop, async {
        let bus = world.session_bus().await;
        let started = std::time::Instant::now();
        let (tracker, _events, _sub) = tracker(&event_loop, &bus, own_process());
        until(|| matches!(tracker.status(), TrackerStatus::Unavailable(_))).await;
        assert_eq!(
            tracker.status(),
            TrackerStatus::Unavailable(UnavailableReason::NoBus)
        );
        // Bounded well within the test's watchdog.
        assert!(started.elapsed() < Duration::from_secs(15));
    });
}
