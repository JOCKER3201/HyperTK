//! HyperTK, no upstream counterpart: `hypertk::testing` as a dependent
//! crate uses it (feature `testing`: `cargo test -p hypertk --features
//! testing --test testing_headless`). No Wayland, no GPU, no session.
//!
//! Expected values: QtQuick's documented `TapHandler`, `Flickable` and
//! `Keys` behaviour as the toolkit's contract (`docs/api/hypertk.md`) fixes
//! it; Android's `ViewConfiguration.java` touch slop (8 dp).
#![cfg(feature = "testing")]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use hypertk::input::{
    DeviceClass, InputEvent, KeyState, Keysym, MotionAction, Scroll, ScrollSource,
};
use hypertk::prelude::*;
use hypertk::testing::HeadlessWindow;

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

#[test]
fn an_item_tree_runs_frames_without_wayland() {
    let window = HeadlessWindow::new(Size::new(200.0, 100.0));
    let root = window.content_item();
    assert_eq!(root.width.get(), 200.0);
    assert!(window.window().mapped());
    assert!(window.window().active());
    let child = Item::new();
    child.width.bind({
        let root = root.clone();
        move || root.width.get() / 2.0
    });
    root.add_child(&child);
    assert!(window.frame_requested());
    let report = window.frame(ms(16));
    assert!(report.synced > 0);
    assert_eq!(child.width.get(), 100.0);
    assert!(!window.frame_requested());
    // `on_frame` handlers run with the frame's time.
    let times: Rc<RefCell<Vec<Duration>>> = Rc::default();
    {
        let times = times.clone();
        window
            .window()
            .on_frame(move |_, time| times.borrow_mut().push(time.target))
            .detach();
    }
    window.frames(ms(32), ms(64), ms(16));
    assert_eq!(*times.borrow(), [ms(32), ms(48), ms(64)]);
}

#[test]
fn synthetic_taps_reach_a_tap_handler() {
    let window = HeadlessWindow::new(Size::new(200.0, 100.0));
    let target = Item::new();
    target.width.set(100.0);
    target.height.set(100.0);
    window.content_item().add_child(&target);
    let tap = TapHandler::new(&target);
    let taps = Rc::new(Cell::new(0));
    {
        let taps = taps.clone();
        tap.tapped
            .connect(move |_| taps.set(taps.get() + 1))
            .detach();
    }
    window.frame(ms(1000));
    let inside = Point::new(50.0, 50.0);
    window.motion(
        MotionAction::Down,
        DeviceClass::TouchScreen,
        inside,
        ms(1000),
    );
    window.motion(MotionAction::Up, DeviceClass::TouchScreen, inside, ms(1050));
    assert_eq!(taps.get(), 1);
    // Outside the target: no tap.
    let outside = Point::new(150.0, 50.0);
    window.motion(MotionAction::Down, DeviceClass::Mouse, outside, ms(2000));
    window.motion(MotionAction::Up, DeviceClass::Mouse, outside, ms(2050));
    assert_eq!(taps.get(), 1);
    // Raw events reach `on_input` after the tree.
    let raw = Rc::new(Cell::new(0));
    {
        let raw = raw.clone();
        window
            .window()
            .on_input(move |_, event| {
                if matches!(event, InputEvent::Motion(_)) {
                    raw.set(raw.get() + 1);
                }
            })
            .detach();
    }
    window.motion(MotionAction::Down, DeviceClass::Mouse, inside, ms(3000));
    window.motion(MotionAction::Up, DeviceClass::Mouse, inside, ms(3050));
    assert_eq!(raw.get(), 2);
    assert_eq!(taps.get(), 2);
}

#[test]
fn a_mouse_drag_scrolls_a_flickable_and_the_wheel_too() {
    let window = HeadlessWindow::new(Size::new(200.0, 400.0));
    let flickable = Flickable::new();
    flickable.width.set(200.0);
    flickable.height.set(400.0);
    flickable.content_height.set(2000.0);
    window.content_item().add_child(&flickable.item);
    window.frame(ms(1000));
    let slop = 8.0;
    window.motion(
        MotionAction::Down,
        DeviceClass::Mouse,
        Point::new(100.0, 300.0),
        ms(1000),
    );
    window.motion(
        MotionAction::Move,
        DeviceClass::Mouse,
        Point::new(100.0, 200.0),
        ms(1010),
    );
    assert_eq!(flickable.content_y.get(), 100.0 - slop);
    window.motion(
        MotionAction::Up,
        DeviceClass::Mouse,
        Point::new(100.0, 200.0),
        ms(1110),
    );
    let start = flickable.content_y.get();
    window.frames(ms(1120), ms(3000), ms(16));
    // A wheel notch down scrolls further (64 dp, smoothly).
    window.scroll(
        DeviceClass::Mouse,
        Point::new(100.0, 100.0),
        Scroll {
            source: ScrollSource::Wheel,
            delta: Point::new(0.0, 15.0),
            value120: (0, 120),
            stop: false,
            inverted: false,
        },
        ms(3100),
    );
    let before = flickable.content_y.get();
    assert!(before >= start);
    window.frames(ms(3116), ms(3600), ms(16));
    assert_eq!(flickable.content_y.get(), before + 64.0);
}

#[test]
fn keys_reach_the_focused_item() {
    let window = HeadlessWindow::new(Size::new(100.0, 100.0));
    let item = Item::new();
    window.content_item().add_child(&item);
    let pressed: Rc<RefCell<Vec<Keysym>>> = Rc::default();
    {
        let pressed = pressed.clone();
        item.on_key(move |key| {
            if key.state == KeyState::Pressed {
                pressed.borrow_mut().push(key.keysym);
            }
            true
        })
        .detach();
    }
    item.force_active_focus();
    window.frame(ms(16));
    window.press_key(Keysym::RETURN, 0, None, ms(20));
    assert_eq!(*pressed.borrow(), [Keysym::RETURN]);
    // Without keyboard focus the window gets no keys.
    window.keyboard_focus(false);
    assert!(!window.window().active());
    window.keyboard_focus(true);
    assert!(window.window().active());
}
