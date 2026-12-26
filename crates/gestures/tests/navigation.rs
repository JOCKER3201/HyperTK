// Ported from hyper-shell 0.0.1 (Apache-2.0):
//   tests/qml/tst_navigation_gesture.qml
// See LICENSE (Apache-2.0) and NOTICE.
//
// PORT: every case of the QML test runs through `NavigationTracker` in dp
//   and ms (times as `Duration`s), and the swipes of the `swipe` helper run
//   once more through `TouchscreenRecognizer` in logical pixels, at 1 px per
//   dp and at a phone's density (1080×2400 at 2.625), where the compositor's
//   slop decides when the tracker's first sample comes (as the shell gets
//   the bottomswipe events only past it). `parse` and `overviewAction` stay
//   in the shell (hyper-shell-logic tests them).

use std::time::Duration;

use hypertk_gestures::navigation::{
    self, ALONG_EDGE_DEGREES, FALLBACK_DISTANCE, MIN_UP_DISTANCE, PAUSE_TIMEOUT,
};
use hypertk_gestures::{
    Edge, GestureEvent, GestureKind, NavigationContext, NavigationOutcome, NavigationPhase,
    NavigationTracker, OutputInfo, Phase, TouchConfig, TouchEvent, TouchscreenRecognizer, Vec2,
};

use NavigationOutcome::{Home, Next, None as Nothing, Previous, Recents};

fn ms(t: f64) -> Duration {
    Duration::from_secs_f64(t / 1000.0)
}

fn context(overview: f64, overview_open: bool, screen_height: f64) -> NavigationContext {
    NavigationContext {
        overview_distance_dp: overview,
        overview_open,
        screen_height_dp: screen_height,
    }
}

/// gesture.js `move`.
fn move_to(tracker: &mut NavigationTracker, t: f64, dx: f64, dy: f64, height: f64) {
    tracker.move_to(ms(t), Vec2::new(dx, dy), height);
}

/// gesture.js `release(state, time, dx, dy, heightAboveEdge, overviewDistance,
/// overviewOpen, screenHeight)`; an undefined screen height is 0 (`?? 0`).
#[allow(clippy::too_many_arguments, reason = "the JS function's parameters")]
fn release(
    tracker: &mut NavigationTracker,
    t: f64,
    dx: f64,
    dy: f64,
    height: f64,
    overview: f64,
    overview_open: bool,
    screen_height: f64,
) -> NavigationOutcome {
    tracker.move_to(ms(t), Vec2::new(dx, dy), height);
    tracker
        .state()
        .released(&context(overview, overview_open, screen_height))
}

/// The QML test's `swipe`: a straight swipe to (dx, dy) over `ms`
/// milliseconds in steps of 16 ms, lifted there; the finger went down 5 dp
/// above the bottom edge. `hold`: how long it rests before it lifts.
fn swipe(
    dx: f64,
    dy: f64,
    duration: f64,
    overview: f64,
    hold: f64,
    overview_open: bool,
) -> NavigationOutcome {
    let mut state = NavigationTracker::new();
    let steps = (duration / 16.0).round().max(1.0) as u32;
    for i in 1..steps {
        let f = f64::from(i) / f64::from(steps);
        move_to(
            &mut state,
            f64::from(i) * 16.0,
            dx * f,
            dy * f,
            5.0 - dy * f,
        );
    }
    let mut end = f64::from(steps) * 16.0;
    if hold > 0.0 {
        move_to(&mut state, end, dx, dy, 5.0 - dy);
        if hold >= PAUSE_TIMEOUT.as_secs_f64() * 1000.0 {
            state.stalled();
        }
        end += hold;
    }
    release(
        &mut state,
        end,
        dx,
        dy,
        5.0 - dy,
        overview,
        overview_open,
        0.0,
    )
}

fn quick(dx: f64, dy: f64, duration: f64) -> NavigationOutcome {
    swipe(dx, dy, duration, 450.0, 0.0, false)
}

#[test]
fn short_swipe_up_opens_recents() {
    assert_eq!(quick(0.0, -200.0, 300.0), Recents);
}

#[test]
fn short_slow_slip_from_above_the_edge_does_nothing() {
    for dy in [-12.0, -20.0, -30.0] {
        let mut state = NavigationTracker::new();
        for i in 1..=10 {
            let f = f64::from(i) / 10.0;
            move_to(&mut state, f64::from(i) * 40.0, 0.0, dy * f, 30.0 - dy * f);
        }
        assert_eq!(
            release(&mut state, 440.0, 0.0, dy, 30.0 - dy, 450.0, false, 900.0),
            Nothing,
            "{dy} dp from 30 dp above the edge"
        );
    }
    let mut flick = NavigationTracker::new();
    move_to(&mut flick, 8.0, 0.0, -10.0, 40.0);
    move_to(&mut flick, 16.0, 0.0, -20.0, 50.0);
    assert_eq!(
        release(&mut flick, 24.0, 0.0, -30.0, 60.0, 450.0, false, 900.0),
        Home,
        "a quick flick of 30 dp"
    );
}

#[test]
fn overview_closes_only_past_its_threshold() {
    assert!((navigation::overview_close_fraction() - 0.109).abs() <= 0.001);
    let slow = |dy: f64| {
        let mut state = NavigationTracker::new();
        for i in 1..=20 {
            let f = f64::from(i) / 20.0;
            move_to(&mut state, f64::from(i) * 50.0, 0.0, dy * f, 5.0 - dy * f);
        }
        release(&mut state, 1050.0, 0.0, dy, 5.0 - dy, 450.0, true, 900.0)
    };
    assert_eq!(slow(-60.0), Nothing, "60 dp of a 900 dp screen");
    assert_eq!(slow(-120.0), Recents, "120 dp");
    let mut flick = NavigationTracker::new();
    move_to(&mut flick, 16.0, 0.0, -20.0, 25.0);
    move_to(&mut flick, 32.0, 0.0, -45.0, 50.0);
    assert_eq!(
        release(&mut flick, 48.0, 0.0, -60.0, 65.0, 450.0, true, 900.0),
        Recents,
        "an upward fling at any length"
    );
}

#[test]
fn swipe_up_never_ends_in_all_apps() {
    assert_eq!(quick(0.0, -500.0, 600.0), Nothing);
    assert_eq!(quick(0.0, -900.0, 1000.0), Nothing);
    assert_eq!(swipe(0.0, -500.0, 300.0, 450.0, 400.0, false), Recents);
    for dy in [-60.0, -200.0, -440.0, -460.0, -700.0] {
        for duration in [100.0, 300.0, 1200.0] {
            for hold in [0.0, 400.0] {
                let outcome = swipe(0.0, dy, duration, 450.0, hold, false);
                assert!(
                    matches!(outcome, Recents | Nothing | Home),
                    "{dy} {duration} {hold}: {outcome:?}"
                );
            }
        }
    }
}

#[test]
fn past_the_overview_point_keeps_the_overview_only_for_a_resting_finger() {
    assert_eq!(quick(0.0, -440.0, 600.0), Recents);
    assert_eq!(quick(0.0, -460.0, 600.0), Nothing);
    assert_eq!(swipe(0.0, -460.0, 300.0, 450.0, 400.0, false), Recents);
    assert_eq!(swipe(0.0, -300.0, 600.0, 250.0, 0.0, false), Nothing);
    assert_eq!(swipe(0.0, -300.0, 300.0, 250.0, 400.0, false), Recents);
    assert_eq!(swipe(0.0, -300.0, 600.0, 350.0, 0.0, false), Recents);
}

#[test]
fn quick_swipe_up_goes_home() {
    assert_eq!(quick(0.0, -200.0, 100.0), Home);
    assert_eq!(quick(0.0, -600.0, 300.0), Home);
    assert_eq!(quick(0.0, -200.0, 300.0), Recents);
    assert_eq!(swipe(0.0, -500.0, 300.0, 450.0, 400.0, false), Recents);
    let mut state = NavigationTracker::new();
    move_to(&mut state, 16.0, 0.0, -1.0, 6.0);
    assert_eq!(
        release(&mut state, 20.0, 0.0, -2.0, 7.0, 450.0, false, 0.0),
        Nothing
    );
    assert_eq!(swipe(0.0, -300.0, 100.0, 450.0, 0.0, true), Recents);
}

#[test]
fn quick_swipe_up_never_shows_the_overview() {
    let mut state = NavigationTracker::new();
    let mut shown = false;
    for i in 1..=6 {
        let dy = -40.0 * f64::from(i);
        move_to(&mut state, f64::from(i) * 16.0, 0.0, dy, 5.0 - dy);
        shown |= state.state().shows_overview;
        assert_ne!(state.state().phase, NavigationPhase::Slow);
    }
    assert!(!shown);
    assert!(!state.state().overview_shown);
    assert_eq!(
        release(
            &mut state,
            7.0 * 16.0,
            0.0,
            -280.0,
            285.0,
            450.0,
            false,
            0.0
        ),
        Home
    );
}

#[test]
fn slow_swipe_up_shows_the_overview() {
    let mut state = NavigationTracker::new();
    move_to(&mut state, 16.0, 0.0, -8.0, 13.0);
    move_to(&mut state, 32.0, 0.0, -16.0, 21.0);
    assert!(!state.state().shows_overview);
    assert_eq!(state.state().phase, NavigationPhase::Short);
    for i in 3..=10 {
        let dy = -8.0 * f64::from(i);
        move_to(&mut state, f64::from(i) * 16.0, 0.0, dy, 5.0 - dy);
    }
    assert!(state.state().shows_overview);
    assert_eq!(state.state().phase, NavigationPhase::Slow);
}

#[test]
fn resting_finger_shows_the_overview() {
    let mut state = NavigationTracker::new();
    let (mut t, mut y) = (0.0, 0.0);
    for _ in 0..4 {
        t += 16.0;
        y -= 40.0;
        move_to(&mut state, t, 0.0, y, 5.0 - y);
    }
    assert!(!state.state().shows_overview);
    assert_eq!(state.state().phase, NavigationPhase::Quick);
    state.stalled();
    assert!(state.state().shows_overview);
    assert_eq!(state.state().phase, NavigationPhase::Resting);
    t += 16.0;
    y -= 60.0;
    move_to(&mut state, t, 0.0, y, 5.0 - y);
    assert!(state.state().shows_overview);
    assert!(state.state().overview_shown);
}

#[test]
fn moving_fast_after_a_pause_keeps_the_overview() {
    let mut state = NavigationTracker::new();
    let (mut t, mut y) = (0.0, 0.0);
    for _ in 0..6 {
        t += 16.0;
        y -= 12.0;
        move_to(&mut state, t, 0.0, y, 5.0 - y);
    }
    state.stalled();
    assert!(state.state().paused);
    for _ in 0..12 {
        t += 16.0;
        y -= 36.0;
        move_to(&mut state, t, 0.0, y, 5.0 - y);
    }
    assert!(!state.state().paused);
    assert!(state.state().ever_paused);
    assert_eq!(
        release(
            &mut state,
            t + 16.0,
            0.0,
            y - 36.0,
            5.0 - y + 36.0,
            450.0,
            false,
            0.0
        ),
        Recents
    );
}

#[test]
fn from_the_open_overview_a_swipe_up_goes_back_to_the_desk() {
    assert_eq!(swipe(0.0, -300.0, 300.0, 450.0, 0.0, true), Recents);
    assert_eq!(swipe(0.0, -700.0, 300.0, 450.0, 0.0, true), Recents);
}

#[test]
fn fallback_distance_follows_the_screen() {
    assert_eq!(navigation::fallback_distance(1000.0), FALLBACK_DISTANCE);
    assert_eq!(navigation::fallback_distance(500.0), 300.0);
    assert_eq!(
        swipe(
            0.0,
            -320.0,
            600.0,
            navigation::fallback_distance(500.0),
            0.0,
            false
        ),
        Nothing
    );
    assert_eq!(
        swipe(
            0.0,
            -280.0,
            600.0,
            navigation::fallback_distance(500.0),
            0.0,
            false
        ),
        Recents
    );
}

#[test]
fn released_near_the_edge_does_nothing() {
    let mut state = NavigationTracker::new();
    move_to(&mut state, 16.0, 0.0, -40.0, 45.0);
    assert_eq!(
        release(&mut state, 32.0, 0.0, -2.0, 7.0, 450.0, false, 0.0),
        Nothing
    );
}

#[test]
fn along_the_edge_switches_windows() {
    assert_eq!(quick(120.0, -10.0, 1200.0), Previous);
    assert_eq!(quick(-120.0, -10.0, 1200.0), Next);
    assert_eq!(quick(30.0, 0.0, 1200.0), Nothing);
}

#[test]
fn quick_flick_along_the_edge() {
    assert_eq!(quick(30.0, 0.0, 40.0), Previous);
}

#[test]
fn steep_swipe_is_not_along_the_edge() {
    // atan(40 / 100) is about 21.8 degrees, steeper than 15.
    assert!((40.0f64 / 100.0).atan().to_degrees() > ALONG_EDGE_DEGREES);
    assert_eq!(quick(100.0, -40.0, 300.0), Recents);
}

#[test]
fn pause_after_rising_is_detected() {
    let mut state = NavigationTracker::new();
    let mut t = 0.0;
    for i in 1..=10 {
        t += 16.0;
        let dy = -12.0 * f64::from(i);
        move_to(&mut state, t, 0.0, dy, 5.0 - dy);
    }
    assert!(!state.state().paused);
    state.stalled();
    assert!(state.state().paused);
    // gesture.js `predicted(state, 125, 450, false)`: the height is passed
    // apart there; here it is the one of the last move, 125.
    assert_eq!(state.state().height_above_edge_dp, 125.0);
    assert_eq!(
        state.state().predicted(&context(450.0, false, 0.0)),
        Recents
    );
}

#[test]
fn no_pause_close_to_the_edge() {
    let mut state = NavigationTracker::new();
    move_to(&mut state, 16.0, 0.0, -10.0, 15.0);
    state.stalled();
    assert!(!state.state().paused);
}

#[test]
fn slowdown_counts_as_pause() {
    let mut state = NavigationTracker::new();
    let (mut t, mut y) = (0.0, 0.0);
    for _ in 0..8 {
        t += 16.0;
        y -= 20.0;
        move_to(&mut state, t, 0.0, y, 5.0 - y);
    }
    for _ in 0..8 {
        t += 16.0;
        y -= 0.2;
        move_to(&mut state, t, 0.0, y, 5.0 - y);
    }
    assert!(state.state().ever_paused);
}

#[test]
fn overview_follows_an_upward_swipe() {
    let mut state = NavigationTracker::new();
    move_to(&mut state, 16.0, 2.0, -30.0, 35.0);
    assert!(state.state().follows_overview());
    move_to(&mut state, 32.0, 80.0, -5.0, 10.0);
    assert!(!state.state().follows_overview());
    assert!(state.state().switching());
}

#[test]
fn a_new_tracker_is_along_the_edge_with_no_samples() {
    let state = NavigationTracker::new().state();
    assert!(state.along_edge);
    assert_eq!(state.samples, 0);
    assert_eq!(state.velocity_dp_per_ms, Vec2::ZERO);
    assert_eq!(state.phase, NavigationPhase::AlongEdge);
    assert_eq!(NavigationTracker::new().last_motion(), None);
}

#[test]
fn velocity_is_measured_over_the_last_eighty_ms() {
    // gesture.js `velocity`: first to last over the samples within 80 ms of
    // the newest; older samples beyond 160 ms are dropped, keeping two.
    let mut state = NavigationTracker::new();
    // 0.5 dp/ms for 200 ms, then 2 dp/ms for 64 ms.
    let mut y = 0.0;
    for i in 1..=25 {
        y -= 4.0;
        move_to(&mut state, f64::from(i) * 8.0, 0.0, y, 5.0 - y);
    }
    for i in 26..=33 {
        y -= 16.0;
        move_to(&mut state, f64::from(i) * 8.0, 0.0, y, 5.0 - y);
    }
    // The window is 264 − 80 = 184 ms .. 264 ms: from y(184) = −92 to −228.
    let v = state.state().velocity_dp_per_ms;
    assert!((v.y - (-228.0 + 92.0) / 80.0).abs() < 1e-9, "{v:?}");
    // 2 × 80 ms of samples kept: 104 .. 264 ms is 21 samples.
    assert_eq!(state.state().samples, 21);
    assert_eq!(state.last_motion(), Some(ms(264.0)));
}

// ---- through the recogniser, in logical pixels ----

/// The output of the recogniser runs: a desktop screen at 1 px per dp and a
/// phone at 2.625.
fn outputs() -> [OutputInfo; 2] {
    [
        OutputInfo::new(Vec2::new(1920.0, 1080.0), 1.0),
        OutputInfo::new(Vec2::new(1080.0, 2400.0), 2.625),
    ]
}

/// The QML `swipe` played as touches: down 5 dp above the bottom edge in
/// the middle, a motion every 16 ms, a rest of `hold` (the recogniser's own
/// pause deadline stands in for the QML's `stalled`), a last motion and the
/// lift. Returns every gesture event.
fn play(output: OutputInfo, dx: f64, dy: f64, duration: f64, hold: f64) -> Vec<GestureEvent> {
    let mut recognizer = TouchscreenRecognizer::new(TouchConfig::default(), output);
    let mut out = Vec::new();
    let px = output.px_per_dp;
    let down = Vec2::new(output.size.x / 2.0, output.size.y - 5.0 * px);
    let at = |f: f64| Vec2::new(down.x + dx * f * px, down.y + dy * f * px);
    recognizer.handle(
        &TouchEvent::Down {
            time: Duration::ZERO,
            slot: 0,
            position: down,
        },
        &mut out,
    );
    recognizer.handle(
        &TouchEvent::Frame {
            time: Duration::ZERO,
        },
        &mut out,
    );
    let steps = (duration / 16.0).round().max(1.0) as u32;
    for i in 1..steps {
        let time = ms(f64::from(i) * 16.0);
        let position = at(f64::from(i) / f64::from(steps));
        recognizer.handle(
            &TouchEvent::Motion {
                time,
                slot: 0,
                position,
            },
            &mut out,
        );
        recognizer.handle(&TouchEvent::Frame { time }, &mut out);
    }
    let end = f64::from(steps) * 16.0;
    recognizer.handle(
        &TouchEvent::Motion {
            time: ms(end),
            slot: 0,
            position: at(1.0),
        },
        &mut out,
    );
    recognizer.handle(&TouchEvent::Frame { time: ms(end) }, &mut out);
    let lift = ms(end + hold);
    recognizer.handle(
        &TouchEvent::Up {
            time: lift,
            slot: 0,
        },
        &mut out,
    );
    recognizer.handle(&TouchEvent::Frame { time: lift }, &mut out);
    assert!(recognizer.is_idle());
    out
}

/// The outcome of a played swipe (the `End` event's state), checking the
/// gesture's shape on the way.
fn played_outcome(
    output: OutputInfo,
    dx: f64,
    dy: f64,
    duration: f64,
    overview: f64,
    hold: f64,
    overview_open: bool,
) -> NavigationOutcome {
    let events = play(output, dx, dy, duration, hold);
    assert!(!events.is_empty(), "no swipe for {dx} {dy} {duration}");
    assert_eq!(events[0].phase, Phase::Begin);
    assert_eq!(
        events[0].kind,
        GestureKind::EdgeSwipe { edge: Edge::Bottom }
    );
    assert_eq!(events[0].slots, vec![0]);
    let id = events[0].id;
    assert!(events.iter().all(|e| e.id == id && e.navigation.is_some()));
    let end = events.last().unwrap();
    assert_eq!(end.phase, Phase::End { cancelled: false });
    assert_eq!(
        events.iter().filter(|e| e.phase.is_end()).count(),
        1,
        "exactly one end"
    );
    let state = end.navigation.unwrap();
    // The state is in dp whatever the density.
    assert!((state.offset_dp.x - dx).abs() < 1e-9 && (state.offset_dp.y - dy).abs() < 1e-9);
    assert!((state.height_above_edge_dp - (5.0 - dy)).abs() < 1e-9);
    state.released(&context(overview, overview_open, 0.0))
}

#[test]
fn played_swipes_decide_as_the_qml_test_at_both_densities() {
    // (dx, dy, ms, overview, hold, overview open, the QML test's outcome)
    let cases: [(f64, f64, f64, f64, f64, bool, NavigationOutcome); 19] = [
        (0.0, -200.0, 300.0, 450.0, 0.0, false, Recents),
        (0.0, -500.0, 600.0, 450.0, 0.0, false, Nothing),
        (0.0, -900.0, 1000.0, 450.0, 0.0, false, Nothing),
        (0.0, -500.0, 300.0, 450.0, 400.0, false, Recents),
        (0.0, -440.0, 600.0, 450.0, 0.0, false, Recents),
        (0.0, -460.0, 600.0, 450.0, 0.0, false, Nothing),
        (0.0, -460.0, 300.0, 450.0, 400.0, false, Recents),
        (0.0, -300.0, 300.0, 250.0, 400.0, false, Recents),
        (0.0, -300.0, 600.0, 350.0, 0.0, false, Recents),
        (0.0, -200.0, 100.0, 450.0, 0.0, false, Home),
        (0.0, -600.0, 300.0, 450.0, 0.0, false, Home),
        (0.0, -300.0, 100.0, 450.0, 0.0, true, Recents),
        (0.0, -300.0, 300.0, 450.0, 0.0, true, Recents),
        (0.0, -700.0, 300.0, 450.0, 0.0, true, Recents),
        (120.0, -10.0, 1200.0, 450.0, 0.0, false, Previous),
        (-120.0, -10.0, 1200.0, 450.0, 0.0, false, Next),
        (30.0, 0.0, 1200.0, 450.0, 0.0, false, Nothing),
        (30.0, 0.0, 40.0, 450.0, 0.0, false, Previous),
        (100.0, -40.0, 300.0, 450.0, 0.0, false, Recents),
    ];
    for output in outputs() {
        for (dx, dy, duration, overview, hold, open, expected) in cases {
            assert_eq!(
                played_outcome(output, dx, dy, duration, overview, hold, open),
                expected,
                "{dx} {dy} {duration} {overview} {hold} {open} at {}",
                output.px_per_dp
            );
        }
    }
}

#[test]
fn played_quick_swipe_never_shows_the_overview() {
    // The QML case: six motions of 40 dp every 16 ms, lifted at 280 dp.
    for output in outputs() {
        let events = play(output, 0.0, -280.0, 7.0 * 16.0, 0.0);
        assert!(
            events.iter().all(|e| !e.navigation.unwrap().shows_overview),
            "at {}",
            output.px_per_dp
        );
        let end = events.last().unwrap().navigation.unwrap();
        assert!(!end.overview_shown);
        assert_eq!(end.released(&context(450.0, false, 0.0)), Home);
    }
}

#[test]
fn played_slow_swipe_shows_the_overview_past_the_slop() {
    // 8 dp every 16 ms (0.5 dp/ms): the overview comes in once past 36 dp.
    for output in outputs() {
        let events = play(output, 0.0, -80.0, 10.0 * 16.0, 0.0);
        for event in &events {
            let state = event.navigation.unwrap();
            assert_eq!(
                state.shows_overview,
                -state.offset_dp.y >= MIN_UP_DISTANCE,
                "{state:?}"
            );
        }
        assert!(events.last().unwrap().navigation.unwrap().overview_shown);
    }
}

#[test]
fn the_pause_comes_by_the_deadline() {
    // pause_after_rising_is_detected through the recogniser: 12 dp every
    // 16 ms for 10 motions, then no motion; 300 ms after the last one the
    // recogniser emits an update with the finger paused.
    for output in outputs() {
        let px = output.px_per_dp;
        let mut recognizer = TouchscreenRecognizer::new(TouchConfig::default(), output);
        let mut out = Vec::new();
        let down = Vec2::new(100.0 * px, output.size.y - 5.0 * px);
        recognizer.handle(
            &TouchEvent::Down {
                time: Duration::ZERO,
                slot: 3,
                position: down,
            },
            &mut out,
        );
        for i in 1..=10 {
            recognizer.handle(
                &TouchEvent::Motion {
                    time: ms(f64::from(i) * 16.0),
                    slot: 3,
                    position: Vec2::new(down.x, down.y - 12.0 * f64::from(i) * px),
                },
                &mut out,
            );
        }
        let last = ms(160.0);
        assert!(out.iter().all(|e| !e.navigation.unwrap().paused));
        assert_eq!(recognizer.next_deadline(), Some(last + PAUSE_TIMEOUT));
        let before = out.len();
        recognizer.on_time(last + PAUSE_TIMEOUT - Duration::from_millis(1), &mut out);
        assert_eq!(out.len(), before, "nothing before the deadline");
        recognizer.on_time(last + PAUSE_TIMEOUT, &mut out);
        assert_eq!(out.len(), before + 1);
        let paused = out.last().unwrap();
        assert_eq!(paused.phase, Phase::Update);
        assert_eq!(paused.time, last + PAUSE_TIMEOUT);
        assert_eq!(paused.delta, Vec2::ZERO);
        assert_eq!(paused.velocity, Vec2::ZERO);
        let state = paused.navigation.unwrap();
        assert!(state.paused && state.ever_paused && state.shows_overview);
        assert_eq!(state.phase, NavigationPhase::Resting);
        assert_eq!(state.predicted(&context(450.0, false, 0.0)), Recents);
        // Only a motion re-arms the deadline.
        assert_eq!(recognizer.next_deadline(), None);
        recognizer.handle(
            &TouchEvent::Up {
                time: ms(500.0),
                slot: 3,
            },
            &mut out,
        );
        let end = out.last().unwrap();
        assert_eq!(end.phase, Phase::End { cancelled: false });
        assert_eq!(
            end.navigation
                .unwrap()
                .released(&context(450.0, false, 0.0)),
            Recents
        );
    }
}

#[test]
fn a_pause_near_the_edge_emits_nothing() {
    // no_pause_close_to_the_edge: below 36 dp a stall changes nothing, so
    // the deadline passes without an event.
    let output = OutputInfo::new(Vec2::new(1000.0, 800.0), 1.0);
    let mut recognizer = TouchscreenRecognizer::new(TouchConfig::default(), output);
    let mut out = Vec::new();
    recognizer.handle(
        &TouchEvent::Down {
            time: Duration::ZERO,
            slot: 0,
            position: Vec2::new(500.0, 795.0),
        },
        &mut out,
    );
    recognizer.handle(
        &TouchEvent::Motion {
            time: ms(16.0),
            slot: 0,
            position: Vec2::new(500.0, 785.0),
        },
        &mut out,
    );
    assert_eq!(out.len(), 1);
    recognizer.on_time(ms(1000.0), &mut out);
    assert_eq!(out.len(), 1);
    assert!(!out[0].navigation.unwrap().paused);
}

#[test]
fn a_cancelled_swipe_makes_no_final_move() {
    let output = OutputInfo::new(Vec2::new(1000.0, 800.0), 1.0);
    let mut recognizer = TouchscreenRecognizer::new(TouchConfig::default(), output);
    let mut out = Vec::new();
    recognizer.handle(
        &TouchEvent::Down {
            time: Duration::ZERO,
            slot: 0,
            position: Vec2::new(500.0, 795.0),
        },
        &mut out,
    );
    for i in 1..=6 {
        recognizer.handle(
            &TouchEvent::Motion {
                time: ms(f64::from(i) * 16.0),
                slot: 0,
                position: Vec2::new(500.0, 795.0 - 40.0 * f64::from(i)),
            },
            &mut out,
        );
    }
    let samples = out.last().unwrap().navigation.unwrap().samples;
    recognizer.handle(
        &TouchEvent::Cancel {
            time: ms(112.0),
            slot: 0,
        },
        &mut out,
    );
    let end = out.last().unwrap();
    assert_eq!(end.phase, Phase::End { cancelled: true });
    assert_eq!(end.navigation.unwrap().samples, samples);
}

// gesture.js `GESTURE_HEIGHT_DP = 32` and `TOUCH_SLOP_DP = 8`, the two
// constants NavigationPull.qml (the shell's own pull from the bottom gesture
// area) reads; the compositor's bottom zone and slop default to the same.
#[test]
fn navigation_pull_constants_are_gesture_js() {
    assert_eq!(navigation::GESTURE_HEIGHT_DP, 32.0);
    assert_eq!(navigation::TOUCH_SLOP_DP, 8.0);
    let config = TouchConfig::default();
    assert_eq!(config.touch_slop_dp, navigation::TOUCH_SLOP_DP);
    assert_eq!(config.edges.bottom.zone_dp, navigation::GESTURE_HEIGHT_DP);
}
