// HyperTK integration test, no upstream counterpart.
//
// Android-style dispatch over a synthetic tree and the gesture detectors fed
// with synthetic event streams and times. Expected values come from
// ViewConfiguration's constants (TOUCH_SLOP 8 dp, TAP_TIMEOUT 100 ms,
// DEFAULT_LONG_PRESS_TIMEOUT 400 ms, DOUBLE_TAP_TIMEOUT 300 ms,
// DOUBLE_TAP_MIN_TIME 40 ms, DOUBLE_TAP_SLOP 100 dp, MINIMUM_FLING_VELOCITY
// 50 dp/s, MAXIMUM_FLING_VELOCITY 8000 dp/s) and from the dispatch rules of
// ViewGroup.dispatchTouchEvent.

use std::os::unix::net::UnixStream;
use std::time::Duration;

use hypertk_core::geom::{Point, Rect};
use hypertk_input::detectors::{
    Detector, DragAxis, DragDetector, Gesture, HoverDetector, PinchDetector, TapDetector,
    WheelDetector,
};
use hypertk_input::dispatch::{Dispatcher, InputTree};
use hypertk_input::{
    Button, Buttons, DeviceClass, DeviceSet, Modifiers, MotionAction, MotionEvent, PointerCoords,
    Scroll, ScrollSource, ViewConfiguration,
};
use hypertk_wayland_client::{Connection, Proxy};

/// A proxy to put into events: the display of a connection without a server.
fn dummy_surface() -> (Connection, Proxy) {
    let (a, _b) = UnixStream::pair().expect("socketpair");
    let conn = Connection::connect_to_fd(a.into()).expect("connection");
    let display = conn.display();
    (conn, display)
}

fn ms(v: u64) -> Duration {
    Duration::from_millis(v)
}

struct Events {
    surface: Proxy,
    _conn: Connection,
    down_time: Duration,
}

impl Events {
    fn new() -> Events {
        let (conn, surface) = dummy_surface();
        Events {
            surface,
            _conn: conn,
            down_time: Duration::ZERO,
        }
    }

    fn event(
        &mut self,
        action: MotionAction,
        device: DeviceClass,
        t: u64,
        pointers: &[(i32, f32, f32)],
        action_index: usize,
    ) -> MotionEvent {
        if action == MotionAction::Down {
            self.down_time = ms(t);
        }
        MotionEvent {
            action,
            action_index,
            device,
            time: ms(t),
            down_time: self.down_time,
            pointers: pointers
                .iter()
                .map(|&(id, x, y)| PointerCoords {
                    id,
                    position: Point::new(x, y),
                    pressure: 1.0,
                    ..PointerCoords::default()
                })
                .collect(),
            buttons: Buttons(1),
            action_button: matches!(action, MotionAction::Down | MotionAction::Up)
                .then_some(Button::Primary),
            modifiers: Modifiers::default(),
            surface: self.surface.clone(),
            scroll: None,
            serial: 0,
        }
    }

    fn touch(&mut self, action: MotionAction, t: u64, x: f32, y: f32) -> MotionEvent {
        self.event(action, DeviceClass::TouchScreen, t, &[(0, x, y)], 0)
    }
}

// ----------------------------------------------------------------------
// Dispatch
// ----------------------------------------------------------------------

/// root (0) ⊃ list (1, intercepts after 8 px of vertical movement)
///          ⊃ button (2) and button (3) side by side; overlay (4) on top
///          of the right half, which handles nothing unless enabled.
struct TestTree {
    rects: Vec<Rect>,
    children: Vec<Vec<usize>>,
    handles: Vec<bool>,
    intercepting: Vec<bool>,
    log: Vec<(usize, MotionAction, usize)>,
    observed: Vec<MotionAction>,
    intercept_start: Option<Point>,
}

impl TestTree {
    fn new() -> TestTree {
        TestTree {
            rects: vec![
                Rect::new(0.0, 0.0, 400.0, 400.0),
                Rect::new(0.0, 0.0, 400.0, 400.0),
                Rect::new(0.0, 0.0, 200.0, 100.0),
                Rect::new(200.0, 0.0, 200.0, 100.0),
                Rect::new(200.0, 0.0, 200.0, 400.0),
            ],
            children: vec![vec![1, 4], vec![2, 3], vec![], vec![], vec![]],
            handles: vec![false, true, true, true, false],
            intercepting: vec![false, true, false, false, false],
            log: Vec::new(),
            observed: Vec::new(),
            intercept_start: None,
        }
    }

    fn received(&self, node: usize) -> Vec<MotionAction> {
        self.log
            .iter()
            .filter(|(n, _, _)| *n == node)
            .map(|(_, a, _)| *a)
            .collect()
    }
}

impl InputTree for TestTree {
    type Node = usize;

    fn root(&self) -> usize {
        0
    }

    fn children(&self, node: usize) -> Vec<usize> {
        self.children[node].clone()
    }

    fn accepts(&self, node: usize, point: Point) -> bool {
        self.rects[node].contains(point)
    }

    fn intercept(&mut self, node: usize, event: &MotionEvent) -> bool {
        if !self.intercepting[node] {
            return false;
        }
        match event.action {
            MotionAction::Down => {
                self.intercept_start = Some(event.position());
                false
            }
            MotionAction::Move => self
                .intercept_start
                .is_some_and(|s| (event.position().y - s.y).abs() > 8.0),
            _ => false,
        }
    }

    fn handle(&mut self, node: usize, event: &MotionEvent) -> bool {
        self.log.push((node, event.action, event.pointers.len()));
        self.handles[node]
    }

    fn observe(&mut self, event: &MotionEvent) {
        self.observed.push(event.action);
    }
}

#[test]
fn down_picks_the_topmost_child_and_moves_follow_it() {
    let mut ev = Events::new();
    let mut tree = TestTree::new();
    let mut dispatcher = Dispatcher::new();
    assert!(dispatcher.dispatch(&mut tree, &ev.touch(MotionAction::Down, 0, 50.0, 50.0)));
    assert_eq!(dispatcher.targets(0), vec![0, 1, 2]);
    // A horizontal move stays with the button, even outside its bounds.
    assert!(dispatcher.dispatch(&mut tree, &ev.touch(MotionAction::Move, 10, 250.0, 52.0)));
    assert!(dispatcher.dispatch(&mut tree, &ev.touch(MotionAction::Up, 20, 250.0, 52.0)));
    assert_eq!(
        tree.received(2),
        vec![MotionAction::Down, MotionAction::Move, MotionAction::Up]
    );
    assert!(tree.received(1).is_empty(), "the list only intercepts");
    assert_eq!(
        tree.observed,
        vec![MotionAction::Down, MotionAction::Move, MotionAction::Up],
        "observers see every event first"
    );
    assert!(dispatcher.targets(0).is_empty(), "up clears the targets");
}

#[test]
fn a_child_that_declines_is_skipped() {
    let mut ev = Events::new();
    let mut tree = TestTree::new();
    let mut dispatcher = Dispatcher::new();
    // The overlay (4) is topmost at x = 300 but declines; the list (1)
    // gets the down through its button 3.
    dispatcher.dispatch(&mut tree, &ev.touch(MotionAction::Down, 0, 300.0, 50.0));
    assert_eq!(tree.received(4), vec![MotionAction::Down]);
    assert_eq!(dispatcher.targets(0), vec![0, 1, 3]);
    // Below the buttons the list handles the down itself.
    dispatcher.dispatch(&mut tree, &ev.touch(MotionAction::Down, 100, 100.0, 300.0));
    assert_eq!(dispatcher.targets(0), vec![0, 1]);
    assert_eq!(tree.received(1), vec![MotionAction::Down]);
}

#[test]
fn ancestor_intercepts_after_slop_and_the_child_gets_cancel() {
    let mut ev = Events::new();
    let mut tree = TestTree::new();
    let mut dispatcher = Dispatcher::new();
    dispatcher.dispatch(&mut tree, &ev.touch(MotionAction::Down, 0, 50.0, 50.0));
    dispatcher.dispatch(&mut tree, &ev.touch(MotionAction::Move, 10, 50.0, 55.0));
    assert_eq!(
        tree.received(2),
        vec![MotionAction::Down, MotionAction::Move]
    );
    // 10 px down: past the list's slop.
    dispatcher.dispatch(&mut tree, &ev.touch(MotionAction::Move, 20, 50.0, 60.0));
    assert_eq!(
        tree.received(2),
        vec![MotionAction::Down, MotionAction::Move, MotionAction::Cancel]
    );
    assert!(
        tree.received(1).is_empty(),
        "the intercepting event itself is not delivered"
    );
    dispatcher.dispatch(&mut tree, &ev.touch(MotionAction::Move, 30, 50.0, 90.0));
    dispatcher.dispatch(&mut tree, &ev.touch(MotionAction::Up, 40, 50.0, 90.0));
    assert_eq!(tree.received(1), vec![MotionAction::Move, MotionAction::Up]);
    assert_eq!(tree.received(2).len(), 3, "nothing after the cancel");
}

#[test]
fn a_root_that_intercepts_keeps_the_gesture_for_cancel() {
    // ViewGroup: after interception the group has no touch targets and gets
    // the rest of the gesture itself; targets() and cancel() must see that
    // for the root too.
    let mut ev = Events::new();
    let mut tree = TestTree::new();
    tree.intercepting = vec![true, false, false, false, false];
    let mut dispatcher = Dispatcher::new();
    dispatcher.dispatch(&mut tree, &ev.touch(MotionAction::Down, 0, 50.0, 50.0));
    assert_eq!(dispatcher.targets(0), vec![0, 1, 2]);
    dispatcher.dispatch(&mut tree, &ev.touch(MotionAction::Move, 10, 50.0, 70.0));
    assert_eq!(
        tree.received(2),
        vec![MotionAction::Down, MotionAction::Cancel]
    );
    assert_eq!(dispatcher.targets(0), vec![0], "the root took the gesture");
    dispatcher.dispatch(&mut tree, &ev.touch(MotionAction::Move, 20, 50.0, 90.0));
    let template = ev.touch(MotionAction::Move, 30, 50.0, 90.0);
    dispatcher.cancel(&mut tree, &template);
    assert_eq!(
        tree.received(0),
        vec![MotionAction::Move, MotionAction::Cancel]
    );
    assert!(dispatcher.targets(0).is_empty());
}

#[test]
fn disallow_intercept_keeps_the_child() {
    let mut ev = Events::new();
    let mut tree = TestTree::new();
    let mut dispatcher = Dispatcher::new();
    dispatcher.dispatch(&mut tree, &ev.touch(MotionAction::Down, 0, 50.0, 50.0));
    dispatcher.request_disallow_intercept(2, true);
    dispatcher.dispatch(&mut tree, &ev.touch(MotionAction::Move, 10, 50.0, 80.0));
    dispatcher.dispatch(&mut tree, &ev.touch(MotionAction::Up, 20, 50.0, 80.0));
    assert_eq!(
        tree.received(2),
        vec![MotionAction::Down, MotionAction::Move, MotionAction::Up]
    );
    // The flag ends with the gesture.
    dispatcher.dispatch(&mut tree, &ev.touch(MotionAction::Down, 100, 50.0, 50.0));
    dispatcher.dispatch(&mut tree, &ev.touch(MotionAction::Move, 110, 50.0, 80.0));
    assert_eq!(tree.received(2).last(), Some(&MotionAction::Cancel));
}

#[test]
fn capture_by_a_non_target_takes_the_gesture() {
    let mut ev = Events::new();
    let mut tree = TestTree::new();
    let mut dispatcher = Dispatcher::new();
    dispatcher.dispatch(&mut tree, &ev.touch(MotionAction::Down, 0, 50.0, 50.0));
    dispatcher.capture(4);
    dispatcher.dispatch(&mut tree, &ev.touch(MotionAction::Move, 10, 51.0, 50.0));
    assert_eq!(
        tree.received(2),
        vec![MotionAction::Down, MotionAction::Cancel]
    );
    assert_eq!(tree.received(4), vec![MotionAction::Move]);
    assert_eq!(dispatcher.targets(0), vec![4]);
    dispatcher.dispatch(&mut tree, &ev.touch(MotionAction::Up, 20, 51.0, 50.0));
    assert_eq!(tree.received(4), vec![MotionAction::Move, MotionAction::Up]);
    assert!(dispatcher.targets(0).is_empty());
}

#[test]
fn multi_touch_splits_pointers_between_targets() {
    let mut ev = Events::new();
    let mut tree = TestTree::new();
    tree.intercepting[1] = false;
    let mut dispatcher = Dispatcher::new();
    let t = DeviceClass::TouchScreen;
    dispatcher.dispatch(
        &mut tree,
        &ev.event(MotionAction::Down, t, 0, &[(0, 50.0, 50.0)], 0),
    );
    // A second finger on the other button.
    dispatcher.dispatch(
        &mut tree,
        &ev.event(
            MotionAction::PointerDown,
            t,
            10,
            &[(0, 50.0, 50.0), (1, 250.0, 50.0)],
            1,
        ),
    );
    assert_eq!(dispatcher.targets(0), vec![0, 1, 2]);
    assert_eq!(dispatcher.targets(1), vec![0, 1, 3]);
    // Each button sees its own finger as a single-pointer gesture; the
    // first button sees the second finger's down as a move of its own.
    assert!(tree.log.contains(&(3, MotionAction::Down, 1)));
    assert_eq!(tree.log.last(), Some(&(2, MotionAction::Move, 1)));
    dispatcher.dispatch(
        &mut tree,
        &ev.event(
            MotionAction::Move,
            t,
            20,
            &[(0, 52.0, 50.0), (1, 252.0, 50.0)],
            0,
        ),
    );
    dispatcher.dispatch(
        &mut tree,
        &ev.event(
            MotionAction::PointerUp,
            t,
            30,
            &[(0, 52.0, 50.0), (1, 252.0, 50.0)],
            0,
        ),
    );
    assert_eq!(
        tree.received(2),
        vec![
            MotionAction::Down,
            MotionAction::Move,
            MotionAction::Move,
            MotionAction::Up
        ]
    );
    assert_eq!(
        tree.received(3),
        vec![MotionAction::Down, MotionAction::Move, MotionAction::Move]
    );
    dispatcher.dispatch(
        &mut tree,
        &ev.event(MotionAction::Up, t, 40, &[(1, 252.0, 50.0)], 0),
    );
    assert_eq!(tree.received(3).last(), Some(&MotionAction::Up));
}

#[test]
fn hover_enter_and_exit_pairs() {
    let mut ev = Events::new();
    let mut tree = TestTree::new();
    // Only the buttons take hover.
    tree.handles = vec![false, false, true, true, false];
    let mut dispatcher = Dispatcher::new();
    let m = DeviceClass::Mouse;
    dispatcher.dispatch(
        &mut tree,
        &ev.event(MotionAction::HoverEnter, m, 0, &[(0, 50.0, 50.0)], 0),
    );
    dispatcher.dispatch(
        &mut tree,
        &ev.event(MotionAction::HoverMove, m, 1, &[(0, 60.0, 50.0)], 0),
    );
    dispatcher.dispatch(
        &mut tree,
        &ev.event(MotionAction::HoverMove, m, 2, &[(0, 250.0, 50.0)], 0),
    );
    dispatcher.dispatch(
        &mut tree,
        &ev.event(MotionAction::HoverMove, m, 3, &[(0, 250.0, 300.0)], 0),
    );
    dispatcher.dispatch(
        &mut tree,
        &ev.event(MotionAction::HoverMove, m, 4, &[(0, 260.0, 300.0)], 0),
    );
    dispatcher.dispatch(
        &mut tree,
        &ev.event(MotionAction::HoverExit, m, 5, &[(0, 260.0, 300.0)], 0),
    );
    assert_eq!(
        tree.received(2),
        vec![
            MotionAction::HoverEnter,
            MotionAction::HoverMove,
            MotionAction::HoverExit
        ]
    );
    // Button 3: entered from button 2 (exit before enter), left for empty
    // space; the overlay above it declined the enter once and was skipped
    // afterwards.
    assert_eq!(
        tree.received(3),
        vec![MotionAction::HoverEnter, MotionAction::HoverExit]
    );
    let order: Vec<_> = tree
        .log
        .iter()
        .filter(|(n, a, _)| {
            (*n == 2 && *a == MotionAction::HoverExit)
                || (*n == 3 && *a == MotionAction::HoverEnter)
        })
        .map(|(n, _, _)| *n)
        .collect();
    assert_eq!(order, vec![2, 3], "exit of the old node comes first");
    assert_eq!(
        tree.received(4)
            .iter()
            .filter(|a| **a == MotionAction::HoverEnter)
            .count(),
        1,
        "probed once per hover session"
    );
}

#[test]
fn scroll_goes_to_the_deepest_node_that_takes_it() {
    let mut ev = Events::new();
    let mut tree = TestTree::new();
    tree.handles = vec![false, true, false, false, false];
    let mut dispatcher = Dispatcher::new();
    let mut scroll = ev.event(
        MotionAction::Scroll,
        DeviceClass::Mouse,
        0,
        &[(0, 50.0, 50.0)],
        0,
    );
    scroll.scroll = Some(Scroll {
        source: ScrollSource::Wheel,
        delta: Point::new(0.0, 15.0),
        value120: (0, 120),
        stop: false,
        inverted: false,
    });
    assert!(dispatcher.dispatch(&mut tree, &scroll));
    assert_eq!(tree.received(2), vec![MotionAction::Scroll], "tried first");
    assert_eq!(tree.received(1), vec![MotionAction::Scroll], "took it");
}

#[test]
fn cancel_reaches_every_target() {
    let mut ev = Events::new();
    let mut tree = TestTree::new();
    let mut dispatcher = Dispatcher::new();
    dispatcher.dispatch(&mut tree, &ev.touch(MotionAction::Down, 0, 50.0, 50.0));
    let template = ev.touch(MotionAction::Move, 5, 50.0, 50.0);
    dispatcher.cancel(&mut tree, &template);
    assert_eq!(
        tree.received(2),
        vec![MotionAction::Down, MotionAction::Cancel]
    );
    assert!(dispatcher.targets(0).is_empty());
}

// ----------------------------------------------------------------------
// Configuration
// ----------------------------------------------------------------------

#[test]
fn view_configuration_matches_android() {
    let c = ViewConfiguration::new(1.0);
    assert_eq!(c.touch_slop, 8.0);
    assert_eq!(c.pointer_slop, 8.0);
    assert_eq!(c.paging_touch_slop, 16.0);
    assert_eq!(c.double_tap_slop, 100.0);
    assert_eq!(c.double_tap_touch_slop, 8.0);
    assert_eq!(c.minimum_fling_velocity, 50.0);
    assert_eq!(c.maximum_fling_velocity, 8000.0);
    assert_eq!(c.tap_timeout, ms(100));
    assert_eq!(c.long_press_timeout, ms(400));
    assert_eq!(c.double_tap_timeout, ms(300));
    assert_eq!(c.double_tap_min_time, ms(40));
    let scaled = ViewConfiguration::new(1.5);
    assert_eq!(scaled.touch_slop, 12.0);
    assert_eq!(scaled.maximum_fling_velocity, 12000.0);
    assert_eq!(scaled.long_press_timeout, ms(400), "times do not scale");
}

// ----------------------------------------------------------------------
// Detectors
// ----------------------------------------------------------------------

fn feed(detector: &mut impl Detector, events: &[MotionEvent]) -> Vec<Gesture> {
    let mut out = Vec::new();
    for e in events {
        detector.on_motion(e, &mut out);
    }
    out
}

#[test]
fn tap_versus_drag_versus_long_press() {
    let mut ev = Events::new();
    let config = ViewConfiguration::new(1.0);

    // Tap: released within the slop before the long-press timeout.
    let mut tap = TapDetector::new(config);
    let out = feed(
        &mut tap,
        &[
            ev.touch(MotionAction::Down, 0, 10.0, 10.0),
            ev.touch(MotionAction::Move, 50, 15.0, 14.0),
            ev.touch(MotionAction::Up, 90, 15.0, 14.0),
        ],
    );
    assert_eq!(out.len(), 2);
    assert!(matches!(
        out[0],
        Gesture::Pressed {
            button: Button::Primary,
            ..
        }
    ));
    assert!(matches!(
        out[1],
        Gesture::Tap {
            count: 1,
            device: DeviceClass::TouchScreen,
            ..
        }
    ));
    assert_eq!(tap.next_deadline(), None);

    // Drag: past 8 px the tap detector lets go, the drag detector starts.
    let mut tap = TapDetector::new(config);
    let mut drag = DragDetector::new(config);
    let events = [
        ev.touch(MotionAction::Down, 0, 10.0, 10.0),
        ev.touch(MotionAction::Move, 16, 15.0, 10.0),
        ev.touch(MotionAction::Move, 32, 20.0, 10.0),
        ev.touch(MotionAction::Move, 48, 30.0, 10.0),
        ev.touch(MotionAction::Up, 64, 30.0, 10.0),
    ];
    let taps = feed(&mut tap, &events);
    assert!(matches!(
        taps.last(),
        Some(Gesture::Released {
            cancelled: false,
            ..
        })
    ));
    assert!(!taps.iter().any(|g| matches!(g, Gesture::Tap { .. })));
    let drags = feed(&mut drag, &events);
    assert_eq!(
        drags[0],
        Gesture::DragStarted {
            start: Point::new(10.0, 10.0),
            position: Point::new(20.0, 10.0)
        }
    );
    assert_eq!(
        drags[1],
        Gesture::DragMoved {
            position: Point::new(20.0, 10.0),
            delta: Point::new(10.0, 0.0),
            total: Point::new(10.0, 0.0)
        }
    );
    assert!(matches!(
        drags.last(),
        Some(Gesture::DragEnded {
            cancelled: false,
            ..
        })
    ));

    // Long press: held still past 400 ms, reported through on_time.
    let mut tap = TapDetector::new(config);
    let mut out = feed(&mut tap, &[ev.touch(MotionAction::Down, 1000, 10.0, 10.0)]);
    assert_eq!(tap.next_deadline(), Some(ms(1400)));
    tap.on_time(ms(1399), &mut out);
    assert_eq!(out.len(), 1);
    tap.on_time(ms(1400), &mut out);
    assert!(matches!(out[1], Gesture::LongPress { .. }));
    tap.on_motion(&ev.touch(MotionAction::Up, 1500, 10.0, 10.0), &mut out);
    assert!(matches!(
        out[2],
        Gesture::Released {
            cancelled: false,
            ..
        }
    ));
    assert_eq!(out.len(), 3, "no tap after a long press");
}

#[test]
fn double_tap_timing() {
    let mut ev = Events::new();
    let config = ViewConfiguration::new(1.0);
    let mut tap = TapDetector::new(config);
    tap.double_tap = true;

    // Two taps 100 ms apart: a double tap; the first is not reported alone.
    let mut out = feed(
        &mut tap,
        &[
            ev.touch(MotionAction::Down, 0, 10.0, 10.0),
            ev.touch(MotionAction::Up, 50, 10.0, 10.0),
            ev.touch(MotionAction::Down, 150, 20.0, 15.0),
            ev.touch(MotionAction::Up, 200, 20.0, 15.0),
        ],
    );
    let taps: Vec<u32> = out
        .iter()
        .filter_map(|g| match g {
            Gesture::Tap { count, .. } => Some(*count),
            _ => None,
        })
        .collect();
    assert_eq!(taps, vec![2]);
    assert_eq!(tap.next_deadline(), None);

    // A single tap is confirmed only at the double-tap timeout (300 ms
    // after its down).
    out.clear();
    tap.on_motion(&ev.touch(MotionAction::Down, 1000, 10.0, 10.0), &mut out);
    tap.on_motion(&ev.touch(MotionAction::Up, 1050, 10.0, 10.0), &mut out);
    assert!(!out.iter().any(|g| matches!(g, Gesture::Tap { .. })));
    assert_eq!(tap.next_deadline(), Some(ms(1300)));
    tap.on_time(ms(1300), &mut out);
    assert!(matches!(out.last(), Some(Gesture::Tap { count: 1, .. })));

    // A second down within 40 ms of the up (DOUBLE_TAP_MIN_TIME) is not a
    // double tap: two single taps.
    out.clear();
    let mut tap = TapDetector::new(config);
    tap.double_tap = true;
    for e in [
        ev.touch(MotionAction::Down, 0, 10.0, 10.0),
        ev.touch(MotionAction::Up, 50, 10.0, 10.0),
        ev.touch(MotionAction::Down, 70, 10.0, 10.0),
        ev.touch(MotionAction::Up, 100, 10.0, 10.0),
    ] {
        tap.on_motion(&e, &mut out);
    }
    tap.on_time(ms(1000), &mut out);
    let taps: Vec<u32> = out
        .iter()
        .filter_map(|g| match g {
            Gesture::Tap { count, .. } => Some(*count),
            _ => None,
        })
        .collect();
    assert_eq!(taps, vec![1, 1]);

    // Too far apart (DOUBLE_TAP_SLOP 100 px): not a double tap.
    out.clear();
    let mut tap = TapDetector::new(config);
    tap.double_tap = true;
    for e in [
        ev.touch(MotionAction::Down, 0, 10.0, 10.0),
        ev.touch(MotionAction::Up, 50, 10.0, 10.0),
        ev.touch(MotionAction::Down, 150, 150.0, 10.0),
        ev.touch(MotionAction::Up, 200, 150.0, 10.0),
    ] {
        tap.on_motion(&e, &mut out);
    }
    tap.on_time(ms(2000), &mut out);
    assert_eq!(
        out.iter()
            .filter(|g| matches!(g, Gesture::Tap { count: 1, .. }))
            .count(),
        2
    );
}

#[test]
fn tap_filters_buttons_and_devices() {
    let mut ev = Events::new();
    let config = ViewConfiguration::new(1.0);
    let mut tap = TapDetector::new(config);
    let mut right = ev.event(
        MotionAction::Down,
        DeviceClass::Mouse,
        0,
        &[(0, 1.0, 1.0)],
        0,
    );
    right.action_button = Some(Button::Secondary);
    let mut out = Vec::new();
    assert!(!tap.on_motion(&right, &mut out), "only Primary by default");
    tap.buttons = vec![Button::Secondary];
    assert!(tap.on_motion(&right, &mut out));
    tap.reset();
    tap.devices = DeviceSet::TOUCH;
    let left = ev.event(
        MotionAction::Down,
        DeviceClass::Mouse,
        10,
        &[(0, 1.0, 1.0)],
        0,
    );
    assert!(!tap.on_motion(&left, &mut Vec::new()), "mice excluded");
}

#[test]
fn cancel_ends_a_press() {
    let mut ev = Events::new();
    let mut tap = TapDetector::new(ViewConfiguration::new(1.0));
    let out = feed(
        &mut tap,
        &[
            ev.touch(MotionAction::Down, 0, 10.0, 10.0),
            ev.touch(MotionAction::Cancel, 20, 10.0, 10.0),
        ],
    );
    assert!(matches!(
        out[1],
        Gesture::Released {
            cancelled: true,
            ..
        }
    ));
    assert_eq!(tap.next_deadline(), None);
}

#[test]
fn drag_threshold_per_device_and_axis() {
    let mut ev = Events::new();
    let mut config = ViewConfiguration::new(1.0);
    config.pointer_slop = 3.0;
    // A mouse drags after 3 px, a finger only after 8 px.
    let mut drag = DragDetector::new(config);
    let mouse = [
        ev.event(
            MotionAction::Down,
            DeviceClass::Mouse,
            0,
            &[(0, 0.0, 0.0)],
            0,
        ),
        ev.event(
            MotionAction::Move,
            DeviceClass::Mouse,
            10,
            &[(0, 4.0, 0.0)],
            0,
        ),
    ];
    assert!(matches!(
        feed(&mut drag, &mouse)[0],
        Gesture::DragStarted { .. }
    ));
    let finger = [
        ev.touch(MotionAction::Down, 100, 0.0, 0.0),
        ev.touch(MotionAction::Move, 110, 4.0, 0.0),
    ];
    assert!(feed(&mut drag, &finger).is_empty());
    assert!(!drag.is_dragging());

    // An X-only drag ignores vertical movement for the threshold and the
    // deltas.
    let mut drag = DragDetector::new(config);
    drag.axis = DragAxis::X;
    let out = feed(
        &mut drag,
        &[
            ev.touch(MotionAction::Down, 0, 0.0, 0.0),
            ev.touch(MotionAction::Move, 10, 2.0, 30.0),
            ev.touch(MotionAction::Move, 20, 12.0, 40.0),
        ],
    );
    assert_eq!(
        out,
        vec![
            Gesture::DragStarted {
                start: Point::new(0.0, 0.0),
                position: Point::new(12.0, 40.0)
            },
            Gesture::DragMoved {
                position: Point::new(12.0, 40.0),
                delta: Point::new(12.0, 0.0),
                total: Point::new(12.0, 0.0)
            }
        ]
    );

    // An explicit threshold and accepted devices.
    let mut drag = DragDetector::new(config);
    drag.threshold = Some(20.0);
    drag.devices = DeviceSet::TOUCH;
    assert!(!drag.on_motion(
        &ev.event(
            MotionAction::Down,
            DeviceClass::TouchPad,
            0,
            &[(0, 0.0, 0.0)],
            0
        ),
        &mut Vec::new()
    ));
    let out = feed(
        &mut drag,
        &[
            ev.touch(MotionAction::Down, 0, 0.0, 0.0),
            ev.touch(MotionAction::Move, 10, 15.0, 0.0),
            ev.touch(MotionAction::Move, 20, 25.0, 0.0),
        ],
    );
    assert!(matches!(out[0], Gesture::DragStarted { .. }));
    assert_eq!(out.len(), 2);
}

#[test]
fn fling_velocity_from_samples() {
    let mut ev = Events::new();
    let config = ViewConfiguration::new(1.0);
    let mut drag = DragDetector::new(config);
    // 1000 px/s to the right, a sample every 10 ms.
    let mut events = vec![ev.touch(MotionAction::Down, 0, 0.0, 0.0)];
    for i in 1..=8u64 {
        events.push(ev.touch(MotionAction::Move, i * 10, i as f32 * 10.0, 0.0));
    }
    events.push(ev.touch(MotionAction::Up, 80, 80.0, 0.0));
    let out = feed(&mut drag, &events);
    match out.last() {
        Some(Gesture::DragEnded {
            velocity,
            cancelled: false,
            ..
        }) => {
            assert!((velocity.x - 1000.0).abs() < 1.0, "vx {}", velocity.x);
            assert!(velocity.y.abs() < 1e-3);
        }
        other => panic!("no fling: {other:?}"),
    }

    // Slow: 40 px/s is below MINIMUM_FLING_VELOCITY (50): zero.
    let mut drag = DragDetector::new(config);
    drag.threshold = Some(0.5);
    let mut events = vec![ev.touch(MotionAction::Down, 0, 0.0, 0.0)];
    for i in 1..=8u64 {
        events.push(ev.touch(MotionAction::Move, i * 25, i as f32, 0.0));
    }
    events.push(ev.touch(MotionAction::Up, 200, 8.0, 0.0));
    let out = feed(&mut drag, &events);
    assert!(
        matches!(out.last(), Some(Gesture::DragEnded { velocity, .. }) if *velocity == Point::ZERO)
    );

    // Fast: clamped to MAXIMUM_FLING_VELOCITY (8000).
    let mut drag = DragDetector::new(config);
    let mut events = vec![ev.touch(MotionAction::Down, 0, 0.0, 0.0)];
    for i in 1..=5u64 {
        events.push(ev.touch(MotionAction::Move, i * 5, 0.0, i as f32 * 100.0));
    }
    events.push(ev.touch(MotionAction::Up, 25, 0.0, 500.0));
    let out = feed(&mut drag, &events);
    assert!(
        matches!(out.last(), Some(Gesture::DragEnded { velocity, .. }) if velocity.y == 8000.0)
    );

    // A cancelled drag has no velocity.
    let mut drag = DragDetector::new(config);
    let out = feed(
        &mut drag,
        &[
            ev.touch(MotionAction::Down, 0, 0.0, 0.0),
            ev.touch(MotionAction::Move, 10, 50.0, 0.0),
            ev.touch(MotionAction::Cancel, 20, 50.0, 0.0),
        ],
    );
    assert!(matches!(
        out.last(),
        Some(Gesture::DragEnded { cancelled: true, velocity, .. }) if *velocity == Point::ZERO
    ));
}

#[test]
fn pinch_scale_and_rotation() {
    let mut ev = Events::new();
    let mut pinch = PinchDetector::new(ViewConfiguration::new(1.0));
    let t = DeviceClass::TouchScreen;
    let out = feed(
        &mut pinch,
        &[
            ev.event(MotionAction::Down, t, 0, &[(0, 100.0, 100.0)], 0),
            ev.event(
                MotionAction::PointerDown,
                t,
                10,
                &[(0, 100.0, 100.0), (1, 200.0, 100.0)],
                1,
            ),
            // Span 100 → 120: past the span slop (16 px), the pinch starts
            // here with scale 1.
            ev.event(
                MotionAction::Move,
                t,
                20,
                &[(0, 90.0, 100.0), (1, 210.0, 100.0)],
                0,
            ),
            // Span 240, rotated by 90 degrees.
            ev.event(
                MotionAction::Move,
                t,
                30,
                &[(0, 150.0, -20.0), (1, 150.0, 220.0)],
                0,
            ),
            ev.event(
                MotionAction::PointerUp,
                t,
                40,
                &[(0, 150.0, -20.0), (1, 150.0, 220.0)],
                1,
            ),
        ],
    );
    assert_eq!(
        out[0],
        Gesture::PinchStarted {
            center: Point::new(150.0, 100.0)
        }
    );
    match out[1] {
        Gesture::PinchMoved {
            center,
            scale,
            rotation,
        } => {
            assert_eq!(center, Point::new(150.0, 100.0));
            assert!((scale - 2.0).abs() < 1e-5, "scale {scale}");
            assert!((rotation - 90.0).abs() < 1e-3, "rotation {rotation}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(out[2], Gesture::PinchEnded { cancelled: false });
}

#[test]
fn hover_and_wheel_versus_touchpad() {
    let mut ev = Events::new();
    let mut hover = HoverDetector::default();
    let m = DeviceClass::Mouse;
    let out = feed(
        &mut hover,
        &[
            ev.event(MotionAction::HoverEnter, m, 0, &[(0, 1.0, 2.0)], 0),
            ev.event(MotionAction::HoverMove, m, 1, &[(0, 3.0, 2.0)], 0),
            ev.event(MotionAction::HoverExit, m, 2, &[(0, 3.0, 2.0)], 0),
        ],
    );
    assert_eq!(
        out,
        vec![
            Gesture::Hover {
                position: Point::new(1.0, 2.0),
                hovered: true,
                device: m
            },
            Gesture::Hover {
                position: Point::new(3.0, 2.0),
                hovered: false,
                device: m
            }
        ]
    );
    assert!(!hover.on_motion(
        &ev.event(
            MotionAction::HoverEnter,
            DeviceClass::TouchScreen,
            3,
            &[(0, 0.0, 0.0)],
            0
        ),
        &mut Vec::new()
    ));

    let mut wheel = WheelDetector::default();
    let mut notch = ev.event(MotionAction::Scroll, m, 0, &[(0, 0.0, 0.0)], 0);
    notch.scroll = Some(Scroll {
        source: ScrollSource::Wheel,
        delta: Point::new(0.0, 15.0),
        value120: (0, 120),
        stop: false,
        inverted: false,
    });
    let mut pad = ev.event(
        MotionAction::Scroll,
        DeviceClass::TouchPad,
        1,
        &[(0, 0.0, 0.0)],
        0,
    );
    pad.scroll = Some(Scroll {
        source: ScrollSource::Finger,
        delta: Point::new(0.0, 3.5),
        value120: (0, 0),
        stop: false,
        inverted: true,
    });
    let out = feed(&mut wheel, &[notch, pad]);
    assert_eq!(
        out,
        vec![
            Gesture::Wheel {
                pixels: Point::new(0.0, 15.0),
                value120: (0, 120),
                device: DeviceClass::Mouse
            },
            Gesture::Wheel {
                pixels: Point::new(0.0, 3.5),
                value120: (0, 0),
                device: DeviceClass::TouchPad
            }
        ]
    );
}

#[test]
fn device_sets() {
    assert!(DeviceSet::TOUCH.contains(DeviceClass::TouchScreen));
    assert!(DeviceSet::TOUCH.contains(DeviceClass::Stylus));
    assert!(DeviceSet::TOUCH.contains(DeviceClass::Eraser));
    assert!(!DeviceSet::TOUCH.contains(DeviceClass::Mouse));
    assert!(DeviceSet::POINTER.contains(DeviceClass::TouchPad));
    assert_eq!(DeviceSet::TOUCH | DeviceSet::POINTER, DeviceSet::ALL);
    assert!(Buttons(1).contains(Button::Primary));
    assert!(!Buttons(1).contains(Button::Other(0x110)));
    assert_eq!(Button::from_evdev(0x111), Button::Secondary);
    assert_eq!(Button::from_evdev(0x14b), Button::StylusPrimary);
}
