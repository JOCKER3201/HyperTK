//! HyperTK, no upstream counterpart: tests of `crate::dispatch` (target
//! choice, clipping, interception, exclusivity, scroll routing, destroyed
//! targets). The touch slop is Android's `TOUCH_SLOP` (8 dp,
//! `ViewConfiguration.java`) at 1 px per dp.

use hypertk_core::geom::Point;
use hypertk_input::{DeviceClass, MotionAction, ScrollSource};

use super::testing::{Counter, Harness, child};
use crate::handlers::{DragHandler, PointHandler, TapHandler, WheelHandler};

/// Android's `TOUCH_SLOP` in dp (`ViewConfiguration.java`).
const TOUCH_SLOP: f32 = 8.0;

fn tap_log(tap: &TapHandler, log: &Counter, name: &'static str) {
    let l = log.clone();
    tap.tapped
        .connect(move |_| l.push(format!("{name} tapped")))
        .detach();
    let l = log.clone();
    tap.canceled
        .connect(move |_| l.push(format!("{name} canceled")))
        .detach();
}

#[test]
fn the_topmost_of_two_overlapping_items_takes_the_down() {
    let mut h = Harness::new(200.0, 200.0);
    let root = h.root();
    let below = child(&root, 0.0, 0.0, 100.0, 100.0);
    let above = child(&root, 50.0, 50.0, 100.0, 100.0);
    let log = Counter::default();
    tap_log(&TapHandler::new(&below), &log, "below");
    tap_log(&TapHandler::new(&above), &log, "above");

    h.tap(DeviceClass::TouchScreen, 75.0, 75.0, 50);
    assert_eq!(log.take(), ["above tapped"]);
    h.time += 500;
    h.tap(DeviceClass::TouchScreen, 25.0, 25.0, 50);
    assert_eq!(log.take(), ["below tapped"]);

    // z order beats insertion order.
    below.z.set(1.0);
    h.time += 500;
    h.tap(DeviceClass::TouchScreen, 75.0, 75.0, 50);
    assert_eq!(log.take(), ["below tapped"]);
}

#[test]
fn a_clipping_ancestor_hides_children_outside_it() {
    let mut h = Harness::new(200.0, 200.0);
    let root = h.root();
    let clipper = child(&root, 0.0, 0.0, 50.0, 50.0);
    clipper.clip.set(true);
    let inner = child(&clipper, 0.0, 0.0, 150.0, 150.0);
    let log = Counter::default();
    tap_log(&TapHandler::new(&inner), &log, "inner");

    h.tap(DeviceClass::TouchScreen, 100.0, 100.0, 50);
    assert!(log.take().is_empty(), "outside the clip");
    h.time += 500;
    h.tap(DeviceClass::TouchScreen, 25.0, 25.0, 50);
    assert_eq!(log.take(), ["inner tapped"]);

    // Without the clip the child outside its parent gets it.
    clipper.clip.set(false);
    h.time += 500;
    h.tap(DeviceClass::TouchScreen, 100.0, 100.0, 50);
    assert_eq!(log.take(), ["inner tapped"]);
}

#[test]
fn a_zero_size_parents_child_outside_it_receives_events() {
    let mut h = Harness::new(200.0, 200.0);
    let root = h.root();
    let parent = child(&root, 20.0, 20.0, 0.0, 0.0);
    let leaf = child(&parent, 10.0, 10.0, 40.0, 40.0);
    let log = Counter::default();
    tap_log(&TapHandler::new(&leaf), &log, "leaf");

    h.tap(DeviceClass::TouchScreen, 50.0, 50.0, 50);
    assert_eq!(log.take(), ["leaf tapped"]);
}

#[test]
fn a_drag_handler_ancestor_intercepts_past_the_touch_slop_and_cancels_the_childs_tap() {
    let mut h = Harness::new(300.0, 300.0);
    let root = h.root();
    let panel = child(&root, 0.0, 0.0, 300.0, 300.0);
    let button = child(&panel, 50.0, 50.0, 100.0, 100.0);
    let drag = DragHandler::new(&panel);
    let tap = TapHandler::new(&button);
    let log = Counter::default();
    tap_log(&tap, &log, "button");

    h.send(MotionAction::Down, DeviceClass::TouchScreen, 100.0, 100.0);
    assert!(tap.pressed.get());
    // Within the slop: the tap keeps the gesture.
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        100.0,
        100.0 + TOUCH_SLOP,
    );
    assert!(log.take().is_empty());
    assert!(!drag.active.get());
    // Past it: the drag handler steals the gesture.
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        100.0,
        100.0 + TOUCH_SLOP + 1.0,
    );
    assert_eq!(log.take(), ["button canceled"]);
    assert!(!tap.pressed.get());
    assert!(drag.active.get());
    // The rest goes to the drag.
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        100.0,
        140.0,
    );
    assert_eq!(panel.y.get(), 140.0 - (100.0 + TOUCH_SLOP + 1.0));
    h.send_after(10, MotionAction::Up, DeviceClass::TouchScreen, 100.0, 140.0);
    assert!(!drag.active.get());
    assert!(log.take().is_empty(), "no tap after the drag");
}

#[test]
fn an_exclusive_point_handler_is_not_intercepted() {
    let mut h = Harness::new(300.0, 300.0);
    let root = h.root();
    let panel = child(&root, 0.0, 0.0, 300.0, 300.0);
    let area = child(&panel, 50.0, 50.0, 100.0, 100.0);
    let drag = DragHandler::new(&panel);
    let point = PointHandler::new(&area);
    point.exclusive.set(true);
    let log = Counter::default();
    for (signal, name) in [
        (&point.pressed, "pressed"),
        (&point.moved, "moved"),
        (&point.released, "released"),
    ] {
        let l = log.clone();
        signal.connect(move |_| l.push(name)).detach();
    }
    let l = log.clone();
    point.canceled.connect(move |_| l.push("canceled")).detach();

    h.send(MotionAction::Down, DeviceClass::TouchScreen, 100.0, 100.0);
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        100.0,
        130.0,
    );
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        100.0,
        160.0,
    );
    h.send_after(10, MotionAction::Up, DeviceClass::TouchScreen, 100.0, 160.0);
    assert_eq!(log.take(), ["pressed", "moved", "moved", "released"]);
    assert!(!drag.active.get());
    assert_eq!(panel.y.get(), 0.0);
}

#[test]
fn scroll_goes_to_the_topmost_wheel_handler() {
    let mut h = Harness::new(200.0, 200.0);
    let root = h.root();
    let below = child(&root, 0.0, 0.0, 200.0, 200.0);
    let above = child(&root, 0.0, 0.0, 100.0, 100.0);
    let log = Counter::default();
    for (item, name) in [(&below, "below"), (&above, "above")] {
        let wheel = WheelHandler::new(item);
        let l = log.clone();
        wheel.wheel.connect(move |_| l.push(name)).detach();
    }
    h.scroll(
        DeviceClass::Mouse,
        Point::new(50.0, 50.0),
        ScrollSource::Wheel,
        Point::new(0.0, 15.0),
        (0, 120),
        false,
    );
    assert_eq!(log.take(), ["above"]);
    h.scroll(
        DeviceClass::Mouse,
        Point::new(150.0, 150.0),
        ScrollSource::Wheel,
        Point::new(0.0, 15.0),
        (0, 120),
        false,
    );
    assert_eq!(log.take(), ["below"]);
}

#[test]
fn a_destroyed_target_gets_no_more_events() {
    let mut h = Harness::new(200.0, 200.0);
    let root = h.root();
    let target = child(&root, 0.0, 0.0, 100.0, 100.0);
    let point = PointHandler::new(&target);
    point.exclusive.set(true);
    let log = Counter::default();
    for (signal, name) in [
        (&point.pressed, "pressed"),
        (&point.moved, "moved"),
        (&point.released, "released"),
    ] {
        let l = log.clone();
        signal.connect(move |_| l.push(name)).detach();
    }
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 50.0, 50.0);
    assert_eq!(log.take(), ["pressed"]);
    target.destroy();
    h.send_after(10, MotionAction::Move, DeviceClass::TouchScreen, 60.0, 60.0);
    h.send_after(10, MotionAction::Up, DeviceClass::TouchScreen, 60.0, 60.0);
    assert!(log.take().is_empty());
}

#[test]
fn a_second_button_on_an_empty_area_reaches_its_handler() {
    let mut h = Harness::new(200.0, 200.0);
    let root = h.root();
    let item = child(&root, 0.0, 0.0, 200.0, 200.0);
    let tap = TapHandler::new(&item);
    tap.accepted_buttons
        .set(hypertk_input::Buttons::default().with(hypertk_input::Button::Secondary));
    let log = Counter::default();
    let l = log.clone();
    tap.tapped
        .connect(move |t| l.push(format!("{:?}", t.button)))
        .detach();
    // The primary button is not accepted: nobody takes the Down.
    h.send_button(
        MotionAction::Down,
        hypertk_input::Button::Primary,
        50.0,
        50.0,
    );
    h.time += 20;
    h.send_button(
        MotionAction::ButtonPress,
        hypertk_input::Button::Secondary,
        50.0,
        50.0,
    );
    h.time += 20;
    h.send_button(
        MotionAction::ButtonRelease,
        hypertk_input::Button::Secondary,
        50.0,
        50.0,
    );
    h.time += 20;
    h.send_button(MotionAction::Up, hypertk_input::Button::Primary, 50.0, 50.0);
    assert_eq!(log.take(), ["Secondary"]);
}
