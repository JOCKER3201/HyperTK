// HyperTK, no upstream counterpart: tests of Behaviors, animations and
// frame clocks. Expected values come from the formulas: Penner's OutCubic
// `1 − (1 − t)³`, linear interpolation, and `hypertk_anim::spring::step`
// (the closed-form spring the Behavior must follow).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use hypertk_anim::Easing;

use super::*;
use crate::item::Item;

const MS: Duration = Duration::from_millis(1);

/// A start time after anything the thread's app clock has seen.
fn base() -> Duration {
    FrameClock::app().now().max(monotonic_now()) + MS
}

/// Restores the duration scale when dropped.
struct ScaleGuard;

impl Drop for ScaleGuard {
    fn drop(&mut self) {
        set_duration_scale(1.0);
    }
}

fn close(a: f32, b: f32, tolerance: f32) -> bool {
    (a - b).abs() <= tolerance
}

#[test]
fn out_cubic_tween_is_at_seven_eighths_halfway() {
    let prop = Prop::new(0.0f32);
    let behavior = prop.behavior(Anim::duration_ms(200).easing(Easing::OutCubic));
    let clock = FrameClock::app();
    let t0 = base();
    prop.set(100.0);
    assert_eq!(prop.get(), 0.0, "the visible value starts at the old value");
    assert_eq!(prop.target_value(), 100.0);
    assert!(behavior.animating.get());
    clock.tick(t0);
    assert_eq!(prop.get(), 0.0, "the first frame shows the start value");
    clock.tick(t0 + 100 * MS);
    // 1 − (1 − 0.5)³ = 0.875 of the way.
    assert!(close(prop.get(), 87.5, 1e-3), "{}", prop.get());
    clock.tick(t0 + 200 * MS);
    assert_eq!(prop.get(), 100.0);
    assert!(!behavior.animating.get());
}

#[test]
fn intermediate_values_are_changes() {
    let prop = Prop::new(0.0f32);
    let _behavior = prop.behavior(Anim::duration_ms(100));
    let seen = Rc::new(RefCell::new(Vec::new()));
    let _sub = {
        let seen = seen.clone();
        prop.on_change(move |v| seen.borrow_mut().push(*v))
    };
    let clock = FrameClock::app();
    let t0 = base();
    prop.set(10.0);
    clock.tick(t0);
    clock.tick(t0 + 50 * MS);
    clock.tick(t0 + 100 * MS);
    assert_eq!(*seen.borrow(), vec![5.0, 10.0]);
}

#[test]
fn retargeting_starts_from_the_current_value() {
    let prop = Prop::new(0.0f32);
    let _behavior = prop.behavior(Anim::duration_ms(100));
    let clock = FrameClock::app();
    let t0 = base();
    prop.set(100.0);
    clock.tick(t0);
    clock.tick(t0 + 50 * MS);
    assert!(close(prop.get(), 50.0, 1e-3));
    // Retarget: a new 100 ms tween from 50 to 0 starting now.
    prop.set(0.0);
    assert!(close(prop.get(), 50.0, 1e-3));
    clock.tick(t0 + 100 * MS);
    assert!(close(prop.get(), 25.0, 1e-3), "{}", prop.get());
    clock.tick(t0 + 150 * MS);
    assert_eq!(prop.get(), 0.0);
}

#[test]
fn a_bound_prop_animates_its_binding_changes() {
    let source = Prop::new(0.0f32);
    let prop = Prop::new(0.0f32);
    let s = source.clone();
    prop.bind(move || s.get() * 2.0);
    let _behavior = prop.behavior(Anim::duration_ms(100));
    let clock = FrameClock::app();
    let t0 = base();
    source.set(10.0);
    assert_eq!(prop.target_value(), 20.0);
    assert_eq!(prop.get(), 0.0);
    clock.tick(t0);
    clock.tick(t0 + 50 * MS);
    assert!(close(prop.get(), 10.0, 1e-3));
    assert!(prop.is_bound(), "animation steps keep the binding");
}

#[test]
fn spring_behavior_follows_the_closed_form_step() {
    let prop = Prop::new(0.0f32);
    let (stiffness, damping) = (800.0, 0.5);
    let _behavior = prop.behavior(Anim::spring(stiffness, damping));
    let clock = FrameClock::app();
    let t0 = base();
    prop.set(100.0);
    clock.tick(t0);
    assert_eq!(prop.get(), 0.0, "no step on the first frame (androidx)");
    let first = hypertk_anim::spring::step(0.0, 0.0, 100.0, stiffness, damping, 16.0);
    clock.tick(t0 + 16 * MS);
    assert!(
        close(prop.get(), first.value as f32, 1e-3),
        "{} vs {}",
        prop.get(),
        first.value
    );
    let second =
        hypertk_anim::spring::step(first.value, first.velocity, 100.0, stiffness, damping, 16.0);
    clock.tick(t0 + 32 * MS);
    assert!(
        close(prop.get(), second.value as f32, 1e-3),
        "{} vs {}",
        prop.get(),
        second.value
    );
    // It settles exactly on the target.
    for i in 3..400 {
        clock.tick(t0 + i * 16 * MS);
    }
    assert_eq!(prop.get(), 100.0);
}

#[test]
fn duration_scale_zero_jumps_on_the_first_tick() {
    let _guard = ScaleGuard;
    set_duration_scale(0.0);
    assert_eq!(duration_scale(), 0.0);
    let prop = Prop::new(0.0f32);
    let behavior = prop.behavior(Anim::duration_ms(200));
    let clock = FrameClock::app();
    prop.set(100.0);
    clock.tick(base());
    assert_eq!(prop.get(), 100.0);
    assert!(!behavior.animating.get());
}

#[test]
fn disabled_behaviors_and_set_immediate_jump() {
    let prop = Prop::new(0.0f32);
    let behavior = prop.behavior(Anim::duration_ms(200));
    behavior.enabled.set(false);
    prop.set(10.0);
    assert_eq!(prop.get(), 10.0);
    behavior.enabled.set(true);
    prop.set_immediate(20.0);
    assert_eq!(prop.get(), 20.0);
    assert_eq!(prop.target_value(), 20.0);
    // A prop of an item outside any window jumps too.
    let item = Item::new();
    let _b = item.x.behavior(Anim::duration_ms(200));
    item.x.set(50.0);
    assert_eq!(item.x.get(), 50.0);
}

#[test]
fn remove_behavior_jumps_to_the_target() {
    let prop = Prop::new(0.0f32);
    let _behavior = prop.behavior(Anim::duration_ms(200));
    prop.set(40.0);
    assert_eq!(prop.get(), 0.0);
    prop.remove_behavior();
    assert_eq!(prop.get(), 40.0);
}

#[test]
fn sequential_animation_with_a_pause() {
    let clock = FrameClock::new_window(|| {});
    let a = Prop::new(-1.0f32);
    let b = Prop::new(-1.0f32);
    let first = PropertyAnimation::new(&a, Anim::duration_ms(100));
    first.set_from(Some(0.0));
    first.set_to(100.0);
    let second = PropertyAnimation::new(&b, Anim::duration_ms(100));
    second.set_from(Some(0.0));
    second.set_to(100.0);
    let sequence = SequentialAnimation::new();
    sequence.add(first.clone());
    sequence.add(PauseAnimation::new(Duration::from_millis(50)));
    sequence.add(second);
    sequence.set_clock(clock.clone());
    assert_eq!(sequence.total_duration(), Some(Duration::from_millis(250)));
    let finished = Rc::new(Cell::new(0));
    let _sub = {
        let finished = finished.clone();
        sequence
            .finished()
            .connect(move |_| finished.set(finished.get() + 1))
    };
    sequence.start();
    assert!(sequence.running().get());
    let t0 = Duration::from_secs(1000);
    clock.tick(t0);
    assert_eq!(a.get(), 0.0);
    clock.tick(t0 + 50 * MS);
    assert!(close(a.get(), 50.0, 1e-3));
    clock.tick(t0 + 120 * MS);
    assert_eq!(a.get(), 100.0);
    assert_eq!(b.get(), -1.0, "the pause runs from 100 to 150 ms");
    clock.tick(t0 + 175 * MS);
    assert!(close(b.get(), 25.0, 1e-3), "{}", b.get());
    assert_eq!(finished.get(), 0);
    clock.tick(t0 + 250 * MS);
    assert_eq!(b.get(), 100.0);
    assert_eq!(finished.get(), 1);
    assert!(!sequence.running().get());
    assert!(!clock.is_active());
}

#[test]
fn parallel_animation_finishes_with_the_last() {
    let clock = FrameClock::new_window(|| {});
    let a = Prop::new(0.0f32);
    let b = Prop::new(0.0f32);
    let short = PropertyAnimation::new(&a, Anim::duration_ms(100));
    short.set_to(10.0);
    let long = PropertyAnimation::new(&b, Anim::duration_ms(200));
    long.set_to(10.0);
    let group = ParallelAnimation::new();
    group.add(short);
    group.add(long);
    group.set_clock(clock.clone());
    group.start();
    let t0 = Duration::from_secs(10);
    clock.tick(t0);
    clock.tick(t0 + 100 * MS);
    assert_eq!(a.get(), 10.0);
    assert!(close(b.get(), 5.0, 1e-3));
    assert!(group.running().get());
    clock.tick(t0 + 200 * MS);
    assert_eq!(b.get(), 10.0);
    assert!(!group.running().get());
}

#[test]
fn property_animation_complete_stop_and_pause() {
    let clock = FrameClock::new_window(|| {});
    let a = Prop::new(0.0f32);
    let animation = PropertyAnimation::new(&a, Anim::duration_ms(100));
    animation.set_to(100.0);
    animation.set_clock(clock.clone());
    let finished = Rc::new(Cell::new(0));
    let _sub = {
        let finished = finished.clone();
        animation
            .finished()
            .connect(move |_| finished.set(finished.get() + 1))
    };
    animation.start();
    let t0 = Duration::from_secs(5);
    clock.tick(t0);
    clock.tick(t0 + 20 * MS);
    animation.pause();
    assert!(animation.running().get(), "paused counts as running");
    clock.tick(t0 + 500 * MS);
    animation.resume();
    clock.tick(t0 + 530 * MS);
    // 20 ms before the pause + 30 ms after it.
    assert!(close(a.get(), 50.0, 1e-3), "{}", a.get());
    animation.stop();
    assert!(!animation.running().get());
    assert_eq!(finished.get(), 0);
    clock.tick(t0 + 600 * MS);
    assert!(close(a.get(), 50.0, 1e-3), "stop keeps the value");
    animation.complete();
    assert_eq!(a.get(), 100.0);
    assert_eq!(finished.get(), 1);
}

#[test]
fn script_action_runs_when_reached() {
    let clock = FrameClock::new_window(|| {});
    let ran = Rc::new(Cell::new(0));
    let sequence = SequentialAnimation::new();
    sequence.add(PauseAnimation::new(Duration::from_millis(30)));
    {
        let ran = ran.clone();
        sequence.add(ScriptAction::new(move || ran.set(ran.get() + 1)));
    }
    sequence.set_clock(clock.clone());
    sequence.start();
    let t0 = Duration::from_secs(1);
    clock.tick(t0);
    clock.tick(t0 + 20 * MS);
    assert_eq!(ran.get(), 0);
    clock.tick(t0 + 40 * MS);
    assert_eq!(ran.get(), 1);
}

#[test]
fn frame_animation_reports_deltas() {
    let clock = FrameClock::new_window(|| {});
    let frames = FrameAnimation::new();
    frames.set_clock(clock.clone());
    let ticks = Rc::new(RefCell::new(Vec::new()));
    let _sub = {
        let ticks = ticks.clone();
        frames
            .triggered
            .connect(move |tick| ticks.borrow_mut().push(*tick))
    };
    frames.start();
    assert!(frames.running().get());
    let t0 = Duration::from_secs(3);
    clock.tick(t0);
    clock.tick(t0 + 16 * MS);
    clock.tick(t0 + 40 * MS);
    frames.stop();
    clock.tick(t0 + 60 * MS);
    assert_eq!(
        *ticks.borrow(),
        vec![
            FrameTick {
                delta: Duration::ZERO,
                elapsed: Duration::ZERO,
                count: 1
            },
            FrameTick {
                delta: 16 * MS,
                elapsed: 16 * MS,
                count: 2
            },
            FrameTick {
                delta: 24 * MS,
                elapsed: 40 * MS,
                count: 3
            },
        ]
    );
    assert!(!frames.running().get());
}

#[test]
fn window_clock_requests_frames_while_it_has_tickers() {
    let requests = Rc::new(Cell::new(0));
    let clock = {
        let requests = requests.clone();
        FrameClock::new_window(move || requests.set(requests.get() + 1))
    };
    let remaining = Rc::new(Cell::new(2));
    let ticker = {
        let remaining = remaining.clone();
        clock.add_ticker(move |_| {
            remaining.set(remaining.get() - 1);
            remaining.get() > 0
        })
    };
    assert_eq!(requests.get(), 1, "registering asks for a frame");
    clock.tick(Duration::from_secs(1));
    assert_eq!(requests.get(), 2, "a ticker left: the next frame");
    clock.tick(Duration::from_secs(1));
    assert_eq!(remaining.get(), 1, "an equal time is ignored");
    clock.tick(Duration::from_secs(2));
    assert_eq!(requests.get(), 2, "no ticker left: no frame");
    assert!(!clock.is_active());
    drop(ticker);
    assert_eq!(clock.now(), Duration::from_secs(2));
}

#[test]
fn app_clock_falls_back_to_a_timer() {
    // A fresh thread: its own app clock and event loop.
    std::thread::spawn(|| {
        let event_loop = hypertk_core::EventLoop::new().expect("event loop");
        let ticks = Rc::new(Cell::new(0u32));
        let _ticker = {
            let (ticks, event_loop) = (ticks.clone(), event_loop.clone());
            FrameClock::app().add_ticker(move |_| {
                ticks.set(ticks.get() + 1);
                if ticks.get() == 3 {
                    event_loop.quit(0);
                }
                true
            })
        };
        let watchdog = {
            let quit = event_loop.clone();
            hypertk_core::Timer::new(&event_loop, move || quit.quit(1)).unwrap()
        };
        watchdog.start(Duration::from_secs(5));
        let code = event_loop.run().expect("run");
        assert_eq!(code, 0, "three fallback ticks before the watchdog");
        assert!(ticks.get() >= 3);
    })
    .join()
    .expect("the fallback thread");
}
