// HyperTK, no upstream counterpart: tests of the headless window harness
// (frame requests, `on_frame` timing, clock ticks, closing).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use hypertk_core::geom::Size;

use crate::reactive::untracked;
use crate::window::{FrameTime, Window};

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

#[test]
fn headless_window_state() {
    let window = Window::new_headless(Size::new(200.0, 100.0));
    untracked(|| {
        assert_eq!(window.size(), Size::new(200.0, 100.0));
        assert!(window.mapped());
        assert!(window.active());
        assert_eq!(window.scale(), 1.0);
        assert_eq!(window.content_item().width.get(), 200.0);
        assert_eq!(window.content_item().height.get(), 100.0);
        assert!(window.surface().is_none());
        assert!(window.content_item().window() == Some(window.clone()));
    });
    // The content item got its size: the first frame syncs it.
    assert!(window.headless_frame_requested());
    window.headless_frame(ms(16));
    assert!(!window.headless_frame_requested());
    // Nothing changed: the next frame syncs no item.
    assert_eq!(window.headless_frame(ms(32)).synced, 0);
    assert!(!window.headless_frame_requested());
}

#[test]
fn headless_frames_and_requests() {
    let window = Window::new_headless(Size::new(64.0, 64.0));
    let frames: Rc<RefCell<Vec<FrameTime>>> = Rc::default();
    {
        let frames = frames.clone();
        window
            .on_frame(move |_, time| frames.borrow_mut().push(time))
            .detach();
    }
    window.request_frame();
    assert!(window.headless_frame_requested());
    let output = window.headless_frame(ms(16));
    assert!(!output.animating);
    assert!(!window.headless_frame_requested());
    window.headless_frame(ms(32));
    assert_eq!(
        frames.borrow().as_slice(),
        &[
            FrameTime {
                target: ms(16),
                previous: Duration::ZERO
            },
            FrameTime {
                target: ms(32),
                previous: ms(16)
            },
        ]
    );

    // A request from an `on_frame` handler asks for the next frame.
    let again = Rc::new(Cell::new(true));
    {
        let again = again.clone();
        window
            .on_frame(move |window, _| {
                if again.replace(false) {
                    window.request_frame();
                }
            })
            .detach();
    }
    window.headless_frame(ms(48));
    assert!(window.headless_frame_requested());
    window.headless_frame(ms(64));
    assert!(!window.headless_frame_requested());
}

#[test]
fn headless_clock_ticks() {
    let window = Window::new_headless(Size::new(64.0, 64.0));
    let ticks: Rc<RefCell<Vec<Duration>>> = Rc::default();
    let _ticker = {
        let ticks = ticks.clone();
        window.clock().add_ticker(move |time| {
            ticks.borrow_mut().push(time);
            ticks.borrow().len() < 2
        })
    };
    // Registering a ticker on a window clock requests a frame.
    assert!(window.headless_frame_requested());
    let output = window.headless_frame(ms(100));
    assert!(output.animating);
    assert!(window.headless_frame_requested());
    let output = window.headless_frame(ms(116));
    assert!(!output.animating);
    assert_eq!(ticks.borrow().as_slice(), &[ms(100), ms(116)]);
    window.headless_frame(ms(132));
    assert_eq!(ticks.borrow().len(), 2);
}

#[test]
fn closing_emits_once() {
    let window = Window::new_headless(Size::new(10.0, 10.0));
    let closed = Rc::new(Cell::new(0));
    let _subscription = {
        let closed = closed.clone();
        window
            .closed()
            .connect(move |_| closed.set(closed.get() + 1))
    };
    assert!(!window.is_closed());
    window.close();
    window.close();
    assert!(window.is_closed());
    assert_eq!(closed.get(), 1);
    assert!(!untracked(|| window.mapped()));
}

/// Item documentation ("Ownership and destruction"): windows destroy the
/// items they create. Closing a window destroys its item tree after the
/// `closed` handlers ran: effects and handlers of its items stop, and items
/// that hold themselves (a flickable is its own pointer handler) are freed
/// with the window.
#[test]
fn closing_destroys_the_item_tree() {
    use crate::flickable::Flickable;
    use crate::item::Item;
    use crate::reactive::Prop;

    let window = Window::new_headless(Size::new(100.0, 100.0));
    let source = Prop::new(0);
    let runs = Rc::new(Cell::new(0));
    let child = Item::new();
    {
        let (source, runs) = (source.clone(), runs.clone());
        child.scope().effect(move || {
            source.get();
            runs.set(runs.get() + 1);
        });
    }
    let flickable = Flickable::new();
    window.add(&child);
    window.add(&flickable);
    let weak_flickable = flickable.item.downgrade();
    drop(flickable);
    window.headless_frame(ms(16));
    let seen_in_closed = Rc::new(Cell::new(false));
    let _subscription = {
        let (seen, content) = (seen_in_closed.clone(), window.content_item());
        window
            .closed()
            .connect(move |_| seen.set(!content.is_destroyed() && content.children().len() == 2))
    };
    assert_eq!(runs.get(), 1);
    window.close();
    assert!(seen_in_closed.get(), "closed handlers see the intact tree");
    assert!(child.is_destroyed());
    source.set(1);
    assert_eq!(runs.get(), 1, "a closed window's effects stop");
    drop(window);
    assert!(weak_flickable.upgrade().is_none(), "the flickable leaked");
}

/// What `Window::remap` and a hidden window do to the window's state when
/// the surface goes (`Window::lose_surface`, the step both share): the
/// keyboard focus goes with it (no `leave` comes for a destroyed surface);
/// hiding also unmaps. `remap` itself needs an `App` (Vulkan presentation
/// on a compositor) to create the new surface, and its only caller is a
/// popup's reposition on `xdg_wm_base` below v3, which the rig's Hyprland
/// (v6) never takes: the shared step is tested here.
#[test]
fn a_lost_surface_takes_the_keyboard_focus() {
    let window = Window::new_headless(Size::new(64.0, 64.0));
    assert!(untracked(|| window.active()));
    // A remap: inactive, still mapped (the new surface maps it again).
    window.lose_surface(false);
    untracked(|| {
        assert!(!window.active());
        assert!(window.mapped());
    });
    // Hidden: inactive and unmapped.
    window.lose_surface(true);
    untracked(|| {
        assert!(!window.active());
        assert!(!window.mapped());
    });
}
