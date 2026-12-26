//! HyperTK, no upstream counterpart: tests of `crate::handlers`.
//!
//! Expected values: Android's `ViewConfiguration.java` (TOUCH_SLOP 8 dp,
//! DOUBLE_TAP_TIMEOUT 300 ms, DOUBLE_TAP_MIN_TIME 40 ms,
//! DEFAULT_LONG_PRESS_TIMEOUT 400 ms, DOUBLE_TAP_SLOP 100 dp) at 1 px per
//! dp; QML's documented handler semantics; the Wayland axis conventions
//! (`wl_pointer.axis_value120`: 120 per notch, positive down/right).

use hypertk_core::geom::Point;
use hypertk_input::{Button, CursorShape, DeviceClass, DeviceSet, MotionAction, ScrollSource};

use super::*;
use crate::dispatch::testing::{Counter, Harness, child};

const TOUCH_SLOP: f32 = 8.0;
const DOUBLE_TAP_TIMEOUT: u64 = 300;
const DOUBLE_TAP_MIN_TIME: u64 = 40;
const LONG_PRESS_TIMEOUT: u64 = 400;

fn record_taps(tap: &TapHandler, log: &Counter) {
    let l = log.clone();
    tap.tapped
        .connect(move |t| l.push(format!("tap {}", t.count)))
        .detach();
    let l = log.clone();
    tap.double_tapped
        .connect(move |_| l.push("double"))
        .detach();
    let l = log.clone();
    tap.long_pressed.connect(move |_| l.push("long")).detach();
    let l = log.clone();
    tap.canceled.connect(move |_| l.push("canceled")).detach();
}

fn tap_setup() -> (Harness, Item, TapHandler, Counter) {
    let h = Harness::new(200.0, 200.0);
    let item = child(&h.root(), 0.0, 0.0, 100.0, 100.0);
    let tap = TapHandler::new(&item);
    let log = Counter::default();
    record_taps(&tap, &log);
    (h, item, tap, log)
}

#[test]
fn a_press_and_release_is_a_tap_at_the_release_point_in_item_coordinates() {
    let mut h = Harness::new(200.0, 200.0);
    let item = child(&h.root(), 40.0, 30.0, 100.0, 100.0);
    let tap = TapHandler::new(&item);
    let taps = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let t = taps.clone();
    tap.tapped
        .connect(move |e| t.borrow_mut().push(*e))
        .detach();
    h.tap(DeviceClass::TouchScreen, 50.0, 60.0, 50);
    let taps = taps.borrow();
    assert_eq!(taps.len(), 1);
    assert_eq!(taps[0].position, Point::new(10.0, 30.0));
    assert_eq!(taps[0].count, 1);
    assert_eq!(taps[0].button, Button::Primary);
    assert_eq!(taps[0].device, DeviceClass::TouchScreen);
}

#[test]
fn a_second_tap_within_the_double_tap_timeout_counts_two() {
    let (mut h, _item, _tap, log) = tap_setup();
    h.tap(DeviceClass::TouchScreen, 50.0, 50.0, 30);
    h.time += DOUBLE_TAP_TIMEOUT;
    h.tap(DeviceClass::TouchScreen, 52.0, 50.0, 30);
    assert_eq!(log.take(), ["tap 1", "tap 2", "double"]);
}

#[test]
fn a_second_tap_after_the_double_tap_timeout_is_a_new_single_tap() {
    let (mut h, _item, _tap, log) = tap_setup();
    h.tap(DeviceClass::TouchScreen, 50.0, 50.0, 30);
    h.time += DOUBLE_TAP_TIMEOUT + 1;
    h.tap(DeviceClass::TouchScreen, 50.0, 50.0, 30);
    assert_eq!(log.take(), ["tap 1", "tap 1"]);
}

#[test]
fn a_second_tap_sooner_than_the_double_tap_min_time_is_a_new_single_tap() {
    let (mut h, _item, _tap, log) = tap_setup();
    h.tap(DeviceClass::TouchScreen, 50.0, 50.0, 30);
    h.time += DOUBLE_TAP_MIN_TIME - 1;
    h.tap(DeviceClass::TouchScreen, 50.0, 50.0, 30);
    assert_eq!(log.take(), ["tap 1", "tap 1"]);
    h.time += DOUBLE_TAP_MIN_TIME;
    h.tap(DeviceClass::TouchScreen, 50.0, 50.0, 30);
    assert_eq!(log.take(), ["tap 2", "double"]);
}

#[test]
fn a_long_press_emits_long_pressed_at_the_timeout_and_no_tap() {
    let (mut h, _item, tap, log) = tap_setup();
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 50.0, 50.0);
    h.wait(LONG_PRESS_TIMEOUT - 1);
    assert!(log.take().is_empty());
    h.wait(1);
    assert_eq!(log.take(), ["long"]);
    assert!(tap.pressed.get(), "pressed until the release");
    h.send_after(100, MotionAction::Up, DeviceClass::TouchScreen, 50.0, 50.0);
    assert!(log.take().is_empty());
    assert!(!tap.pressed.get());
}

#[test]
fn the_long_press_threshold_can_be_changed() {
    let (mut h, _item, tap, log) = tap_setup();
    tap.long_press_threshold
        .set(Some(std::time::Duration::from_millis(1000)));
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 50.0, 50.0);
    h.wait(LONG_PRESS_TIMEOUT);
    assert!(log.take().is_empty());
    h.wait(600);
    assert_eq!(log.take(), ["long"]);
}

#[test]
fn pressed_lasts_from_the_press_to_the_release_or_the_cancel() {
    let (mut h, _item, tap, log) = tap_setup();
    assert!(!tap.pressed.get());
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 50.0, 50.0);
    assert!(tap.pressed.get());
    assert_eq!(tap.point.get(), Point::new(50.0, 50.0));
    h.send_after(20, MotionAction::Up, DeviceClass::TouchScreen, 50.0, 50.0);
    assert!(!tap.pressed.get());
    assert_eq!(log.take(), ["tap 1"]);

    h.time += 500;
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 50.0, 50.0);
    assert!(tap.pressed.get());
    h.send_after(
        20,
        MotionAction::Cancel,
        DeviceClass::TouchScreen,
        50.0,
        50.0,
    );
    assert!(!tap.pressed.get());
    assert_eq!(log.take(), ["canceled"]);
}

#[test]
fn drag_threshold_policy_cancels_past_the_slop() {
    let (mut h, _item, tap, log) = tap_setup();
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 50.0, 50.0);
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        50.0 + TOUCH_SLOP,
        50.0,
    );
    assert!(tap.pressed.get());
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        50.0 + TOUCH_SLOP + 1.0,
        50.0,
    );
    assert!(!tap.pressed.get());
    h.send_after(10, MotionAction::Up, DeviceClass::TouchScreen, 50.0, 50.0);
    assert_eq!(log.take(), ["canceled"]);
}

#[test]
fn within_bounds_policy_keeps_the_press_inside_and_cancels_outside() {
    let (mut h, _item, tap, log) = tap_setup();
    tap.gesture_policy.set(GesturePolicy::WithinBounds);
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 50.0, 50.0);
    h.send_after(10, MotionAction::Move, DeviceClass::TouchScreen, 90.0, 90.0);
    assert!(tap.pressed.get(), "far past the slop but inside");
    h.send_after(10, MotionAction::Up, DeviceClass::TouchScreen, 90.0, 90.0);
    assert_eq!(log.take(), ["tap 1"]);

    h.time += 500;
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 50.0, 50.0);
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        150.0,
        50.0,
    );
    assert!(!tap.pressed.get());
    h.send_after(10, MotionAction::Move, DeviceClass::TouchScreen, 50.0, 50.0);
    h.send_after(10, MotionAction::Up, DeviceClass::TouchScreen, 50.0, 50.0);
    assert_eq!(log.take(), ["canceled"]);
}

#[test]
fn release_within_bounds_policy_taps_when_released_inside_however_far_it_moved() {
    let (mut h, _item, tap, log) = tap_setup();
    tap.gesture_policy.set(GesturePolicy::ReleaseWithinBounds);
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 50.0, 50.0);
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        180.0,
        50.0,
    );
    assert!(tap.pressed.get(), "outside, still pressed");
    h.send_after(10, MotionAction::Move, DeviceClass::TouchScreen, 20.0, 20.0);
    h.send_after(10, MotionAction::Up, DeviceClass::TouchScreen, 20.0, 20.0);
    assert_eq!(log.take(), ["tap 1"]);

    h.time += 500;
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 50.0, 50.0);
    h.send_after(10, MotionAction::Up, DeviceClass::TouchScreen, 150.0, 50.0);
    assert!(log.take().is_empty(), "released outside");
}

#[test]
fn a_tap_handler_ignores_devices_and_buttons_it_does_not_accept() {
    let (mut h, _item, tap, log) = tap_setup();
    tap.accepted_devices.set(DeviceSet::of(DeviceClass::Mouse));
    h.tap(DeviceClass::TouchScreen, 50.0, 50.0, 20);
    assert!(log.take().is_empty());
    h.time += 500;
    h.tap(DeviceClass::Mouse, 50.0, 50.0, 20);
    assert_eq!(log.take(), ["tap 1"]);
    h.time += 500;
    h.send_button(MotionAction::Down, Button::Secondary, 50.0, 50.0);
    h.time += 20;
    h.send_button(MotionAction::Up, Button::Secondary, 50.0, 50.0);
    assert!(log.take().is_empty(), "secondary not accepted");
}

#[test]
fn a_drag_starts_past_the_touch_slop_for_touch_and_moves_the_target_by_the_active_translation() {
    let mut h = Harness::new(400.0, 400.0);
    let item = child(&h.root(), 10.0, 20.0, 50.0, 50.0);
    let drag = DragHandler::new(&item);
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 30.0, 40.0);
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        30.0 + TOUCH_SLOP,
        40.0,
    );
    assert!(!drag.active.get());
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        30.0 + TOUCH_SLOP + 2.0,
        40.0,
    );
    assert!(drag.active.get());
    // QML: activeTranslation starts at 0 when the drag becomes active.
    assert_eq!(drag.active_translation.get(), Point::ZERO);
    assert_eq!(drag.translation.get(), Point::new(TOUCH_SLOP + 2.0, 0.0));
    assert_eq!(item.x.get(), 10.0);
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        30.0 + TOUCH_SLOP + 32.0,
        55.0,
    );
    assert_eq!(drag.active_translation.get(), Point::new(30.0, 15.0));
    assert_eq!(drag.translation.get(), Point::new(TOUCH_SLOP + 32.0, 15.0));
    assert_eq!((item.x.get(), item.y.get()), (40.0, 35.0));
    h.send_after(
        10,
        MotionAction::Up,
        DeviceClass::TouchScreen,
        30.0 + TOUCH_SLOP + 32.0,
        55.0,
    );
    assert!(!drag.active.get());
}

#[test]
fn a_drag_threshold_per_device_and_an_explicit_one() {
    let mut h = Harness::new(400.0, 400.0);
    let item = child(&h.root(), 0.0, 0.0, 100.0, 100.0);
    let drag = DragHandler::new(&item);
    // The mouse uses the pointer slop, which equals the touch slop.
    h.send(MotionAction::Down, DeviceClass::Mouse, 50.0, 50.0);
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::Mouse,
        50.0,
        50.0 + TOUCH_SLOP,
    );
    assert!(!drag.active.get());
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::Mouse,
        50.0,
        50.0 + TOUCH_SLOP + 0.5,
    );
    assert!(drag.active.get());
    h.send_after(10, MotionAction::Up, DeviceClass::Mouse, 50.0, 60.0);

    drag.drag_threshold.set(Some(30.0));
    h.time += 100;
    let (x, y) = (item.x.get() + 50.0, item.y.get() + 50.0);
    h.send(MotionAction::Down, DeviceClass::TouchScreen, x, y);
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        x + 30.0,
        y,
    );
    assert!(!drag.active.get());
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        x + 31.0,
        y,
    );
    assert!(drag.active.get());
}

#[test]
fn drag_axes_limit_the_target() {
    let mut h = Harness::new(400.0, 400.0);
    let item = child(&h.root(), 100.0, 100.0, 50.0, 50.0);
    let drag = DragHandler::new(&item);
    drag.y_axis.set(DragAxisConfig {
        enabled: false,
        ..DragAxisConfig::default()
    });
    drag.x_axis.set(DragAxisConfig {
        enabled: true,
        minimum: 50.0,
        maximum: 120.0,
    });
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 120.0, 120.0);
    // Vertical movement alone does not start a horizontal-only drag.
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        120.0,
        180.0,
    );
    assert!(!drag.active.get());
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        130.0,
        180.0,
    );
    assert!(drag.active.get());
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        200.0,
        250.0,
    );
    assert_eq!(item.x.get(), 120.0, "clamped to the maximum");
    assert_eq!(item.y.get(), 100.0, "y axis disabled");
    h.send_after(10, MotionAction::Move, DeviceClass::TouchScreen, 0.0, 250.0);
    assert_eq!(item.x.get(), 50.0, "clamped to the minimum");
    h.send_after(10, MotionAction::Up, DeviceClass::TouchScreen, 0.0, 250.0);
}

#[test]
fn a_drag_without_target_moves_nothing() {
    let mut h = Harness::new(400.0, 400.0);
    let item = child(&h.root(), 0.0, 0.0, 100.0, 100.0);
    let drag = DragHandler::new(&item);
    drag.target.set(None);
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 50.0, 50.0);
    h.send_after(10, MotionAction::Move, DeviceClass::TouchScreen, 70.0, 50.0);
    h.send_after(10, MotionAction::Move, DeviceClass::TouchScreen, 90.0, 50.0);
    assert!(drag.active.get());
    assert_eq!(drag.active_translation.get(), Point::new(20.0, 0.0));
    assert_eq!(item.x.get(), 0.0);
    h.send_after(10, MotionAction::Up, DeviceClass::TouchScreen, 90.0, 50.0);
}

#[test]
fn a_drag_cancels_a_tap_handler_of_the_same_item() {
    let mut h = Harness::new(400.0, 400.0);
    let item = child(&h.root(), 0.0, 0.0, 100.0, 100.0);
    let tap = TapHandler::new(&item);
    tap.gesture_policy.set(GesturePolicy::WithinBounds);
    let drag = DragHandler::new(&item);
    let log = Counter::default();
    record_taps(&tap, &log);
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 50.0, 50.0);
    h.send_after(10, MotionAction::Move, DeviceClass::TouchScreen, 70.0, 50.0);
    assert!(drag.active.get());
    assert_eq!(log.take(), ["canceled"]);
    h.send_after(10, MotionAction::Up, DeviceClass::TouchScreen, 70.0, 50.0);
    assert!(log.take().is_empty());
}

#[test]
fn hover_follows_the_pointer_and_blocking_hides_items_below() {
    let mut h = Harness::new(200.0, 200.0);
    let root = h.root();
    let below = child(&root, 0.0, 0.0, 200.0, 200.0);
    let above = child(&root, 50.0, 50.0, 100.0, 100.0);
    let inner = child(&above, 10.0, 10.0, 20.0, 20.0);
    let below_hover = HoverHandler::new(&below);
    let above_hover = HoverHandler::new(&above);
    let inner_hover = HoverHandler::new(&inner);

    h.send(MotionAction::HoverEnter, DeviceClass::Mouse, 10.0, 10.0);
    assert!(below_hover.hovered.get());
    assert!(!above_hover.hovered.get());
    h.send_after(
        10,
        MotionAction::HoverMove,
        DeviceClass::Mouse,
        100.0,
        100.0,
    );
    assert!(below_hover.hovered.get(), "not blocking: both hovered");
    assert!(above_hover.hovered.get());
    assert_eq!(above_hover.point.get(), Point::new(50.0, 50.0));

    above_hover.blocking.set(true);
    h.send_after(
        10,
        MotionAction::HoverMove,
        DeviceClass::Mouse,
        101.0,
        100.0,
    );
    assert!(!below_hover.hovered.get(), "blocked by the item above");
    assert!(above_hover.hovered.get());
    // A child of the blocker is above it and is not blocked.
    h.send_after(10, MotionAction::HoverMove, DeviceClass::Mouse, 65.0, 65.0);
    assert!(inner_hover.hovered.get());
    assert!(above_hover.hovered.get(), "an ancestor is not blocked");

    h.send_after(10, MotionAction::HoverExit, DeviceClass::Mouse, 65.0, 65.0);
    assert!(!inner_hover.hovered.get());
    assert!(!above_hover.hovered.get());
    assert!(!below_hover.hovered.get());

    // Touch never hovers.
    h.send_after(
        10,
        MotionAction::Down,
        DeviceClass::TouchScreen,
        100.0,
        100.0,
    );
    assert!(!above_hover.hovered.get());
    h.send_after(10, MotionAction::Up, DeviceClass::TouchScreen, 100.0, 100.0);

    // Hidden items are not hovered.
    h.send_after(
        10,
        MotionAction::HoverEnter,
        DeviceClass::Mouse,
        100.0,
        100.0,
    );
    assert!(above_hover.hovered.get());
    above.visible.set(false);
    assert!(!above_hover.hovered.get());
}

#[test]
fn the_cursor_is_the_topmost_hovered_handlers_shape() {
    let mut h = Harness::new(200.0, 200.0);
    let root = h.root();
    let below = child(&root, 0.0, 0.0, 200.0, 200.0);
    let above = child(&root, 50.0, 50.0, 100.0, 100.0);
    let below_hover = HoverHandler::new(&below);
    below_hover.cursor_shape.set(Some(CursorShape::Pointer));
    let above_hover = HoverHandler::new(&above);

    h.send(MotionAction::HoverEnter, DeviceClass::Mouse, 10.0, 10.0);
    assert_eq!(h.window.input().last_cursor(), Some(CursorShape::Pointer));
    // The item above has no opinion: the one below still decides.
    h.send_after(
        10,
        MotionAction::HoverMove,
        DeviceClass::Mouse,
        100.0,
        100.0,
    );
    assert_eq!(h.window.input().last_cursor(), Some(CursorShape::Pointer));
    above_hover.cursor_shape.set(Some(CursorShape::Text));
    h.send_after(
        10,
        MotionAction::HoverMove,
        DeviceClass::Mouse,
        101.0,
        100.0,
    );
    assert_eq!(h.window.input().last_cursor(), Some(CursorShape::Text));
    below_hover.cursor_shape.set(None);
    h.send_after(10, MotionAction::HoverMove, DeviceClass::Mouse, 10.0, 10.0);
    assert_eq!(h.window.input().last_cursor(), Some(CursorShape::Default));
}

#[test]
fn wheel_notches_give_120_per_notch_and_touchpads_pixels() {
    let mut h = Harness::new(200.0, 200.0);
    let item = child(&h.root(), 0.0, 0.0, 200.0, 200.0);
    let wheel = WheelHandler::new(&item);
    let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let e = events.clone();
    wheel
        .wheel
        .connect(move |w| e.borrow_mut().push(*w))
        .detach();

    // One notch down (Wayland: positive value120 is down) is QML's
    // angleDelta.y = −120 (positive is away from the user).
    h.scroll(
        DeviceClass::Mouse,
        Point::new(20.0, 30.0),
        ScrollSource::Wheel,
        Point::new(0.0, 15.0),
        (0, 120),
        false,
    );
    // Two notches up.
    h.scroll(
        DeviceClass::Mouse,
        Point::new(20.0, 30.0),
        ScrollSource::Wheel,
        Point::new(0.0, -30.0),
        (0, -240),
        false,
    );
    // A touchpad: pixels only.
    h.scroll(
        DeviceClass::TouchPad,
        Point::new(20.0, 30.0),
        ScrollSource::Finger,
        Point::new(3.5, 7.25),
        (0, 0),
        false,
    );
    h.scroll(
        DeviceClass::TouchPad,
        Point::new(20.0, 30.0),
        ScrollSource::Finger,
        Point::ZERO,
        (0, 0),
        true,
    );
    let events = events.borrow();
    assert_eq!(events.len(), 4);
    assert_eq!(events[0].angle_delta, (0, -120));
    assert_eq!(events[0].device, DeviceClass::Mouse);
    assert_eq!(events[0].position, Point::new(20.0, 30.0));
    assert_eq!(events[1].angle_delta, (0, 240));
    assert_eq!(events[2].angle_delta, (0, 0));
    assert_eq!(events[2].pixel_delta, Point::new(3.5, -7.25));
    assert_eq!(events[2].device, DeviceClass::TouchPad);
    assert!(!events[2].stop);
    assert!(events[3].stop, "the end of the sequence (axis_stop)");
    assert_eq!(events[3].pixel_delta, Point::ZERO);
}

#[test]
fn a_point_handler_reports_press_move_and_release() {
    let mut h = Harness::new(200.0, 200.0);
    let item = child(&h.root(), 20.0, 20.0, 100.0, 100.0);
    let point = PointHandler::new(&item);
    let log = Counter::default();
    for (signal, name) in [
        (&point.pressed, "pressed"),
        (&point.moved, "moved"),
        (&point.released, "released"),
    ] {
        let l = log.clone();
        signal
            .connect(move |p| l.push(format!("{name} {} {}", p.position.x, p.position.y)))
            .detach();
    }
    h.send(MotionAction::Down, DeviceClass::Stylus, 30.0, 40.0);
    assert!(point.active.get());
    h.send_after(10, MotionAction::Move, DeviceClass::Stylus, 50.0, 60.0);
    // Passive: it follows outside the item too.
    h.send_after(10, MotionAction::Move, DeviceClass::Stylus, 150.0, 160.0);
    h.send_after(10, MotionAction::Up, DeviceClass::Stylus, 150.0, 160.0);
    assert!(!point.active.get());
    assert_eq!(
        log.take(),
        [
            "pressed 10 20",
            "moved 30 40",
            "moved 130 140",
            "released 130 140"
        ]
    );
    assert_eq!(
        point.point.get().map(|p| p.window_position),
        Some(Point::new(150.0, 160.0))
    );
}

#[test]
fn a_passive_point_handler_does_not_take_the_gesture_from_a_tap() {
    let mut h = Harness::new(200.0, 200.0);
    let item = child(&h.root(), 0.0, 0.0, 100.0, 100.0);
    let point = PointHandler::new(&item);
    let tap = TapHandler::new(&item);
    let log = Counter::default();
    record_taps(&tap, &log);
    h.tap(DeviceClass::TouchScreen, 50.0, 50.0, 20);
    assert_eq!(log.take(), ["tap 1"]);
    assert!(!point.active.get());
}

#[test]
fn a_long_press_handler_fires_at_the_threshold_and_cancels_on_movement() {
    let mut h = Harness::new(200.0, 200.0);
    let item = child(&h.root(), 0.0, 0.0, 100.0, 100.0);
    let long = LongPressHandler::new(&item);
    let log = Counter::default();
    let l = log.clone();
    long.long_pressed
        .connect(move |p| l.push(format!("long {} {}", p.x, p.y)))
        .detach();
    let l = log.clone();
    long.canceled.connect(move |_| l.push("canceled")).detach();

    h.send(MotionAction::Down, DeviceClass::TouchScreen, 40.0, 30.0);
    assert!(long.pressed.get());
    h.wait(LONG_PRESS_TIMEOUT);
    assert_eq!(log.take(), ["long 40 30"]);
    assert!(!long.pressed.get());
    h.send_after(10, MotionAction::Up, DeviceClass::TouchScreen, 40.0, 30.0);
    assert!(log.take().is_empty());

    h.time += 100;
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 40.0, 30.0);
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        40.0 + TOUCH_SLOP + 1.0,
        30.0,
    );
    assert_eq!(log.take(), ["canceled"]);
    h.wait(LONG_PRESS_TIMEOUT);
    assert!(log.take().is_empty());
    h.send_after(10, MotionAction::Up, DeviceClass::TouchScreen, 40.0, 30.0);

    h.time += 100;
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 40.0, 30.0);
    h.send_after(100, MotionAction::Up, DeviceClass::TouchScreen, 40.0, 30.0);
    assert_eq!(log.take(), ["canceled"], "released before the threshold");
}

#[test]
fn a_long_press_keeps_the_gesture_from_an_intercepting_ancestor() {
    let mut h = Harness::new(300.0, 300.0);
    let panel = child(&h.root(), 0.0, 0.0, 300.0, 300.0);
    let item = child(&panel, 0.0, 0.0, 100.0, 100.0);
    let drag = DragHandler::new(&panel);
    let long = LongPressHandler::new(&item);
    let log = Counter::default();
    let l = log.clone();
    long.long_pressed.connect(move |_| l.push("long")).detach();
    h.send(MotionAction::Down, DeviceClass::TouchScreen, 50.0, 50.0);
    h.wait(LONG_PRESS_TIMEOUT);
    assert_eq!(log.take(), ["long"]);
    h.send_after(
        10,
        MotionAction::Move,
        DeviceClass::TouchScreen,
        50.0,
        150.0,
    );
    assert!(!drag.active.get());
    assert_eq!(panel.y.get(), 0.0);
    h.send_after(10, MotionAction::Up, DeviceClass::TouchScreen, 50.0, 150.0);
}

#[test]
fn removing_a_handler_detaches_it() {
    let (mut h, item, tap, log) = tap_setup();
    assert_eq!(item.handlers().len(), 1);
    let handler: Rc<dyn Handler> = tap.0.clone();
    item.handlers().remove(&handler);
    assert!(item.handlers().is_empty());
    h.tap(DeviceClass::TouchScreen, 50.0, 50.0, 20);
    assert!(log.take().is_empty());
}
