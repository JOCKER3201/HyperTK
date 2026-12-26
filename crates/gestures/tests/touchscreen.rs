// HyperTK, no upstream counterpart: tests of the touchscreen recogniser.
//
// Expected values come from HyperDE's patches of Hyprland 0.57.2 (0001: the
// long press of 500 ms and 10 px; 0004: the bottom zone of 32, the slop of
// 8, the fast zone and its 30 ms, the direction rules, the second finger),
// from the contract's zones (docs/api/hypertk-gestures.md section 5.2:
// Android's 24 dp status bar and 30 dp back gesture inset), from libinput's
// documented gesture lifetime (a finger added ends a gesture cancelled), from
// NEXT-CHANGES entries 7, 19, 20 and 21 (the fixtures in
// tests/fixtures/touchscreen) and from the QML shell's gesture.js (the
// navigation outcomes). Runs at 1 px per dp and at a phone's density
// (1080×2400 at 2.625), where every threshold scales.

use std::time::Duration;

use hypertk_gestures::{
    Direction, Edge, GestureEvent, GestureKind, NavigationContext, NavigationOutcome, OutputInfo,
    Phase, PinchDirection, TouchConfig, TouchEvent, TouchscreenRecognizer, Vec2,
};

fn ms(t: u64) -> Duration {
    Duration::from_millis(t)
}

/// A recogniser and the events it emitted, driven in dp: positions given to
/// its helpers are in dp and converted to the output's logical pixels.
struct Rig {
    recognizer: TouchscreenRecognizer,
    out: Vec<GestureEvent>,
    px: f64,
    size: Vec2,
}

impl Rig {
    fn new(output: OutputInfo) -> Rig {
        Rig::with_config(output, TouchConfig::default())
    }

    fn with_config(output: OutputInfo, config: TouchConfig) -> Rig {
        Rig {
            recognizer: TouchscreenRecognizer::new(config, output),
            out: Vec::new(),
            px: output.px_per_dp,
            size: output.size,
        }
    }

    /// The output's size in dp.
    fn size_dp(&self) -> Vec2 {
        self.size * (1.0 / self.px)
    }

    fn px(&self, dp: Vec2) -> Vec2 {
        dp * self.px
    }

    fn down(&mut self, t: u64, slot: i32, dp: Vec2) {
        let event = TouchEvent::Down {
            time: ms(t),
            slot,
            position: self.px(dp),
        };
        self.recognizer.handle(&event, &mut self.out);
        self.recognizer
            .handle(&TouchEvent::Frame { time: ms(t) }, &mut self.out);
    }

    fn motion(&mut self, t: u64, slot: i32, dp: Vec2) {
        let event = TouchEvent::Motion {
            time: ms(t),
            slot,
            position: self.px(dp),
        };
        self.recognizer.handle(&event, &mut self.out);
        self.recognizer
            .handle(&TouchEvent::Frame { time: ms(t) }, &mut self.out);
    }

    /// Several fingers' motions closed by one frame.
    fn motions(&mut self, t: u64, fingers: &[(i32, Vec2)]) {
        for &(slot, dp) in fingers {
            let event = TouchEvent::Motion {
                time: ms(t),
                slot,
                position: self.px(dp),
            };
            self.recognizer.handle(&event, &mut self.out);
        }
        self.recognizer
            .handle(&TouchEvent::Frame { time: ms(t) }, &mut self.out);
    }

    fn up(&mut self, t: u64, slot: i32) {
        self.recognizer
            .handle(&TouchEvent::Up { time: ms(t), slot }, &mut self.out);
        self.recognizer
            .handle(&TouchEvent::Frame { time: ms(t) }, &mut self.out);
    }

    fn cancel(&mut self, t: u64, slot: i32) {
        self.recognizer
            .handle(&TouchEvent::Cancel { time: ms(t), slot }, &mut self.out);
        self.recognizer
            .handle(&TouchEvent::Frame { time: ms(t) }, &mut self.out);
    }

    fn time(&mut self, t: u64) {
        self.recognizer.on_time(ms(t), &mut self.out);
    }

    fn take(&mut self) -> Vec<GestureEvent> {
        std::mem::take(&mut self.out)
    }
}

fn outputs() -> [OutputInfo; 2] {
    [
        OutputInfo::new(Vec2::new(1920.0, 1080.0), 1.0),
        OutputInfo::new(Vec2::new(1080.0, 2400.0), 2.625),
    ]
}

fn v(x: f64, y: f64) -> Vec2 {
    Vec2::new(x, y)
}

fn close(a: Vec2, b: Vec2) -> bool {
    (a - b).length() < 1e-6
}

/// Checks the event stream's invariants: one gesture, one begin first, one
/// end last, the same id and kind throughout.
fn check_one_gesture(events: &[GestureEvent]) {
    assert!(!events.is_empty());
    assert_eq!(events[0].phase, Phase::Begin);
    assert!(events.last().unwrap().phase.is_end());
    let (id, kind) = (events[0].id, events[0].kind);
    for (i, e) in events.iter().enumerate() {
        assert_eq!(e.id, id);
        assert_eq!(e.kind, kind);
        if i > 0 && i + 1 < events.len() {
            assert_eq!(e.phase, Phase::Update);
            assert!(e.slots.is_empty());
        }
    }
}

// ---- patch 0004: the bottom edge ----

#[test]
fn bottom_swipe_begins_past_the_slop() {
    for output in outputs() {
        for cancelled in [false, true] {
            let mut rig = Rig::new(output);
            let h = rig.size_dp().y;
            let down = v(300.0, h - 20.0);
            rig.down(0, 4, down);
            rig.motion(16, 4, v(300.0, h - 25.0));
            assert!(rig.out.is_empty(), "5 dp up is within the slop");
            rig.motion(32, 4, v(300.0, h - 30.0));
            assert_eq!(rig.out.len(), 1);
            let begin = &rig.out[0];
            assert_eq!(begin.phase, Phase::Begin);
            assert_eq!(begin.kind, GestureKind::EdgeSwipe { edge: Edge::Bottom });
            assert_eq!(begin.slots, vec![4]);
            assert_eq!(begin.time, ms(32));
            assert!(close(begin.origin, rig.px(down)));
            assert!(close(begin.offset, rig.px(v(0.0, -10.0))));
            assert_eq!(begin.delta, begin.offset);
            assert!(begin.navigation.is_some());
            rig.motion(48, 4, v(300.0, h - 60.0));
            let update = rig.out.last().unwrap();
            assert_eq!(update.phase, Phase::Update);
            assert!(close(update.delta, rig.px(v(0.0, -30.0))));
            assert!(close(update.offset, rig.px(v(0.0, -40.0))));
            if cancelled {
                rig.cancel(64, 4);
            } else {
                rig.up(64, 4);
            }
            let events = rig.take();
            check_one_gesture(&events);
            assert_eq!(events.last().unwrap().phase, Phase::End { cancelled });
            assert!(rig.recognizer.is_idle());
        }
    }
}

#[test]
fn down_into_the_edge_leaves_the_touch_to_the_client() {
    for output in outputs() {
        let mut rig = Rig::new(output);
        let h = rig.size_dp().y;
        rig.down(0, 0, v(300.0, h - 20.0));
        rig.motion(16, 0, v(302.0, h - 10.0));
        // Later moves up do not bring the swipe back in this sequence.
        rig.motion(32, 0, v(302.0, h - 200.0));
        rig.motion(48, 0, v(302.0, h - 400.0));
        rig.up(64, 0);
        assert!(rig.out.is_empty(), "{:?}", rig.out);
    }
}

#[test]
fn a_second_finger_before_the_slop_leaves_the_touch_to_the_client() {
    for output in outputs() {
        let mut rig = Rig::new(output);
        let h = rig.size_dp().y;
        rig.down(0, 0, v(300.0, h - 20.0));
        rig.down(10, 1, v(500.0, h / 2.0));
        rig.motion(16, 0, v(300.0, h - 100.0));
        rig.up(32, 0);
        rig.up(40, 1);
        // No edge swipe (the moving finger may make a two-finger pinch).
        assert!(
            rig.out
                .iter()
                .all(|e| !matches!(e.kind, GestureKind::EdgeSwipe { .. })),
            "{:?}",
            rig.out
        );
    }
}

#[test]
fn a_second_finger_after_the_start_is_ignored() {
    for output in outputs() {
        let mut rig = Rig::new(output);
        let h = rig.size_dp().y;
        rig.down(0, 0, v(300.0, h - 20.0));
        rig.motion(16, 0, v(300.0, h - 40.0));
        rig.down(20, 1, v(500.0, h / 2.0));
        rig.down(22, 2, v(600.0, h / 2.0));
        rig.motions(
            32,
            &[
                (0, v(300.0, h - 80.0)),
                (1, v(500.0, h / 2.0 - 40.0)),
                (2, v(600.0, h / 2.0 - 40.0)),
            ],
        );
        rig.up(48, 0);
        rig.motions(
            64,
            &[
                (1, v(500.0, h / 2.0 - 140.0)),
                (2, v(700.0, h / 2.0 - 140.0)),
            ],
        );
        rig.up(80, 1);
        rig.up(80, 2);
        let events = rig.take();
        check_one_gesture(&events);
        assert_eq!(events.len(), 3);
        assert_eq!(
            events[0].kind,
            GestureKind::EdgeSwipe { edge: Edge::Bottom }
        );
        assert_eq!(events[2].phase, Phase::End { cancelled: false });
    }
}

fn fast_config() -> TouchConfig {
    let mut config = TouchConfig::default();
    config.edges.bottom.fast_zone_dp = 144.0;
    config
}

#[test]
fn the_fast_zone_takes_only_a_finger_that_comes_in_moving() {
    for output in outputs() {
        // (0, −20) at +20 ms: a swipe.
        let mut rig = Rig::with_config(output, fast_config());
        let h = rig.size_dp().y;
        rig.down(0, 0, v(300.0, h - 100.0));
        rig.motion(20, 0, v(300.0, h - 120.0));
        assert_eq!(rig.out.len(), 1);
        assert_eq!(
            rig.out[0].kind,
            GestureKind::EdgeSwipe { edge: Edge::Bottom }
        );
        rig.up(30, 0);

        // The same at +40 ms: too late.
        let mut rig = Rig::with_config(output, fast_config());
        rig.down(0, 0, v(300.0, h - 100.0));
        rig.motion(40, 0, v(300.0, h - 120.0));
        rig.up(60, 0);
        assert!(rig.out.is_empty());

        // (30, −10): more along the edge than up.
        let mut rig = Rig::with_config(output, fast_config());
        rig.down(0, 0, v(300.0, h - 100.0));
        rig.motion(20, 0, v(330.0, h - 110.0));
        rig.up(40, 0);
        assert!(rig.out.is_empty());

        // Resting within the slop past 30 ms, then moving up quickly.
        let mut rig = Rig::with_config(output, fast_config());
        rig.down(0, 0, v(300.0, h - 100.0));
        rig.motion(35, 0, v(300.0, h - 102.0));
        rig.motion(45, 0, v(300.0, h - 160.0));
        rig.up(60, 0);
        assert!(rig.out.is_empty());

        // Beyond the fast zone: nothing at all.
        let mut rig = Rig::with_config(output, fast_config());
        rig.down(0, 0, v(300.0, h - 150.0));
        rig.motion(10, 0, v(300.0, h - 200.0));
        rig.up(20, 0);
        assert!(rig.out.is_empty());
    }
}

// ---- the other edges ----

/// Puts a finger down at `down` (dp), moves it by `by` (dp) and lifts it;
/// returns the edge of the swipe, if one began.
fn edge_of(output: OutputInfo, config: TouchConfig, down: Vec2, by: Vec2) -> Option<Edge> {
    let mut rig = Rig::with_config(output, config);
    rig.down(0, 0, down);
    rig.motion(16, 0, down + by);
    rig.up(32, 0);
    let events = rig.take();
    if events.is_empty() {
        return None;
    }
    check_one_gesture(&events);
    match events[0].kind {
        GestureKind::EdgeSwipe { edge } => Some(edge),
        other => panic!("{other:?}"),
    }
}

#[test]
fn edges_and_their_directions() {
    for output in outputs() {
        let c = TouchConfig::default();
        let s = output.size * (1.0 / output.px_per_dp);
        // Bottom: along the edge too.
        assert_eq!(
            edge_of(output, c, v(300.0, s.y - 10.0), v(20.0, -2.0)),
            Some(Edge::Bottom)
        );
        // Top: inward only (24 dp).
        assert_eq!(edge_of(output, c, v(300.0, 10.0), v(20.0, 2.0)), None);
        assert_eq!(
            edge_of(output, c, v(300.0, 10.0), v(2.0, 20.0)),
            Some(Edge::Top)
        );
        assert_eq!(
            edge_of(output, c, v(300.0, 23.0), v(2.0, 20.0)),
            Some(Edge::Top)
        );
        assert_eq!(edge_of(output, c, v(300.0, 26.0), v(2.0, 20.0)), None);
        // Left and right: inward only (30 dp).
        assert_eq!(
            edge_of(output, c, v(5.0, 300.0), v(20.0, 2.0)),
            Some(Edge::Left)
        );
        assert_eq!(edge_of(output, c, v(5.0, 300.0), v(2.0, 20.0)), None);
        assert_eq!(
            edge_of(output, c, v(29.0, 300.0), v(20.0, -5.0)),
            Some(Edge::Left)
        );
        assert_eq!(
            edge_of(output, c, v(s.x - 5.0, 300.0), v(-20.0, 2.0)),
            Some(Edge::Right)
        );
        assert_eq!(edge_of(output, c, v(s.x - 5.0, 300.0), v(20.0, 2.0)), None);
        // Out of every zone.
        assert_eq!(edge_of(output, c, v(300.0, 300.0), v(0.0, -50.0)), None);
        // Corners: the nearest edge; ties in Bottom, Top, Left, Right order.
        assert_eq!(
            edge_of(output, c, v(5.0, 5.0), v(2.0, 20.0)),
            Some(Edge::Top)
        );
        assert_eq!(edge_of(output, c, v(5.0, 5.0), v(20.0, 2.0)), None);
        assert_eq!(
            edge_of(output, c, v(3.0, 10.0), v(20.0, 2.0)),
            Some(Edge::Left)
        );
        assert_eq!(
            edge_of(output, c, v(5.0, s.y - 5.0), v(20.0, 2.0)),
            Some(Edge::Bottom)
        );
        assert_eq!(
            edge_of(output, c, v(s.x - 5.0, s.y - 5.0), v(-20.0, -2.0)),
            Some(Edge::Bottom)
        );
        // A disabled edge.
        let mut no_top = c;
        no_top.edges.top.enabled = false;
        assert_eq!(edge_of(output, no_top, v(300.0, 10.0), v(2.0, 20.0)), None);
        // Only the bottom edge's swipes carry the navigation state.
        let mut rig = Rig::new(output);
        rig.down(0, 0, v(5.0, 300.0));
        rig.motion(16, 0, v(40.0, 300.0));
        assert!(rig.out[0].navigation.is_none());
    }
}

#[test]
fn dragging_blocks_edge_swipes() {
    for output in outputs() {
        let mut rig = Rig::new(output);
        rig.recognizer.set_dragging(true);
        let h = rig.size_dp().y;
        rig.down(0, 0, v(300.0, h - 10.0));
        rig.motion(16, 0, v(300.0, h - 60.0));
        rig.up(32, 0);
        assert!(rig.out.is_empty());
        rig.recognizer.set_dragging(false);
        rig.down(100, 0, v(300.0, h - 10.0));
        rig.motion(116, 0, v(300.0, h - 60.0));
        assert_eq!(rig.out.len(), 1);
    }
}

#[test]
fn a_locked_session_still_swipes() {
    let output = outputs()[0];
    let mut rig = Rig::new(output);
    rig.recognizer.set_locked(true);
    rig.down(0, 0, v(300.0, 1070.0));
    rig.motion(16, 0, v(300.0, 1000.0));
    assert_eq!(rig.out.len(), 1);
}

// ---- long press: patch 0001 ----

#[test]
fn long_press_fires_at_its_deadline_at_the_down_point() {
    for output in outputs() {
        let mut rig = Rig::new(output);
        rig.down(100, 7, v(300.0, 300.0));
        assert_eq!(rig.recognizer.next_deadline(), Some(ms(600)));
        // Within the slop: 10 dp is not farther than 10.
        rig.motion(200, 7, v(310.0, 300.0));
        rig.time(599);
        assert!(rig.out.is_empty());
        rig.time(600);
        assert_eq!(rig.out.len(), 1);
        let begin = &rig.out[0];
        assert_eq!(begin.kind, GestureKind::LongPress);
        assert_eq!(begin.phase, Phase::Begin);
        assert_eq!(begin.time, ms(600));
        assert_eq!(begin.slots, vec![7]);
        assert!(close(begin.origin, rig.px(v(300.0, 300.0))));
        assert!(close(begin.position, begin.origin));
        assert_eq!(begin.offset, Vec2::ZERO);
        assert_eq!(begin.velocity, Vec2::ZERO);
        assert!(begin.navigation.is_none());
        assert_eq!(rig.recognizer.next_deadline(), None);
        rig.motion(700, 7, v(400.0, 300.0));
        assert_eq!(rig.out.last().unwrap().phase, Phase::Update);
        assert!(close(rig.out.last().unwrap().offset, rig.px(v(100.0, 0.0))));
        // Other fingers are ignored.
        rig.down(710, 1, v(800.0, 300.0));
        rig.motions(720, &[(1, v(800.0, 200.0)), (7, v(400.0, 300.0))]);
        rig.up(730, 1);
        rig.up(800, 7);
        let events = rig.take();
        check_one_gesture(&events);
        assert_eq!(
            events.last().unwrap().phase,
            Phase::End { cancelled: false }
        );
    }
}

#[test]
fn handle_fires_a_passed_long_press_first() {
    let mut rig = Rig::new(outputs()[0]);
    rig.down(0, 0, v(300.0, 300.0));
    rig.cancel(900, 0);
    let events = rig.take();
    check_one_gesture(&events);
    assert_eq!(events[0].time, ms(500));
    assert_eq!(events[1].phase, Phase::End { cancelled: true });
    assert_eq!(events[1].time, ms(900));
}

#[test]
fn long_press_is_dropped() {
    for output in outputs() {
        // A move of 11 dp.
        let mut rig = Rig::new(output);
        rig.down(0, 0, v(300.0, 300.0));
        rig.motion(100, 0, v(311.0, 300.0));
        rig.motion(200, 0, v(300.0, 300.0));
        rig.time(1000);
        assert!(rig.out.is_empty());
        assert_eq!(rig.recognizer.next_deadline(), None);

        // A second finger (also after it lifts again).
        let mut rig = Rig::new(output);
        rig.down(0, 0, v(300.0, 300.0));
        rig.down(100, 1, v(600.0, 300.0));
        rig.up(150, 1);
        rig.time(1000);
        assert!(rig.out.is_empty());

        // cancel_long_press (the shell's KeepTouch).
        let mut rig = Rig::new(output);
        rig.down(0, 0, v(300.0, 300.0));
        assert!(rig.recognizer.cancel_long_press());
        assert!(!rig.recognizer.cancel_long_press());
        rig.time(1000);
        assert!(rig.out.is_empty());

        // Locked before the finger goes down, and while it rests.
        let mut rig = Rig::new(output);
        rig.recognizer.set_locked(true);
        rig.down(0, 0, v(300.0, 300.0));
        rig.time(1000);
        assert!(rig.out.is_empty());
        let mut rig = Rig::new(output);
        rig.down(0, 0, v(300.0, 300.0));
        rig.recognizer.set_locked(true);
        rig.recognizer.set_locked(false);
        rig.time(1000);
        assert!(rig.out.is_empty());

        // An up before the deadline.
        let mut rig = Rig::new(output);
        rig.down(0, 0, v(300.0, 300.0));
        rig.up(499, 0);
        rig.time(1000);
        assert!(rig.out.is_empty());

        // Dragging at the deadline.
        let mut rig = Rig::new(output);
        rig.down(0, 0, v(300.0, 300.0));
        rig.recognizer.set_dragging(true);
        rig.time(1000);
        assert!(rig.out.is_empty());
        rig.recognizer.set_dragging(false);
        rig.time(2000);
        assert!(rig.out.is_empty());
    }
}

#[test]
fn no_long_press_in_an_edge_zone() {
    for output in outputs() {
        let mut rig = Rig::new(output);
        let h = rig.size_dp().y;
        rig.down(0, 0, v(300.0, h - 20.0));
        assert_eq!(rig.recognizer.next_deadline(), None);
        rig.time(2000);
        rig.up(2000, 0);
        assert!(rig.out.is_empty());
        // The side zones too.
        let mut rig = Rig::new(output);
        rig.down(0, 0, v(10.0, 300.0));
        rig.time(2000);
        assert!(rig.out.is_empty());
    }
}

#[test]
fn a_long_press_in_the_fast_zone_fires_and_no_swipe_follows() {
    for output in outputs() {
        let mut rig = Rig::with_config(output, fast_config());
        let h = rig.size_dp().y;
        rig.down(0, 0, v(300.0, h - 100.0));
        rig.time(500);
        assert_eq!(rig.out.len(), 1);
        assert_eq!(rig.out[0].kind, GestureKind::LongPress);
        rig.motion(510, 0, v(300.0, h - 200.0));
        rig.up(520, 0);
        let events = rig.take();
        check_one_gesture(&events);
        assert!(events.iter().all(|e| e.kind == GestureKind::LongPress));
    }
}

#[test]
fn an_edge_swipe_drops_the_long_press_of_its_finger() {
    let output = outputs()[0];
    let mut rig = Rig::with_config(output, fast_config());
    rig.down(0, 0, v(300.0, 980.0));
    assert_eq!(rig.recognizer.next_deadline(), Some(ms(500)));
    rig.motion(20, 0, v(300.0, 950.0));
    assert_eq!(rig.out.len(), 1);
    // Only the navigation pause is left to wait for.
    assert_eq!(rig.recognizer.next_deadline(), Some(ms(320)));
    rig.motion(40, 0, v(300.0, 900.0));
    rig.time(1000);
    rig.up(1000, 0);
    let events = rig.take();
    check_one_gesture(&events);
    assert!(
        events
            .iter()
            .all(|e| e.kind == GestureKind::EdgeSwipe { edge: Edge::Bottom })
    );
}

// ---- multi-finger swipes and pinches ----

#[test]
fn three_fingers_swipe_up() {
    for output in outputs() {
        let mut rig = Rig::new(output);
        let xs = [400.0, 500.0, 600.0];
        for (slot, x) in xs.iter().enumerate() {
            rig.down(0, slot as i32 + 10, v(*x, 600.0));
        }
        for i in 1..=3u32 {
            let y = 600.0 - 10.0 * f64::from(i);
            let fingers: Vec<(i32, Vec2)> = xs
                .iter()
                .enumerate()
                .map(|(slot, x)| (slot as i32 + 10, v(*x, y)))
                .collect();
            rig.motions(u64::from(i) * 10, &fingers);
        }
        let begin = rig.out[0].clone();
        assert_eq!(
            begin.kind,
            GestureKind::TouchSwipe {
                fingers: 3,
                direction: Direction::Up
            }
        );
        assert_eq!(begin.slots, vec![10, 11, 12]);
        assert_eq!(begin.time, ms(10));
        assert!(close(begin.origin, rig.px(v(500.0, 600.0))));
        assert!(close(begin.offset, rig.px(v(0.0, -10.0))));
        assert_eq!(begin.scale, 1.0);
        assert_eq!(begin.angle, 0.0);
        assert_eq!(rig.out.len(), 3);
        assert!(close(rig.out[2].offset, rig.px(v(0.0, -30.0))));
        assert!(close(rig.out[2].delta, rig.px(v(0.0, -10.0))));
        rig.up(40, 11);
        // Nothing more starts until every finger is up.
        rig.motions(50, &[(10, v(400.0, 400.0)), (12, v(600.0, 400.0))]);
        rig.motions(60, &[(10, v(300.0, 400.0)), (12, v(700.0, 400.0))]);
        rig.up(70, 10);
        rig.up(70, 12);
        let events = rig.take();
        check_one_gesture(&events);
        assert_eq!(
            events.last().unwrap().phase,
            Phase::End { cancelled: false }
        );
        assert_eq!(events.last().unwrap().time, ms(40));
        assert!(rig.recognizer.is_idle());
    }
}

#[test]
fn two_fingers_moving_together_are_no_gesture() {
    for output in outputs() {
        let mut rig = Rig::new(output);
        rig.down(0, 0, v(400.0, 600.0));
        rig.down(0, 1, v(500.0, 600.0));
        for i in 1..=10u64 {
            let y = 600.0 - 20.0 * i as f64;
            rig.motions(i * 10, &[(0, v(400.0, y)), (1, v(500.0, y))]);
        }
        rig.up(200, 0);
        rig.up(200, 1);
        assert!(rig.out.is_empty(), "{:?}", rig.out);
    }
}

#[test]
fn two_fingers_spreading_pinch_out() {
    for output in outputs() {
        let mut rig = Rig::new(output);
        rig.down(0, 0, v(400.0, 600.0));
        rig.down(0, 1, v(600.0, 600.0));
        // 8 dp each: a span change of 8, within twice the slop (16).
        rig.motions(10, &[(0, v(392.0, 600.0)), (1, v(608.0, 600.0))]);
        assert!(rig.out.is_empty());
        // 20 dp each: the span goes from 100 to 120.
        rig.motions(20, &[(0, v(380.0, 600.0)), (1, v(620.0, 600.0))]);
        assert_eq!(rig.out.len(), 1);
        let begin = &rig.out[0];
        assert_eq!(
            begin.kind,
            GestureKind::TouchPinch {
                fingers: 2,
                direction: PinchDirection::Out
            }
        );
        assert_eq!(begin.slots, vec![0, 1]);
        assert!((begin.scale - 1.2).abs() < 1e-9, "{}", begin.scale);
        assert!(begin.angle.abs() < 1e-9);
        assert!(close(begin.origin, rig.px(v(500.0, 600.0))));
        rig.up(30, 1);
        let events = rig.take();
        check_one_gesture(&events);
        assert_eq!(
            events.last().unwrap().phase,
            Phase::End { cancelled: false }
        );
    }
}

#[test]
fn two_fingers_closing_pinch_in() {
    for output in outputs() {
        let mut rig = Rig::new(output);
        rig.down(0, 0, v(400.0, 600.0));
        rig.down(0, 1, v(600.0, 600.0));
        rig.motions(10, &[(0, v(450.0, 600.0)), (1, v(550.0, 600.0))]);
        assert_eq!(
            rig.out[0].kind,
            GestureKind::TouchPinch {
                fingers: 2,
                direction: PinchDirection::In
            }
        );
        assert!((rig.out[0].scale - 0.5).abs() < 1e-9);
    }
}

#[test]
fn a_quarter_turn_is_ninety_degrees() {
    for output in outputs() {
        let mut rig = Rig::new(output);
        // Slot 0 left of slot 1; spread first so the pinch begins.
        rig.down(0, 0, v(450.0, 600.0));
        rig.down(0, 1, v(550.0, 600.0));
        rig.motions(10, &[(0, v(400.0, 600.0)), (1, v(600.0, 600.0))]);
        assert_eq!(rig.out.len(), 1);
        // Turn the pair clockwise on screen (y down) in steps of 10 degrees.
        let c = v(500.0, 600.0);
        for step in 1..=9 {
            let a = f64::from(step * 10).to_radians();
            let r = v(100.0 * a.cos(), 100.0 * a.sin());
            rig.motions(10 + u64::from(step as u32) * 10, &[(0, c - r), (1, c + r)]);
        }
        let last = rig.out.last().unwrap();
        assert!((last.angle - 90.0).abs() < 1e-6, "{}", last.angle);
        assert!((last.scale - 2.0).abs() < 1e-6, "{}", last.scale);
        // Three quarters more, past the wrap of atan2: unwrapped.
        for step in 10..=36 {
            let a = f64::from(step * 10).to_radians();
            let r = v(100.0 * a.cos(), 100.0 * a.sin());
            rig.motions(10 + step as u64 * 10, &[(0, c - r), (1, c + r)]);
        }
        assert!((rig.out.last().unwrap().angle - 360.0).abs() < 1e-6);
    }
}

#[test]
fn a_fourth_finger_ends_the_swipe_cancelled() {
    for output in outputs() {
        let mut rig = Rig::new(output);
        let xs = [400.0, 500.0, 600.0];
        for (slot, x) in xs.iter().enumerate() {
            rig.down(0, slot as i32, v(*x, 600.0));
        }
        let at = |y: f64| -> Vec<(i32, Vec2)> {
            xs.iter()
                .enumerate()
                .map(|(slot, x)| (slot as i32, v(*x, y)))
                .collect()
        };
        rig.motions(10, &at(580.0));
        assert_eq!(rig.out.len(), 1);
        rig.down(20, 3, v(700.0, 580.0));
        let events = rig.take();
        check_one_gesture(&events);
        assert_eq!(events.last().unwrap().phase, Phase::End { cancelled: true });
        assert_eq!(events.last().unwrap().time, ms(20));
        // A new baseline with all four: a four-finger swipe.
        let mut four = at(560.0);
        four.push((3, v(700.0, 560.0)));
        rig.motions(30, &four);
        let begin = &rig.out[0];
        assert_eq!(
            begin.kind,
            GestureKind::TouchSwipe {
                fingers: 4,
                direction: Direction::Up
            }
        );
        assert_eq!(begin.slots, vec![0, 1, 2, 3]);
        assert!(close(begin.offset, rig.px(v(0.0, -20.0))));
        assert_ne!(begin.id, events[0].id);
        rig.cancel(40, 2);
        let events = rig.take();
        check_one_gesture(&events);
        assert_eq!(events.last().unwrap().phase, Phase::End { cancelled: true });
    }
}

#[test]
fn fingers_moving_apart_in_different_directions_are_no_swipe() {
    let mut rig = Rig::new(outputs()[0]);
    rig.down(0, 0, v(400.0, 600.0));
    rig.down(0, 1, v(500.0, 600.0));
    rig.down(0, 2, v(600.0, 600.0));
    // The centroid moves up 10, but finger 2 moves down.
    rig.motions(
        10,
        &[
            (0, v(400.0, 580.0)),
            (1, v(500.0, 580.0)),
            (2, v(600.0, 610.0)),
        ],
    );
    assert!(rig.out.is_empty(), "{:?}", rig.out);
}

// ---- velocity ----

#[test]
fn velocity_of_a_swipe_and_of_a_rest() {
    for output in outputs() {
        let px = output.px_per_dp;
        for rest in [false, true] {
            // From the left edge to the right at 1 px per ms, a sample every
            // 10 ms, for 100 ms.
            let mut rig = Rig::new(output);
            let y = 300.0;
            rig.recognizer.handle(
                &TouchEvent::Down {
                    time: ms(0),
                    slot: 0,
                    position: v(5.0, y * px),
                },
                &mut rig.out,
            );
            for i in 1..=10u64 {
                rig.recognizer.handle(
                    &TouchEvent::Motion {
                        time: ms(i * 10),
                        slot: 0,
                        position: v(5.0 + 10.0 * i as f64, y * px),
                    },
                    &mut rig.out,
                );
            }
            let last = rig.out.last().unwrap();
            assert_eq!(last.kind, GestureKind::EdgeSwipe { edge: Edge::Left });
            assert!(
                (last.velocity.x - 1000.0).abs() < 1.0,
                "{:?}",
                last.velocity
            );
            assert!(last.velocity.y.abs() < 1.0);
            let up = if rest { 150 } else { 110 };
            rig.up(up, 0);
            let end = rig.out.last().unwrap();
            assert!(end.phase.is_end());
            if rest {
                assert_eq!(end.velocity, Vec2::ZERO, "a 50 ms rest");
            } else {
                assert!((end.velocity.x - 1000.0).abs() < 1.0);
            }
        }
    }
}

#[test]
fn velocity_is_clamped_to_the_maximum() {
    let output = OutputInfo::new(Vec2::new(4000.0, 1000.0), 1.0);
    let config = TouchConfig {
        max_velocity_dp: 500.0,
        ..TouchConfig::default()
    };
    let mut rig = Rig::with_config(output, config);
    rig.down(0, 0, v(5.0, 300.0));
    for i in 1..=5u64 {
        rig.motion(i * 10, 0, v(5.0 + 50.0 * i as f64, 300.0));
    }
    assert_eq!(rig.out.last().unwrap().velocity.x, 500.0);
}

#[test]
fn velocity_of_a_multi_finger_swipe() {
    let mut rig = Rig::new(outputs()[0]);
    let xs = [400.0, 500.0, 600.0];
    for (slot, x) in xs.iter().enumerate() {
        rig.down(0, slot as i32, v(*x, 600.0));
    }
    for i in 1..=10u64 {
        let y = 600.0 - 10.0 * i as f64;
        let fingers: Vec<(i32, Vec2)> = xs
            .iter()
            .enumerate()
            .map(|(slot, x)| (slot as i32, v(*x, y)))
            .collect();
        rig.motions(i * 10, &fingers);
    }
    let last = rig.out.last().unwrap();
    assert!(
        (last.velocity.y + 1000.0).abs() < 1.0,
        "{:?}",
        last.velocity
    );
    rig.up(200, 0);
    assert_eq!(rig.out.last().unwrap().velocity, Vec2::ZERO);
}

// ---- configuration, reset, ids ----

#[test]
fn config_and_output_apply_from_the_next_first_finger() {
    let output = outputs()[0];
    let mut rig = Rig::new(output);
    rig.down(0, 0, v(300.0, 1075.0));
    let mut off = TouchConfig::default();
    off.edges.bottom.enabled = false;
    rig.recognizer.set_config(off);
    assert_eq!(rig.recognizer.config(), &off);
    rig.motion(16, 0, v(300.0, 1000.0));
    assert_eq!(rig.out.len(), 1, "the sequence keeps its configuration");
    rig.up(32, 0);
    rig.take();
    rig.down(100, 0, v(300.0, 1075.0));
    rig.motion(116, 0, v(300.0, 1000.0));
    assert!(rig.out.is_empty());
    rig.up(132, 0);

    // A new output: the zone is measured from its bottom edge.
    let phone = outputs()[1];
    rig.recognizer.set_config(TouchConfig::default());
    rig.recognizer.set_output(phone);
    assert_eq!(rig.recognizer.output(), phone);
    rig.down(200, 0, v(300.0, 2390.0));
    rig.motion(216, 0, v(300.0, 2300.0));
    assert_eq!(rig.out.len(), 1);
    let state = rig.out[0].navigation.unwrap();
    assert!((state.offset_dp.y + 90.0 / 2.625).abs() < 1e-9);
}

#[test]
fn reset_ends_the_gesture_cancelled() {
    let mut rig = Rig::new(outputs()[0]);
    rig.down(0, 0, v(300.0, 1075.0));
    rig.motion(16, 0, v(300.0, 1000.0));
    assert!(!rig.recognizer.is_idle());
    rig.recognizer.reset(ms(20), &mut rig.out);
    let events = rig.take();
    check_one_gesture(&events);
    assert_eq!(events.last().unwrap().phase, Phase::End { cancelled: true });
    assert_eq!(events.last().unwrap().time, ms(20));
    assert!(rig.recognizer.is_idle());
    assert_eq!(rig.recognizer.next_deadline(), None);
    // Later events of the forgotten finger do nothing.
    rig.motion(30, 0, v(300.0, 900.0));
    rig.up(40, 0);
    assert!(rig.out.is_empty());
    // Reset without a gesture emits nothing.
    rig.down(50, 0, v(300.0, 300.0));
    rig.recognizer.reset(ms(60), &mut rig.out);
    rig.time(1000);
    assert!(rig.out.is_empty());
}

#[test]
fn every_gesture_has_its_own_id() {
    let mut rig = Rig::new(outputs()[0]);
    let mut ids = Vec::new();
    for k in 0..3u64 {
        let t = k * 100;
        rig.down(t, 0, v(300.0, 1075.0));
        rig.motion(t + 16, 0, v(300.0, 1000.0));
        rig.up(t + 32, 0);
        let events = rig.take();
        check_one_gesture(&events);
        assert_ne!(events[0].id.get(), 0);
        ids.push(events[0].id);
    }
    assert!(ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2]);
}

#[test]
fn unknown_slots_are_ignored() {
    let mut rig = Rig::new(outputs()[0]);
    rig.motion(0, 5, v(300.0, 300.0));
    rig.up(10, 5);
    rig.cancel(20, 5);
    assert!(rig.out.is_empty());
    assert!(rig.recognizer.is_idle());
}

// ---- recorded fixtures ----

/// A fixture: its output and its events.
fn fixture(name: &str) -> (OutputInfo, Vec<TouchEvent>) {
    let path = format!(
        "{}/tests/fixtures/touchscreen/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut output = None;
    let mut events = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("# output ") {
            let n: Vec<f64> = rest
                .split_whitespace()
                .map(|s| s.parse().unwrap())
                .collect();
            output = Some(OutputInfo::new(Vec2::new(n[0], n[1]), n[2]));
            continue;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split_whitespace().collect();
        let time = Duration::from_secs_f64(f[0].parse::<f64>().unwrap() / 1000.0);
        let slot = || f[2].parse::<i32>().unwrap();
        let position = || Vec2::new(f[3].parse().unwrap(), f[4].parse().unwrap());
        events.push(match f[1] {
            "down" => TouchEvent::Down {
                time,
                slot: slot(),
                position: position(),
            },
            "motion" => TouchEvent::Motion {
                time,
                slot: slot(),
                position: position(),
            },
            "up" => TouchEvent::Up { time, slot: slot() },
            "cancel" => TouchEvent::Cancel { time, slot: slot() },
            "frame" => TouchEvent::Frame { time },
            other => panic!("{path}: unknown event {other}"),
        });
    }
    (output.expect("an output line"), events)
}

fn play(name: &str) -> (OutputInfo, Vec<GestureEvent>) {
    let (output, events) = fixture(name);
    let mut recognizer = TouchscreenRecognizer::new(TouchConfig::default(), output);
    let mut out = Vec::new();
    for event in &events {
        recognizer.handle(event, &mut out);
    }
    assert!(recognizer.is_idle(), "{name}");
    check_one_gesture(&out);
    (output, out)
}

fn context(output: OutputInfo) -> NavigationContext {
    NavigationContext {
        overview_distance_dp: 450.0,
        overview_open: false,
        screen_height_dp: output.dp(output.size.y),
    }
}

#[test]
fn recorded_quick_swipe_goes_home_without_the_overview() {
    let (output, events) = play("quick-swipe-home.txt");
    assert_eq!(
        events[0].kind,
        GestureKind::EdgeSwipe { edge: Edge::Bottom }
    );
    assert!(events.iter().all(|e| !e.navigation.unwrap().shows_overview));
    let end = events.last().unwrap();
    assert_eq!(end.phase, Phase::End { cancelled: false });
    assert!(close(end.offset, v(0.0, -280.0)));
    assert!(!end.navigation.unwrap().overview_shown);
    assert_eq!(
        end.navigation.unwrap().released(&context(output)),
        NavigationOutcome::Home
    );
}

#[test]
fn recorded_slow_swipe_with_a_rest_keeps_the_overview() {
    let (output, events) = play("slow-swipe-rest.txt");
    let end = events.last().unwrap();
    let state = end.navigation.unwrap();
    assert!(state.overview_shown && state.ever_paused);
    assert!(-state.offset_dp.y > 450.0);
    // The pause came as an update at its deadline, without moving.
    assert!(events.iter().any(|e| e.phase == Phase::Update
        && e.delta == Vec2::ZERO
        && e.navigation.unwrap().paused));
    assert_eq!(state.released(&context(output)), NavigationOutcome::Recents);
}

#[test]
fn recorded_handle_pull_opens_the_overview() {
    let (output, events) = play("handle-pull.txt");
    assert_eq!(
        events[0].kind,
        GestureKind::EdgeSwipe { edge: Edge::Bottom }
    );
    assert!(close(events[0].origin, v(400.0, 1262.0)));
    let state = events.last().unwrap().navigation.unwrap();
    assert!(state.overview_shown);
    assert_eq!(state.released(&context(output)), NavigationOutcome::Recents);
}

#[test]
fn recorded_side_pulls_are_right_edge_swipes() {
    let (_, events) = play("side-pull.txt");
    assert_eq!(events[0].kind, GestureKind::EdgeSwipe { edge: Edge::Right });
    assert!(events[0].navigation.is_none());
    let end = events.last().unwrap();
    assert_eq!(end.phase, Phase::End { cancelled: false });
    assert!(close(end.offset, v(-500.0, 0.0)));
    assert!(end.velocity.x < -1000.0);

    let (_, events) = play("side-pull-short.txt");
    assert_eq!(events[0].kind, GestureKind::EdgeSwipe { edge: Edge::Right });
    let end = events.last().unwrap();
    assert!(close(end.offset, v(-40.0, 0.0)));
    // It rested 136 ms before the lift: no release speed.
    assert_eq!(end.velocity, Vec2::ZERO);
}

#[test]
fn recorded_cancelled_swipe_decides_nothing() {
    let (_, events) = play("cancelled-swipe.txt");
    assert_eq!(
        events[0].kind,
        GestureKind::EdgeSwipe { edge: Edge::Bottom }
    );
    assert_eq!(events.last().unwrap().phase, Phase::End { cancelled: true });
    assert_eq!(
        events.iter().filter(|e| e.phase.is_end()).count(),
        1,
        "one end"
    );
}

#[test]
fn recorded_three_finger_swipe() {
    let (_, events) = play("three-finger-swipe.txt");
    assert_eq!(
        events[0].kind,
        GestureKind::TouchSwipe {
            fingers: 3,
            direction: Direction::Up
        }
    );
    assert_eq!(events[0].slots, vec![0, 1, 2]);
    assert_eq!(events[0].time, ms(10));
    let end = events.last().unwrap();
    assert_eq!(end.phase, Phase::End { cancelled: false });
    assert_eq!(end.time, ms(70));
    assert!(close(end.offset, v(0.0, -60.0)));
}

#[test]
fn recognisers_and_states_are_plain_data() {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<TouchscreenRecognizer>();
    send_sync::<hypertk_gestures::NavigationTracker>();
    send_sync::<hypertk_gestures::NavigationState>();
    send_sync::<GestureEvent>();
}
