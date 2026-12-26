// HyperTK, no upstream counterpart: tests of the touchpad recogniser.
//
// The event sequences are shaped as libinput 1.31.3 delivers its gestures
// (doc/user/gestures.rst, MIT: begin, updates, end or cancelled end; a
// finger count change ends a gesture cancelled and begins another; the
// hold tables). The thresholds are Hyprland 0.57.2's
// (src/managers/input/trackpad/TrackpadGestures.cpp, BSD-3-Clause: 5 on an
// axis for swipes, 0.1 from a scale of 1 for pinches), the velocity rules
// Android's (`VelocityTracker`'s 40 ms `ASSUME_POINTER_STOPPED_TIME`), as
// docs/api/hypertk-gestures.md sections 4, 5.1 and 8 state them.

use std::path::PathBuf;
use std::time::Duration;

use hypertk_gestures::{
    Direction, GestureEvent, GestureKind, Phase, PinchDirection, Source, TouchpadConfig,
    TouchpadEvent, TouchpadRecognizer, Vec2,
};

// ---------------------------------------------------------------------------
// Fixtures

/// Parses a touchpad fixture (docs/api/hypertk-gestures.md section 8).
fn parse_fixture(text: &str) -> Vec<TouchpadEvent> {
    let mut events = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        let fail = |what: &str| -> ! { panic!("fixture line {}: {what}: {line}", number + 1) };
        let float = |index: usize| -> f64 {
            fields
                .get(index)
                .and_then(|f| f.parse().ok())
                .unwrap_or_else(|| fail("bad number"))
        };
        let time = Duration::from_secs_f64(float(0) / 1000.0);
        let fingers: u32 = fields
            .get(2)
            .and_then(|f| f.parse().ok())
            .unwrap_or_else(|| fail("bad finger count"));
        let flag = |index: usize| -> bool {
            match fields.get(index).copied() {
                Some("0") => false,
                Some("1") => true,
                _ => fail("bad cancel flag"),
            }
        };
        let event = match fields.get(1).copied() {
            Some("swipe-begin") => TouchpadEvent::SwipeBegin { time, fingers },
            Some("swipe-update") => {
                let delta = Vec2::new(float(3), float(4));
                TouchpadEvent::SwipeUpdate {
                    time,
                    fingers,
                    delta,
                    unaccelerated: delta,
                }
            }
            Some("swipe-end") => TouchpadEvent::SwipeEnd {
                time,
                fingers,
                cancelled: flag(3),
            },
            Some("pinch-begin") => TouchpadEvent::PinchBegin { time, fingers },
            Some("pinch-update") => {
                let delta = Vec2::new(float(3), float(4));
                TouchpadEvent::PinchUpdate {
                    time,
                    fingers,
                    delta,
                    unaccelerated: delta,
                    scale: float(5),
                    angle_delta: float(6),
                }
            }
            Some("pinch-end") => TouchpadEvent::PinchEnd {
                time,
                fingers,
                cancelled: flag(3),
            },
            Some("hold-begin") => TouchpadEvent::HoldBegin { time, fingers },
            Some("hold-end") => TouchpadEvent::HoldEnd {
                time,
                fingers,
                cancelled: flag(3),
            },
            _ => fail("unknown event"),
        };
        events.push(event);
    }
    events
}

fn fixture(name: &str) -> Vec<TouchpadEvent> {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "tests",
        "fixtures",
        "touchpad",
        name,
    ]
    .iter()
    .collect();
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
    parse_fixture(&text)
}

/// Feeds every event; returns, per input event, what it emitted.
fn run_steps(
    recognizer: &mut TouchpadRecognizer,
    events: &[TouchpadEvent],
) -> Vec<Vec<GestureEvent>> {
    events
        .iter()
        .map(|event| {
            let mut out = Vec::new();
            recognizer.handle(event, &mut out);
            out
        })
        .collect()
}

fn run(events: &[TouchpadEvent]) -> Vec<GestureEvent> {
    let mut recognizer = TouchpadRecognizer::new(TouchpadConfig::default());
    run_steps(&mut recognizer, events)
        .into_iter()
        .flatten()
        .collect()
}

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

fn approx(a: f64, b: f64, tolerance: f64) -> bool {
    (a - b).abs() <= tolerance
}

/// Every gesture in `events` has one `Begin` first, one `End` last, and the
/// same id and kind throughout; distinct gestures have distinct ids.
fn assert_lifetimes(events: &[GestureEvent]) {
    let mut seen = Vec::new();
    let mut open: Option<&GestureEvent> = None;
    for event in events {
        match event.phase {
            Phase::Begin => {
                assert!(open.is_none(), "begin while a gesture is open: {event:?}");
                assert!(!seen.contains(&event.id), "id reused: {event:?}");
                assert_ne!(event.id.get(), 0);
                seen.push(event.id);
                open = Some(event);
            }
            Phase::Update | Phase::End { .. } => {
                let begin = open.unwrap_or_else(|| panic!("event without begin: {event:?}"));
                assert_eq!(event.id, begin.id);
                assert_eq!(event.kind, begin.kind);
                if event.phase.is_end() {
                    open = None;
                }
            }
        }
        assert_eq!(event.kind.source(), Source::Touchpad);
        assert!(event.slots.is_empty());
        assert_eq!(event.origin, Vec2::ZERO);
        assert_eq!(event.position, Vec2::ZERO);
        assert!(event.navigation.is_none());
    }
    assert!(open.is_none(), "a gesture was left open");
}

// ---------------------------------------------------------------------------
// Swipes

#[test]
fn three_finger_swipe_begins_at_the_third_update() {
    let events = fixture("three-finger-swipe-right.txt");
    let mut recognizer = TouchpadRecognizer::new(TouchpadConfig::default());
    let steps = run_steps(&mut recognizer, &events);

    // Begin: nothing. Updates 1 and 2 (offsets 2 and 4): nothing, pending.
    assert!(steps[0].is_empty() && steps[1].is_empty() && steps[2].is_empty());

    // Update 3: offset (6, 0) ≥ 5 → Begin, Right, delta = offset.
    let begin = &steps[3];
    assert_eq!(begin.len(), 1);
    let begin = &begin[0];
    assert_eq!(begin.phase, Phase::Begin);
    assert_eq!(
        begin.kind,
        GestureKind::TouchpadSwipe {
            fingers: 3,
            direction: Direction::Right
        }
    );
    assert_eq!(begin.time, ms(30));
    assert_eq!(begin.offset, Vec2::new(6.0, 0.0));
    assert_eq!(begin.delta, Vec2::new(6.0, 0.0));
    assert_eq!(begin.scale, 1.0);
    assert_eq!(begin.angle, 0.0);

    // Update 4: an Update with libinput's delta.
    let update = &steps[4][0];
    assert_eq!(update.phase, Phase::Update);
    assert_eq!(update.offset, Vec2::new(8.0, 0.0));
    assert_eq!(update.delta, Vec2::new(2.0, 0.0));

    // End: completed, no movement of its own.
    let end = &steps[5][0];
    assert_eq!(end.phase, Phase::End { cancelled: false });
    assert_eq!(end.time, ms(50));
    assert_eq!(end.offset, Vec2::new(8.0, 0.0));
    assert_eq!(end.delta, Vec2::ZERO);

    let all: Vec<GestureEvent> = steps.into_iter().flatten().collect();
    assert_eq!(all.len(), 3);
    assert_lifetimes(&all);
}

#[test]
fn pending_and_active_follow_the_libinput_gesture() {
    let events = fixture("three-finger-swipe-right.txt");
    let mut recognizer = TouchpadRecognizer::new(TouchpadConfig::default());
    let mut out = Vec::new();
    assert!(!recognizer.pending());
    assert_eq!(recognizer.active(), None);

    recognizer.handle(&events[0], &mut out);
    assert!(recognizer.pending());
    assert_eq!(recognizer.active(), None);
    recognizer.handle(&events[1], &mut out);
    recognizer.handle(&events[2], &mut out);
    assert!(recognizer.pending());
    assert_eq!(recognizer.active(), None);

    recognizer.handle(&events[3], &mut out);
    assert!(!recognizer.pending());
    assert_eq!(recognizer.active(), Some(out[0].id));

    recognizer.handle(&events[4], &mut out);
    recognizer.handle(&events[5], &mut out);
    assert!(!recognizer.pending());
    assert_eq!(recognizer.active(), None);
}

#[test]
fn swipe_below_the_threshold_emits_nothing() {
    let events = fixture("swipe-below-threshold.txt");
    let mut recognizer = TouchpadRecognizer::new(TouchpadConfig::default());
    let mut out = Vec::new();
    for event in &events[..events.len() - 1] {
        recognizer.handle(event, &mut out);
    }
    // Offset (4.5, 4.5): below 5 on both axes, still pending.
    assert!(recognizer.pending());
    recognizer.handle(events.last().unwrap(), &mut out);
    assert!(out.is_empty(), "{out:?}");
    assert!(!recognizer.pending());
    assert_eq!(recognizer.active(), None);
}

#[test]
fn cancelled_swipe_ends_cancelled() {
    let all = run(&fixture("swipe-cancelled.txt"));
    assert_lifetimes(&all);
    assert_eq!(all.len(), 2);
    // Offset (0, 8) at the second update: Down.
    assert_eq!(
        all[0].kind,
        GestureKind::TouchpadSwipe {
            fingers: 3,
            direction: Direction::Down
        }
    );
    assert_eq!(all[0].time, ms(20));
    assert_eq!(all[1].phase, Phase::End { cancelled: true });
    assert!(all[1].phase.is_cancelled());
}

#[test]
fn fourth_finger_cancels_and_begins_a_four_finger_gesture() {
    let all = run(&fixture("fourth-finger.txt"));
    assert_lifetimes(&all);
    let kinds: Vec<(Phase, GestureKind)> = all.iter().map(|e| (e.phase, e.kind)).collect();
    let three = GestureKind::TouchpadSwipe {
        fingers: 3,
        direction: Direction::Right,
    };
    let four = GestureKind::TouchpadSwipe {
        fingers: 4,
        direction: Direction::Right,
    };
    assert_eq!(
        kinds,
        vec![
            // Offset 6 at the second update (3 + 3).
            (Phase::Begin, three),
            (Phase::Update, three),
            (Phase::End { cancelled: true }, three),
            // A new gesture: offsets start from zero again, 8 at its
            // second update.
            (Phase::Begin, four),
            (Phase::Update, four),
            (Phase::End { cancelled: false }, four),
        ]
    );
    assert_ne!(all[0].id, all[3].id);
    assert_eq!(all[3].offset, Vec2::new(8.0, 0.0));
    assert_eq!(all[3].time, ms(60));
}

#[test]
fn four_finger_swipe_up() {
    let all = run(&fixture("four-finger-swipe-up.txt"));
    assert_lifetimes(&all);
    // Offsets (0.5, -3), (1, -6): up at the second update.
    assert_eq!(
        all[0].kind,
        GestureKind::TouchpadSwipe {
            fingers: 4,
            direction: Direction::Up
        }
    );
    assert_eq!(all[0].time, ms(20));
    assert_eq!(all[0].offset, Vec2::new(1.0, -6.0));
    assert_eq!(all.last().unwrap().phase, Phase::End { cancelled: false });
    assert_eq!(all.last().unwrap().offset, Vec2::new(1.0, -9.0));
}

#[test]
fn swipe_direction_is_fixed_at_recognition() {
    // Right first, then a long way down: the kind stays Right.
    let events = parse_fixture(
        "0 swipe-begin 3\n10 swipe-update 3 5 0\n20 swipe-update 3 0 20\n\
         30 swipe-update 3 0 20\n40 swipe-end 3 0\n",
    );
    let all = run(&events);
    assert_lifetimes(&all);
    assert!(all.iter().all(|e| e.kind
        == GestureKind::TouchpadSwipe {
            fingers: 3,
            direction: Direction::Right
        }));
    assert_eq!(all.last().unwrap().offset, Vec2::new(5.0, 40.0));
}

#[test]
fn diagonal_tie_is_vertical() {
    // |x| == |y| at recognition: vertical, as Hyprland decides it.
    let events = parse_fixture("0 swipe-begin 3\n10 swipe-update 3 -5 -5\n20 swipe-end 3 0\n");
    let all = run(&events);
    assert_eq!(
        all[0].kind,
        GestureKind::TouchpadSwipe {
            fingers: 3,
            direction: Direction::Up
        }
    );
    // A negative x past the threshold on its own: Left.
    let events = parse_fixture("0 swipe-begin 3\n10 swipe-update 3 -5 1\n20 swipe-end 3 0\n");
    assert_eq!(
        run(&events)[0].kind,
        GestureKind::TouchpadSwipe {
            fingers: 3,
            direction: Direction::Left
        }
    );
}

// ---------------------------------------------------------------------------
// Velocity

#[test]
fn steady_swipe_has_a_velocity_of_1000_units_per_second() {
    let all = run(&fixture("swipe-velocity.txt"));
    assert_lifetimes(&all);
    let end = all.last().unwrap();
    assert_eq!(end.phase, Phase::End { cancelled: false });
    assert!(approx(end.velocity.x, 1000.0, 1.0), "{:?}", end.velocity);
    assert!(approx(end.velocity.y, 0.0, 1e-6), "{:?}", end.velocity);
    // The last update reports the same speed.
    let last_update = &all[all.len() - 2];
    assert_eq!(last_update.phase, Phase::Update);
    assert!(approx(last_update.velocity.x, 1000.0, 1.0));
    // The Begin (first update, a single sample): no speed estimate yet.
    assert_eq!(all[0].phase, Phase::Begin);
    assert_eq!(all[0].time, ms(10));
    assert_eq!(all[0].velocity, Vec2::ZERO);
    // Two samples are a linear fit: 1000 already.
    assert!(approx(all[1].velocity.x, 1000.0, 1.0));
}

#[test]
fn rest_before_the_end_leaves_no_velocity() {
    let all = run(&fixture("swipe-rest.txt"));
    assert_lifetimes(&all);
    let end = all.last().unwrap();
    assert_eq!(end.phase, Phase::End { cancelled: false });
    assert_eq!(end.time, ms(150));
    assert_eq!(end.velocity, Vec2::ZERO);
    // The updates before the rest still moved at 1000.
    assert!(approx(all[all.len() - 2].velocity.x, 1000.0, 1.0));
}

#[test]
fn rest_of_exactly_40_ms_keeps_the_velocity() {
    // Android stops a pointer only after more than 40 ms.
    let mut text = String::from("0 swipe-begin 3\n");
    for i in 1..=5 {
        text.push_str(&format!("{} swipe-update 3 0 -10\n", i * 10));
    }
    text.push_str("90 swipe-end 3 0\n");
    let all = run(&parse_fixture(&text));
    let end = all.last().unwrap();
    assert!(approx(end.velocity.y, -1000.0, 1.0), "{:?}", end.velocity);
}

#[test]
fn velocity_is_clamped_to_the_configured_maximum() {
    // (100, 0) every 10 ms is 10000 units/s; the default maximum is 8000.
    let mut text = String::from("0 swipe-begin 3\n");
    for i in 1..=6 {
        text.push_str(&format!("{} swipe-update 3 100 -100\n", i * 10));
    }
    text.push_str("60 swipe-end 3 0\n");
    let events = parse_fixture(&text);
    let all = run(&events);
    let end = all.last().unwrap();
    assert!(approx(end.velocity.x, 8000.0, 1e-3), "{:?}", end.velocity);
    assert!(approx(end.velocity.y, -8000.0, 1e-3), "{:?}", end.velocity);

    let mut recognizer = TouchpadRecognizer::new(TouchpadConfig {
        max_velocity: 2500.0,
        ..TouchpadConfig::default()
    });
    let all: Vec<GestureEvent> = run_steps(&mut recognizer, &events)
        .into_iter()
        .flatten()
        .collect();
    assert!(approx(all.last().unwrap().velocity.x, 2500.0, 1e-3));
}

#[test]
fn velocity_of_a_gesture_starts_from_its_own_samples() {
    // The four-finger swipe after a fourth finger: its tracker was cleared
    // at its begin, so its speed is its own (4 units / 10 ms = 400/s), not
    // a mix with the three-finger swipe's (300/s).
    let all = run(&fixture("fourth-finger.txt"));
    let four_end = all.last().unwrap();
    assert!(
        approx(four_end.velocity.x, 400.0, 0.5),
        "{:?}",
        four_end.velocity
    );
}

// ---------------------------------------------------------------------------
// Pinches

#[test]
fn pinch_in_is_pending_at_095_and_begins_at_085() {
    let events = fixture("pinch-in.txt");
    let mut recognizer = TouchpadRecognizer::new(TouchpadConfig::default());
    let steps = run_steps(&mut recognizer, &events);
    assert!(steps[0].is_empty());
    // 0.95: |0.95 − 1| < 0.1, pending.
    assert!(steps[1].is_empty());
    // 0.85: recognised, In (scale below 1; Hyprland's `pinchout`).
    let begin = &steps[2][0];
    assert_eq!(begin.phase, Phase::Begin);
    assert_eq!(
        begin.kind,
        GestureKind::TouchpadPinch {
            fingers: 2,
            direction: PinchDirection::In
        }
    );
    assert_eq!(begin.scale, 0.85);
    // The offset counts the pending update's delta too; delta = offset.
    assert_eq!(begin.offset, Vec2::new(1.0, 0.0));
    assert_eq!(begin.delta, Vec2::new(1.0, 0.0));
    let update = &steps[3][0];
    assert_eq!(update.phase, Phase::Update);
    assert_eq!(update.scale, 0.7);
    assert_eq!(update.delta, Vec2::ZERO);
    let end = &steps[4][0];
    assert_eq!(end.phase, Phase::End { cancelled: false });
    assert_eq!(end.scale, 0.7);
    let all: Vec<GestureEvent> = steps.into_iter().flatten().collect();
    assert_lifetimes(&all);
}

#[test]
fn pinch_out_at_12() {
    let all = run(&fixture("pinch-out.txt"));
    assert_lifetimes(&all);
    assert_eq!(all.len(), 2);
    assert_eq!(
        all[0].kind,
        GestureKind::TouchpadPinch {
            fingers: 2,
            direction: PinchDirection::Out
        }
    );
    assert_eq!(all[0].scale, 1.2);
    assert_eq!(all[0].time, ms(20));
}

#[test]
fn pinch_angle_sums_the_deltas_since_the_begin() {
    let all = run(&fixture("pinch-angle.txt"));
    assert_lifetimes(&all);
    // Pending at scale 1.0 (angle 5), recognised at 1.15 with angle 10.
    assert_eq!(all[0].phase, Phase::Begin);
    assert_eq!(
        all[0].kind,
        GestureKind::TouchpadPinch {
            fingers: 3,
            direction: PinchDirection::Out
        }
    );
    assert!(approx(all[0].angle, 10.0, 1e-12));
    assert!(approx(all[1].angle, 10.0, 1e-12));
    assert_eq!(all[1].phase, Phase::End { cancelled: false });
}

#[test]
fn pinch_below_the_threshold_emits_nothing() {
    let events = parse_fixture(
        "0 pinch-begin 2\n10 pinch-update 2 3 3 1.05 20\n20 pinch-update 2 3 3 0.95 20\n\
         30 pinch-end 2 0\n",
    );
    assert!(run(&events).is_empty());
}

#[test]
fn cancelled_pinch_ends_cancelled() {
    let events = parse_fixture("0 pinch-begin 2\n10 pinch-update 2 0 0 0.8 0\n20 pinch-end 2 1\n");
    let all = run(&events);
    assert_lifetimes(&all);
    assert_eq!(all[1].phase, Phase::End { cancelled: true });
}

#[test]
fn pinch_velocity_follows_its_offset() {
    let mut text = String::from("0 pinch-begin 2\n");
    for i in 1..=5 {
        let scale = 1.0 + 0.05 * f64::from(i);
        text.push_str(&format!("{} pinch-update 2 0 5 {scale} 0\n", i * 10));
    }
    text.push_str("50 pinch-end 2 0\n");
    let all = run(&parse_fixture(&text));
    assert_lifetimes(&all);
    // 5 units per 10 ms in y.
    let end = all.last().unwrap();
    assert!(approx(end.velocity.y, 500.0, 0.5), "{:?}", end.velocity);
    assert!(approx(end.velocity.x, 0.0, 1e-6));
}

// ---------------------------------------------------------------------------
// Holds

#[test]
fn hold_begins_at_once_and_ends() {
    let events = fixture("hold.txt");
    let mut recognizer = TouchpadRecognizer::new(TouchpadConfig::default());
    let steps = run_steps(&mut recognizer, &events);
    assert_eq!(steps[0].len(), 1);
    let begin = &steps[0][0];
    assert_eq!(begin.phase, Phase::Begin);
    assert_eq!(begin.kind, GestureKind::TouchpadHold { fingers: 2 });
    assert_eq!(begin.time, ms(0));
    assert_eq!(begin.offset, Vec2::ZERO);
    assert_eq!(begin.velocity, Vec2::ZERO);
    let end = &steps[1][0];
    assert_eq!(end.phase, Phase::End { cancelled: false });
    assert_eq!(end.time, ms(300));
    assert_eq!(end.velocity, Vec2::ZERO);
    let all: Vec<GestureEvent> = steps.into_iter().flatten().collect();
    assert_lifetimes(&all);
}

#[test]
fn hold_cancelled_by_pointer_motion() {
    let all = run(&fixture("hold-cancelled.txt"));
    assert_lifetimes(&all);
    let phases: Vec<Phase> = all.iter().map(|e| e.phase).collect();
    assert_eq!(phases, vec![Phase::Begin, Phase::End { cancelled: true }]);
    assert_eq!(all[0].kind, GestureKind::TouchpadHold { fingers: 1 });
}

#[test]
fn second_finger_cancels_the_hold_and_begins_a_two_finger_hold() {
    let all = run(&fixture("hold-second-finger.txt"));
    assert_lifetimes(&all);
    let got: Vec<(Phase, GestureKind)> = all.iter().map(|e| (e.phase, e.kind)).collect();
    assert_eq!(
        got,
        vec![
            (Phase::Begin, GestureKind::TouchpadHold { fingers: 1 }),
            (
                Phase::End { cancelled: true },
                GestureKind::TouchpadHold { fingers: 1 }
            ),
            (Phase::Begin, GestureKind::TouchpadHold { fingers: 2 }),
            (
                Phase::End { cancelled: true },
                GestureKind::TouchpadHold { fingers: 2 }
            ),
        ]
    );
}

#[test]
fn holds_turn_into_a_three_finger_swipe() {
    let all = run(&fixture("hold-into-swipe.txt"));
    assert_lifetimes(&all);
    let got: Vec<(Phase, GestureKind)> = all.iter().map(|e| (e.phase, e.kind)).collect();
    let swipe = GestureKind::TouchpadSwipe {
        fingers: 3,
        direction: Direction::Left,
    };
    let cancelled = Phase::End { cancelled: true };
    assert_eq!(
        got,
        vec![
            (Phase::Begin, GestureKind::TouchpadHold { fingers: 1 }),
            (cancelled, GestureKind::TouchpadHold { fingers: 1 }),
            (Phase::Begin, GestureKind::TouchpadHold { fingers: 2 }),
            (cancelled, GestureKind::TouchpadHold { fingers: 2 }),
            (Phase::Begin, GestureKind::TouchpadHold { fingers: 3 }),
            (cancelled, GestureKind::TouchpadHold { fingers: 3 }),
            // Offsets -3, -6: recognised at the second update.
            (Phase::Begin, swipe),
            (Phase::Update, swipe),
            (Phase::End { cancelled: false }, swipe),
        ]
    );
}

// ---------------------------------------------------------------------------
// Lifetime rules

#[test]
fn begin_while_active_ends_the_active_gesture_cancelled() {
    // A hold, then a swipe begin without the hold's end: the hold ends
    // cancelled at the swipe begin's time.
    let events = parse_fixture(
        "0 hold-begin 3\n50 swipe-begin 3\n60 swipe-update 3 0 5\n70 swipe-end 3 0\n",
    );
    let all = run(&events);
    assert_lifetimes(&all);
    assert_eq!(all[1].phase, Phase::End { cancelled: true });
    assert_eq!(all[1].kind, GestureKind::TouchpadHold { fingers: 3 });
    assert_eq!(all[1].time, ms(50));
    assert_eq!(all[2].phase, Phase::Begin);
}

#[test]
fn begin_while_pending_forgets_the_pending_gesture() {
    // A pending swipe (offset 3), then a pinch begin: the swipe's offset
    // does not carry over, and nothing is emitted for it.
    let events = parse_fixture(
        "0 swipe-begin 3\n10 swipe-update 3 3 0\n20 pinch-begin 3\n\
         30 pinch-update 3 1 0 1.2 0\n40 swipe-update 3 10 0\n50 pinch-end 3 0\n",
    );
    let all = run(&events);
    assert_lifetimes(&all);
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].offset, Vec2::new(1.0, 0.0));
    assert!(matches!(all[0].kind, GestureKind::TouchpadPinch { .. }));
    // The stray swipe update changed nothing.
    assert_eq!(all[1].offset, Vec2::new(1.0, 0.0));
}

#[test]
fn events_without_a_begin_or_of_another_type_are_ignored() {
    let events = parse_fixture(
        "0 swipe-update 3 10 0\n10 swipe-end 3 0\n20 pinch-update 2 0 0 0.5 0\n\
         30 hold-end 1 0\n",
    );
    let mut recognizer = TouchpadRecognizer::new(TouchpadConfig::default());
    let all: Vec<GestureEvent> = run_steps(&mut recognizer, &events)
        .into_iter()
        .flatten()
        .collect();
    assert!(all.is_empty());
    assert!(!recognizer.pending());

    // A swipe under way ignores pinch and hold events, and a pinch end does
    // not end it.
    let events = parse_fixture(
        "0 swipe-begin 3\n10 swipe-update 3 6 0\n20 pinch-update 3 0 0 0.5 0\n\
         30 pinch-end 3 0\n40 hold-end 3 1\n50 swipe-update 3 1 0\n60 swipe-end 3 0\n",
    );
    let all = run(&events);
    assert_lifetimes(&all);
    let phases: Vec<Phase> = all.iter().map(|e| e.phase).collect();
    assert_eq!(
        phases,
        vec![Phase::Begin, Phase::Update, Phase::End { cancelled: false }]
    );
    assert_eq!(all[1].offset, Vec2::new(7.0, 0.0));
    assert_eq!(all[1].scale, 1.0);
}

#[test]
fn reset_ends_the_active_gesture_cancelled() {
    let events = parse_fixture("0 swipe-begin 3\n10 swipe-update 3 0 6\n20 swipe-update 3 0 6\n");
    let mut recognizer = TouchpadRecognizer::new(TouchpadConfig::default());
    let mut out: Vec<GestureEvent> = run_steps(&mut recognizer, &events)
        .into_iter()
        .flatten()
        .collect();
    let id = recognizer.active().expect("recognised");
    recognizer.reset(ms(25), &mut out);
    assert_eq!(recognizer.active(), None);
    assert!(!recognizer.pending());
    let end = out.last().unwrap();
    assert_eq!(end.id, id);
    assert_eq!(end.phase, Phase::End { cancelled: true });
    assert_eq!(end.time, ms(25));
    assert_lifetimes(&out);

    // The libinput gesture is forgotten: its later events do nothing.
    let mut more = Vec::new();
    recognizer.handle(
        &TouchpadEvent::SwipeEnd {
            time: ms(30),
            fingers: 3,
            cancelled: false,
        },
        &mut more,
    );
    assert!(more.is_empty());

    // A pending gesture is forgotten silently.
    let mut out = Vec::new();
    recognizer.handle(
        &TouchpadEvent::SwipeBegin {
            time: ms(40),
            fingers: 3,
        },
        &mut out,
    );
    assert!(recognizer.pending());
    recognizer.reset(ms(45), &mut out);
    assert!(out.is_empty());
    assert!(!recognizer.pending());
    // Reset without anything under way does nothing.
    recognizer.reset(ms(50), &mut out);
    assert!(out.is_empty());
}

#[test]
fn set_config_applies_from_the_next_begin() {
    let mut recognizer = TouchpadRecognizer::new(TouchpadConfig::default());
    let mut out = Vec::new();
    recognizer.handle(
        &TouchpadEvent::SwipeBegin {
            time: ms(0),
            fingers: 3,
        },
        &mut out,
    );
    let strict = TouchpadConfig {
        swipe_threshold: 20.0,
        ..TouchpadConfig::default()
    };
    recognizer.set_config(strict);
    assert_eq!(*recognizer.config(), strict);
    // The gesture under way keeps the threshold of 5.
    recognizer.handle(
        &TouchpadEvent::SwipeUpdate {
            time: ms(10),
            fingers: 3,
            delta: Vec2::new(6.0, 0.0),
            unaccelerated: Vec2::new(6.0, 0.0),
        },
        &mut out,
    );
    assert_eq!(out.len(), 1);
    recognizer.handle(
        &TouchpadEvent::SwipeEnd {
            time: ms(20),
            fingers: 3,
            cancelled: false,
        },
        &mut out,
    );
    assert_eq!(out.len(), 2);

    // The next one needs 20.
    out.clear();
    let events = parse_fixture(
        "30 swipe-begin 3\n40 swipe-update 3 6 0\n50 swipe-update 3 6 0\n\
         60 swipe-update 3 6 0\n70 swipe-update 3 6 0\n80 swipe-end 3 0\n",
    );
    let steps = run_steps(&mut recognizer, &events);
    assert!(steps[..4].iter().all(Vec::is_empty));
    assert_eq!(steps[4][0].phase, Phase::Begin);
    assert_eq!(steps[4][0].offset, Vec2::new(24.0, 0.0));
}

#[test]
fn default_config_matches_the_contract() {
    let config = TouchpadConfig::default();
    assert_eq!(config.swipe_threshold, 5.0);
    assert_eq!(config.pinch_threshold, 0.1);
    assert_eq!(config.max_velocity, 8000.0);
}

#[test]
fn recogniser_types_are_send_and_sync() {
    fn check<T: Send + Sync>() {}
    check::<TouchpadRecognizer>();
    check::<TouchpadConfig>();
}
