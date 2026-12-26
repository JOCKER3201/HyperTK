//! HyperTK, no upstream counterpart: tests of `crate::flickable`.
//!
//! Expected values: Android's `ViewConfiguration.java` (TOUCH_SLOP 8 dp,
//! SCROLL_FRICTION 0.015), `config_verticalScrollFactor` (64 dp), and the
//! published `OverScroller` spline: `l = ln(INFLEXION·|v| / (friction ·
//! coeff))`, distance `friction · coeff · e^(DECELERATION_RATE /
//! (DECELERATION_RATE − 1) · l)` with `INFLEXION = 0.35`,
//! `DECELERATION_RATE = ln 0.78 / ln 0.9`, `coeff = 9.80665 · 39.37 · 160 ·
//! dp · 0.84`, evaluated here.

use hypertk_core::geom::Point;
use hypertk_input::{DeviceClass, MotionAction, ScrollSource};

use super::*;
use crate::dispatch::testing::{Counter, Harness, child};
use crate::handlers::TapHandler;

const TOUCH_SLOP: f32 = 8.0;

/// The published spline fling distance for `velocity` px/s at `dp`.
fn spline_distance(velocity: f64, dp: f64) -> f64 {
    let inflexion = 0.35f64;
    let deceleration_rate = 0.78f64.ln() / 0.9f64.ln();
    let friction = 0.015f64;
    let coeff = 9.80665 * 39.37 * (160.0 * dp) * 0.84;
    let l = (inflexion * velocity.abs() / (friction * coeff)).ln();
    friction * coeff * (deceleration_rate / (deceleration_rate - 1.0) * l).exp()
}

fn setup(content_height: f32) -> (Harness, Flickable) {
    let h = Harness::new(200.0, 400.0);
    let flickable = Flickable::new();
    flickable.width.set(200.0);
    flickable.height.set(400.0);
    flickable.content_height.set(content_height);
    h.root().add_child(&flickable);
    h.frame();
    (h, flickable)
}

fn movement_log(flickable: &Flickable) -> Counter {
    let log = Counter::default();
    for (signal, name) in [
        (&flickable.movement_started, "movement started"),
        (&flickable.movement_ended, "movement ended"),
        (&flickable.flick_started, "flick started"),
        (&flickable.flick_ended, "flick ended"),
    ] {
        let l = log.clone();
        signal.connect(move |_| l.push(name)).detach();
    }
    log
}

#[test]
fn a_drag_follows_the_finger_one_to_one_after_the_slop() {
    let (mut h, flickable) = setup(2000.0);
    let log = movement_log(&flickable);
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 100.0, 300.0);
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        100.0,
        300.0 - TOUCH_SLOP,
    );
    assert_eq!(flickable.content_y.get(), 0.0, "within the slop");
    assert!(!flickable.dragging.get());
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        100.0,
        290.0,
    );
    assert!(flickable.dragging.get());
    assert!(flickable.moving.get());
    // RecyclerView: the slop is not scrolled.
    assert_eq!(flickable.content_y.get(), 10.0 - TOUCH_SLOP);
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        100.0,
        250.0,
    );
    assert_eq!(flickable.content_y.get(), 50.0 - TOUCH_SLOP);
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        100.0,
        270.0,
    );
    assert_eq!(flickable.content_y.get(), 30.0 - TOUCH_SLOP);
    assert_eq!(flickable.content_item.y.get(), -(30.0 - TOUCH_SLOP));
    // Horizontal movement does nothing on a vertical flickable.
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        150.0,
        270.0,
    );
    assert_eq!(flickable.content_x.get(), 0.0);
    // Resting before the release: no fling.
    h.send_after(
        100,
        MotionAction::Up,
        DeviceClass::TouchScreen,
        150.0,
        270.0,
    );
    assert!(!flickable.moving.get());
    assert_eq!(log.take(), ["movement started", "movement ended"]);
}

#[test]
fn a_fling_ends_at_the_spline_distance_of_the_release_velocity() {
    let (mut h, flickable) = setup(20000.0);
    let log = movement_log(&flickable);
    // The finger moves up at 1000 px/s (10 px every 10 ms).
    let mut y = 300.0;
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 100.0, y);
    for _ in 0..8 {
        y -= 10.0;
        h.send_after(10, MotionAction::Move, DeviceClass::TouchScreen, 100.0, y);
    }
    let released_at = flickable.content_y.get();
    assert_eq!(released_at, 80.0 - TOUCH_SLOP);
    h.send_after(5, MotionAction::Up, DeviceClass::TouchScreen, 100.0, y);
    assert!(flickable.flicking.get());
    h.frames(6000);
    assert!(!flickable.flicking.get());
    assert!(!flickable.moving.get());
    let expected = f64::from(released_at) + spline_distance(1000.0, 1.0);
    let actual = f64::from(flickable.content_y.get());
    assert!(
        (actual - expected).abs() < 0.05,
        "fling ended at {actual}, the spline gives {expected}"
    );
    assert_eq!(
        log.take(),
        [
            "movement started",
            "flick started",
            "flick ended",
            "movement ended"
        ]
    );
}

#[test]
fn a_fling_stops_at_the_bounds() {
    let (mut h, flickable) = setup(500.0);
    let mut y = 300.0;
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 100.0, y);
    for _ in 0..8 {
        y -= 10.0;
        h.send_after(10, MotionAction::Move, DeviceClass::TouchScreen, 100.0, y);
    }
    h.send_after(5, MotionAction::Up, DeviceClass::TouchScreen, 100.0, y);
    // max = 500 − 400 = 100, far below the spline distance.
    assert!(spline_distance(1000.0, 1.0) > 100.0);
    let mut highest = 0.0f32;
    let end = h.time + 3000;
    while h.time < end {
        h.frames(16);
        highest = highest.max(flickable.content_y.get());
    }
    assert_eq!(flickable.content_y.get(), 100.0);
    assert!(highest <= 100.0, "StopAtBounds never passes the edge");
    assert!(flickable.at_y_end.get());
    assert!(!flickable.at_y_beginning.get());
}

#[test]
fn drag_over_bounds_moves_half_past_the_edge_and_springs_back() {
    let (mut h, flickable) = setup(2000.0);
    flickable
        .bounds_behavior
        .set(BoundsBehavior::DragOverBounds);
    let log = movement_log(&flickable);
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 100.0, 100.0);
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        100.0,
        110.0,
    );
    assert_eq!(flickable.content_y.get(), -(10.0 - TOUCH_SLOP) / 2.0);
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        100.0,
        150.0,
    );
    assert_eq!(flickable.content_y.get(), -(50.0 - TOUCH_SLOP) / 2.0);
    // Back inside, the movement is 1:1 again: the unresisted position
    // −(50 − slop) moves by 100.
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        100.0,
        50.0,
    );
    assert_eq!(flickable.content_y.get(), 100.0 - (50.0 - TOUCH_SLOP));
    // Out again, then release at rest: spring back to the edge.
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        100.0,
        170.0,
    );
    let over = flickable.content_y.get();
    assert!(over < 0.0);
    h.send_after(
        100,
        MotionAction::Up,
        DeviceClass::TouchScreen,
        100.0,
        170.0,
    );
    assert!(flickable.moving.get(), "springing back");
    h.frames(2000);
    assert!(flickable.content_y.get().abs() < 1e-3);
    assert!(!flickable.moving.get());
    assert_eq!(log.take(), ["movement started", "movement ended"]);
}

#[test]
fn stop_at_bounds_clamps_a_drag() {
    let (mut h, flickable) = setup(2000.0);
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 100.0, 100.0);
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        100.0,
        200.0,
    );
    assert_eq!(flickable.content_y.get(), 0.0);
    h.send_after(
        100,
        MotionAction::Up,
        DeviceClass::TouchScreen,
        100.0,
        200.0,
    );
}

#[test]
fn a_wheel_notch_scrolls_64_dp_smoothly() {
    let (mut h, flickable) = setup(2000.0);
    h.scroll(
        DeviceClass::Mouse,
        Point::new(100.0, 100.0),
        ScrollSource::Wheel,
        Point::new(0.0, 15.0),
        (0, 120),
        false,
    );
    assert!(flickable.moving.get());
    h.frames(400);
    assert_eq!(flickable.content_y.get(), 64.0);
    assert!(!flickable.moving.get());
    // Two notches quickly: the second adds to the first's end.
    h.scroll(
        DeviceClass::Mouse,
        Point::new(100.0, 100.0),
        ScrollSource::Wheel,
        Point::new(0.0, 15.0),
        (0, 120),
        false,
    );
    h.frames(32);
    h.scroll(
        DeviceClass::Mouse,
        Point::new(100.0, 100.0),
        ScrollSource::Wheel,
        Point::new(0.0, 15.0),
        (0, 120),
        false,
    );
    h.frames(400);
    assert_eq!(flickable.content_y.get(), 64.0 * 3.0);
    // Up at the top bubbles (not taken).
    flickable.content_y.set(0.0);
    let parent_log = Counter::default();
    let wheel = crate::handlers::WheelHandler::new(&h.root());
    let l = parent_log.clone();
    wheel.wheel.connect(move |_| l.push("parent")).detach();
    h.scroll(
        DeviceClass::Mouse,
        Point::new(100.0, 100.0),
        ScrollSource::Wheel,
        Point::new(0.0, -15.0),
        (0, -120),
        false,
    );
    assert_eq!(parent_log.take(), ["parent"]);
}

#[test]
fn a_wheel_notch_scales_with_dp() {
    let (mut h, flickable) = setup(2000.0);
    h.window.dp().set(2.0);
    h.scroll(
        DeviceClass::Mouse,
        Point::new(100.0, 100.0),
        ScrollSource::Wheel,
        Point::new(0.0, 15.0),
        (0, 120),
        false,
    );
    h.frames(400);
    assert_eq!(flickable.content_y.get(), 128.0);
}

#[test]
fn touchpad_pixels_scroll_one_to_one() {
    let (mut h, flickable) = setup(2000.0);
    let log = movement_log(&flickable);
    h.scroll(
        DeviceClass::TouchPad,
        Point::new(100.0, 100.0),
        ScrollSource::Finger,
        Point::new(0.0, 7.5),
        (0, 0),
        false,
    );
    assert_eq!(flickable.content_y.get(), 7.5);
    h.time += 10;
    h.scroll(
        DeviceClass::TouchPad,
        Point::new(100.0, 100.0),
        ScrollSource::Finger,
        Point::new(0.0, -2.5),
        (0, 0),
        false,
    );
    assert_eq!(flickable.content_y.get(), 5.0);
    assert!(flickable.moving.get());
    // Fingers lifted after a rest: no fling.
    h.time += 100;
    h.scroll(
        DeviceClass::TouchPad,
        Point::new(100.0, 100.0),
        ScrollSource::Finger,
        Point::ZERO,
        (0, 0),
        true,
    );
    assert!(!flickable.moving.get());
    assert_eq!(log.take(), ["movement started", "movement ended"]);
}

#[test]
fn a_touchpad_stop_flings_with_the_last_deltas_velocity() {
    let (mut h, flickable) = setup(20000.0);
    // 10 px every 10 ms: 1000 px/s.
    for _ in 0..8 {
        h.time += 10;
        h.scroll(
            DeviceClass::TouchPad,
            Point::new(100.0, 100.0),
            ScrollSource::Finger,
            Point::new(0.0, 10.0),
            (0, 0),
            false,
        );
    }
    assert_eq!(flickable.content_y.get(), 80.0);
    h.time += 5;
    h.scroll(
        DeviceClass::TouchPad,
        Point::new(100.0, 100.0),
        ScrollSource::Finger,
        Point::ZERO,
        (0, 0),
        true,
    );
    assert!(flickable.flicking.get());
    h.frames(6000);
    let expected = 80.0 + spline_distance(1000.0, 1.0);
    let actual = f64::from(flickable.content_y.get());
    assert!((actual - expected).abs() < 0.05, "{actual} vs {expected}");
}

#[test]
fn a_press_during_a_fling_catches_it_and_does_not_reach_the_children() {
    let (mut h, flickable) = setup(20000.0);
    let button = child(&flickable.content_item, 0.0, 0.0, 200.0, 20000.0);
    let tap = TapHandler::new(&button);
    let log = Counter::default();
    let l = log.clone();
    tap.tapped.connect(move |_| l.push("tap")).detach();
    flickable.flick(Point::new(0.0, -2000.0));
    h.frames(100);
    let position = flickable.content_y.get();
    assert!(position > 0.0, "the content moves towards the end");
    assert!(flickable.flicking.get());
    h.tap(DeviceClass::TouchScreen, 100.0, 100.0, 20);
    assert!(!flickable.flicking.get());
    assert!(log.take().is_empty(), "the catching press is no tap");
    let caught = flickable.content_y.get();
    h.frames(200);
    assert_eq!(flickable.content_y.get(), caught);
    // At rest, a tap reaches the child.
    h.time += 500;
    h.tap(DeviceClass::TouchScreen, 100.0, 100.0, 20);
    assert_eq!(log.take(), ["tap"]);
}

/// QtQuick's `Flickable` drags with the mouse (and every other device) by
/// default; `drag_devices` narrows it.
#[test]
fn every_device_drags_by_default_and_drag_devices_narrows_it() {
    let (mut h, flickable) = setup(2000.0);
    assert_eq!(flickable.drag_devices.get(), hypertk_input::DeviceSet::ALL);
    h.send(MotionAction::Down, DeviceClass::Mouse, 100.0, 300.0);
    h.send_after(10, MotionAction::Move, DeviceClass::Mouse, 100.0, 200.0);
    assert_eq!(flickable.content_y.get(), 100.0 - TOUCH_SLOP);
    h.send_after(100, MotionAction::Up, DeviceClass::Mouse, 100.0, 200.0);
    h.frames(2000);
    flickable.cancel_flick();
    flickable.content_y.set(0.0);
    h.time += 100;
    for device in [DeviceClass::Stylus, DeviceClass::TouchPad] {
        h.send(MotionAction::Down, device, 100.0, 300.0);
        h.send_after(10, MotionAction::Move, device, 100.0, 200.0);
        assert_eq!(flickable.content_y.get(), 100.0 - TOUCH_SLOP, "{device:?}");
        h.send_after(100, MotionAction::Up, device, 100.0, 200.0);
        h.frames(2000);
        flickable.cancel_flick();
        flickable.content_y.set(0.0);
        h.time += 100;
    }
    flickable.drag_devices.set(hypertk_input::DeviceSet::TOUCH);
    h.send(MotionAction::Down, DeviceClass::Mouse, 100.0, 300.0);
    h.send_after(10, MotionAction::Move, DeviceClass::Mouse, 100.0, 200.0);
    h.send_after(10, MotionAction::Up, DeviceClass::Mouse, 100.0, 200.0);
    assert_eq!(flickable.content_y.get(), 0.0);
}

#[test]
fn scroll_to_and_cancel_flick() {
    let (mut h, flickable) = setup(2000.0);
    flickable.scroll_to(Point::new(0.0, 5000.0));
    h.frames(400);
    assert_eq!(flickable.content_y.get(), 1600.0, "clamped to the bounds");
    flickable.flick(Point::new(0.0, 3000.0));
    h.frames(50);
    flickable.cancel_flick();
    let stopped = flickable.content_y.get();
    assert!(stopped < 1600.0);
    h.frames(200);
    assert_eq!(flickable.content_y.get(), stopped);
    assert!(!flickable.moving.get());
}

#[test]
fn a_non_interactive_flickable_ignores_input() {
    let (mut h, flickable) = setup(2000.0);
    flickable.interactive.set(false);
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 100.0, 300.0);
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        100.0,
        200.0,
    );
    h.send_after(10, MotionAction::Up, DeviceClass::TouchScreen, 100.0, 200.0);
    h.scroll(
        DeviceClass::Mouse,
        Point::new(100.0, 100.0),
        ScrollSource::Wheel,
        Point::new(0.0, 15.0),
        (0, 120),
        false,
    );
    h.frames(400);
    assert_eq!(flickable.content_y.get(), 0.0);
}

#[test]
fn shrinking_content_clamps_a_resting_position() {
    let (h, flickable) = setup(2000.0);
    flickable.content_y.set(1500.0);
    flickable.content_height.set(1000.0);
    h.frame();
    assert_eq!(flickable.content_y.get(), 600.0);
}

#[test]
fn overshoot_bounds_lets_a_fling_pass_the_edge_by_the_overfling_distance() {
    let (mut h, flickable) = setup(500.0);
    flickable
        .bounds_behavior
        .set(BoundsBehavior::OvershootBounds);
    // max = 100; the fling would go much further.
    flickable.flick(Point::new(0.0, -3000.0));
    let mut highest = 0.0f32;
    let end = h.time + 4000;
    while h.time < end {
        h.frames(16);
        highest = highest.max(flickable.content_y.get());
    }
    assert!(highest > 100.0, "it overshoots");
    assert!(
        highest <= 100.0 + OVERFLING_DISTANCE + 1e-3,
        "at most the overfling distance (6 dp): {highest}"
    );
    assert!(
        (flickable.content_y.get() - 100.0).abs() < 1e-3,
        "back at the edge"
    );
    assert!(!flickable.moving.get());
}

#[test]
fn return_to_bounds_springs_back_from_outside() {
    let (mut h, flickable) = setup(2000.0);
    flickable.content_y.set(-40.0);
    flickable.return_to_bounds();
    h.frames(2000);
    assert!(flickable.content_y.get().abs() < 1e-3);
}

/// Item documentation ("Ownership and destruction"): destroying an item
/// clears its pointer handlers. A flickable's data is its own handler and
/// holds its item, so a destroyed flickable that kept its handlers was
/// never freed.
#[test]
fn a_destroyed_flickable_is_freed() {
    let (h, flickable) = setup(2000.0);
    let weak_data = Rc::downgrade(&flickable.0);
    let weak_item = flickable.item.downgrade();
    flickable.item.destroy();
    drop(flickable);
    h.frame();
    assert!(weak_item.upgrade().is_none(), "item leaked");
    assert!(weak_data.upgrade().is_none(), "data leaked");
}

#[test]
fn the_bottom_margin_extends_the_scroll_range() {
    // QML Flickable.bottomMargin: the largest contentY is contentHeight + bottomMargin − height (the QML shell's
    // all apps list ends dp(16) below its last row).
    let (mut h, flickable) = setup(500.0);
    flickable.bottom_margin.set(16.0);
    h.frame();
    flickable.scroll_to(Point::new(0.0, 5000.0));
    h.frames(400);
    assert_eq!(flickable.content_y.get(), 116.0);
    assert!(flickable.at_y_end.get());
    // A wheel notch from there stays at the extended end.
    h.scroll(
        DeviceClass::Mouse,
        Point::new(100.0, 100.0),
        ScrollSource::Wheel,
        Point::new(0.0, 15.0),
        (0, 120),
        false,
    );
    h.frames(400);
    assert_eq!(flickable.content_y.get(), 116.0);
    // The margin alone makes content that fits scrollable.
    let (mut h, flickable) = setup(390.0);
    flickable.bottom_margin.set(16.0);
    h.frame();
    flickable.scroll_to(Point::new(0.0, 100.0));
    h.frames(400);
    assert_eq!(flickable.content_y.get(), 6.0);
}

#[test]
fn the_right_margin_extends_the_horizontal_range() {
    let (mut h, flickable) = setup(400.0);
    flickable.content_width.set(300.0);
    flickable.right_margin.set(20.0);
    flickable
        .flickable_direction
        .set(FlickableDirection::Horizontal);
    h.frame();
    flickable.scroll_to(Point::new(1000.0, 0.0));
    h.frames(400);
    assert_eq!(flickable.content_x.get(), 120.0);
    assert!(flickable.at_x_end.get());
}
