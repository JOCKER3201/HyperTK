// HyperTK, no upstream counterpart: the player's clock and frame selection
// (src/player/clock.rs), headless with made-up instants. Expected values
// are computed here with integer arithmetic: frame i of an f fps stream
// starts at floor(i·10⁹/f) ns (`TimeBase::to_nanos` of pts i in a 1/f time
// base), a display refreshing R times per second presents at
// floor(k·10⁹/R) ns, and the frame shown at time t is the last one whose
// start ≤ t.

use std::time::{Duration, Instant};

use hypertk_video::TimeBase;
use hypertk_video::player::{PlaybackClock, StreamTime, frame_at};

fn ns(value: u64) -> Duration {
    Duration::from_nanos(value)
}

#[test]
fn starts_stopped_at_zero() {
    let clock = PlaybackClock::new();
    let now = Instant::now();
    assert!(!clock.is_running());
    assert_eq!(clock.elapsed(now), Duration::ZERO);
    assert_eq!(clock.position(now), StreamTime::default());
    assert_eq!(clock.instant_of(StreamTime::default()), None);
    assert_eq!(clock.loop_duration(), None);
}

#[test]
fn pause_freezes_and_resume_continues() {
    let t0 = Instant::now();
    let mut clock = PlaybackClock::new();
    clock.start(t0);
    assert!(clock.is_running());
    assert_eq!(clock.elapsed(t0 + ns(250_000_000)), ns(250_000_000));
    // Instants before the start count as the start.
    assert_eq!(clock.elapsed(t0), Duration::ZERO);

    clock.pause(t0 + ns(400_000_000));
    assert!(!clock.is_running());
    assert_eq!(clock.elapsed(t0 + ns(900_000_000)), ns(400_000_000));
    assert_eq!(clock.instant_of(StreamTime::default()), None);
    // A second pause changes nothing.
    clock.pause(t0 + ns(950_000_000));
    assert_eq!(clock.elapsed(t0 + ns(990_000_000)), ns(400_000_000));

    clock.resume(t0 + Duration::from_secs(1));
    assert!(clock.is_running());
    assert_eq!(
        clock.elapsed(t0 + Duration::from_secs(1) + ns(100_000_000)),
        ns(500_000_000)
    );
    // Instants before the resume count as the resume.
    assert_eq!(clock.elapsed(t0 + ns(500_000_000)), ns(400_000_000));
    // Resuming a running clock changes nothing.
    clock.resume(t0 + Duration::from_secs(2));
    assert_eq!(
        clock.elapsed(t0 + Duration::from_secs(2)),
        Duration::from_secs(1) + ns(400_000_000)
    );
    // `start` goes back to zero.
    clock.start(t0 + Duration::from_secs(3));
    assert_eq!(clock.elapsed(t0 + Duration::from_secs(3)), Duration::ZERO);
}

#[test]
fn resume_of_a_stopped_clock_does_nothing() {
    let t0 = Instant::now();
    let mut clock = PlaybackClock::new();
    clock.resume(t0);
    assert!(!clock.is_running());
    clock.pause(t0);
    assert!(!clock.is_running());
}

#[test]
fn position_wraps_at_the_loop_duration() {
    let t0 = Instant::now();
    let mut clock = PlaybackClock::new();
    clock.start(t0);
    // Unknown duration: no wrapping.
    assert_eq!(
        clock.position(t0 + Duration::from_secs(7)),
        StreamTime {
            loop_index: 0,
            offset: Duration::from_secs(7)
        }
    );
    // Zero counts as unknown.
    clock.set_loop_duration(Some(Duration::ZERO));
    assert_eq!(clock.loop_duration(), None);
    clock.set_loop_duration(Some(Duration::from_millis(2500)));
    assert_eq!(clock.loop_duration(), Some(Duration::from_millis(2500)));
    assert_eq!(
        clock.position(t0 + Duration::from_secs(7)),
        StreamTime {
            loop_index: 2,
            offset: Duration::from_secs(2)
        }
    );
    assert_eq!(
        clock.position(t0 + Duration::from_millis(5000)),
        StreamTime {
            loop_index: 2,
            offset: Duration::ZERO
        }
    );
    assert_eq!(
        clock.position(t0 + Duration::from_millis(4999)),
        StreamTime {
            loop_index: 1,
            offset: Duration::from_millis(2499)
        }
    );
}

#[test]
fn instant_of_inverts_position() {
    let t0 = Instant::now();
    let mut clock = PlaybackClock::new();
    clock.start(t0);
    let later = StreamTime {
        loop_index: 1,
        offset: ns(1_500),
    };
    // A later loop needs the duration.
    assert_eq!(clock.instant_of(later), None);
    clock.set_loop_duration(Some(Duration::from_secs(2)));
    assert_eq!(
        clock.instant_of(later),
        Some(t0 + Duration::from_secs(2) + ns(1_500))
    );
    // Across a pause: the paused time shifts every instant.
    clock.pause(t0 + Duration::from_secs(1));
    clock.resume(t0 + Duration::from_secs(4));
    assert_eq!(
        clock.instant_of(later),
        Some(t0 + Duration::from_secs(5) + ns(1_500))
    );
    // A time already passed lies before the resume.
    let passed = StreamTime {
        loop_index: 0,
        offset: Duration::from_millis(500),
    };
    assert_eq!(
        clock.instant_of(passed),
        Some(t0 + Duration::from_millis(3500))
    );
    for &(loop_index, offset) in &[(0u64, 1_000_000_000u64), (3, 1_999_999_999), (7, 0)] {
        let time = StreamTime {
            loop_index,
            offset: ns(offset),
        };
        let at = clock.instant_of(time).expect("running");
        assert_eq!(clock.position(at), time);
    }
}

#[test]
fn frame_at_picks_the_last_frame_not_after_the_time() {
    let frames: Vec<StreamTime> = (0..4)
        .map(|i| StreamTime {
            loop_index: 0,
            offset: Duration::from_millis(i * 40),
        })
        .collect();
    let at = |ms: u64| StreamTime {
        loop_index: 0,
        offset: Duration::from_millis(ms),
    };
    assert_eq!(frame_at(&frames, at(0)), Some(0));
    assert_eq!(frame_at(&frames, at(39)), Some(0));
    assert_eq!(frame_at(&frames, at(40)), Some(1));
    assert_eq!(frame_at(&frames, at(1000)), Some(3));
    let later: Vec<StreamTime> = frames
        .iter()
        .map(|t| StreamTime {
            loop_index: 1,
            offset: t.offset,
        })
        .collect();
    assert_eq!(frame_at(&later, at(1000)), None);
    assert_eq!(frame_at(&[], at(0)), None);
}

/// The frame index (counted over every loop) shown at `t` ns of playback
/// for a stream of `frames` frames at `fps`, computed with integers.
fn expected_frame(t: u64, fps: u64, frames: u64) -> u64 {
    let period = frames * 1_000_000_000 / fps; // the loop duration in ns
    let loop_index = t / period;
    let offset = t % period;
    // The largest i with floor(i·10⁹/fps) ≤ offset: i < (offset + 1)·fps / 10⁹.
    let i = ((offset + 1) * fps).div_ceil(1_000_000_000) - 1;
    loop_index * frames + i.min(frames - 1)
}

/// Plays `loops` loops of a `frames`-frame stream at `fps` on a display at
/// `hz` and checks every refresh's frame, how long each frame stays, and the
/// loop seams.
fn check_pacing(fps: u64, hz: u64, frames: u64, loops: u64) {
    let time_base = TimeBase::new(1, fps as u32);
    let duration = time_base.to_duration(frames as i64).expect("positive");
    assert_eq!(duration.as_nanos() as u64 * fps, frames * 1_000_000_000);
    let mut stream = Vec::new();
    for loop_index in 0..loops + 1 {
        for pts in 0..frames as i64 {
            stream.push(StreamTime {
                loop_index,
                offset: time_base.to_duration(pts).expect("positive"),
            });
        }
    }
    let t0 = Instant::now();
    let mut clock = PlaybackClock::new();
    clock.set_loop_duration(Some(duration));
    clock.start(t0);

    let refreshes = loops * frames * hz / fps;
    let mut shown: Vec<u64> = Vec::new();
    for k in 0..refreshes {
        let t = k * 1_000_000_000 / hz;
        let index = frame_at(&stream, clock.position(t0 + ns(t))).expect("a frame") as u64;
        assert_eq!(
            index,
            expected_frame(t, fps, frames),
            "{fps} fps at {hz} Hz, refresh {k}"
        );
        shown.push(index);
    }
    // Every frame appears, in order, for floor or ceil of hz/fps refreshes.
    let mut runs: Vec<(u64, u64)> = Vec::new();
    for &index in &shown {
        match runs.last_mut() {
            Some((last, count)) if *last == index => *count += 1,
            _ => {
                if let Some(&(last, _)) = runs.last() {
                    assert_eq!(
                        index,
                        last + 1,
                        "{fps} fps at {hz} Hz: frame {last} → {index}"
                    );
                }
                runs.push((index, 1));
            }
        }
    }
    assert_eq!(runs.len() as u64, loops * frames, "{fps} fps at {hz} Hz");
    let (low, high) = (hz / fps, hz.div_ceil(fps));
    for &(index, count) in &runs[..runs.len() - 1] {
        assert!(
            (low..=high).contains(&count),
            "{fps} fps at {hz} Hz: frame {index} shown {count} times"
        );
    }
    // The seam: the last frame of a loop and the first of the next follow
    // each other like any two frames.
    for seam in 1..loops {
        let last = seam * frames - 1;
        assert!(runs.iter().any(|&(i, _)| i == last));
        assert!(runs.iter().any(|&(i, _)| i == last + 1));
    }
}

#[test]
fn frames_are_paced_on_60_hz() {
    for fps in [24, 25, 30, 60] {
        check_pacing(fps, 60, 2 * fps, 3);
    }
}

#[test]
fn frames_are_paced_on_144_hz() {
    for fps in [24, 25, 30, 60] {
        check_pacing(fps, 144, 2 * fps, 3);
    }
}

#[test]
fn integer_ratios_show_each_frame_equally_long() {
    // 24 fps on 144 Hz: six refreshes per frame, also across the seam.
    let fps = 24;
    let frames = 48;
    let t0 = Instant::now();
    let mut clock = PlaybackClock::new();
    let time_base = TimeBase::new(1, fps);
    clock.set_loop_duration(time_base.to_duration(i64::from(frames)));
    clock.start(t0);
    let stream: Vec<StreamTime> = (0..2u64)
        .flat_map(|loop_index| {
            (0..i64::from(frames)).map(move |pts| StreamTime {
                loop_index,
                offset: time_base.to_duration(pts).expect("positive"),
            })
        })
        .collect();
    let mut counts = vec![0u32; stream.len()];
    for k in 0..(2 * 144 * 2 - 1) {
        let t = ns(k * 1_000_000_000 / 144);
        let index = frame_at(&stream, clock.position(t0 + t)).expect("a frame");
        counts[index] += 1;
    }
    assert!(
        counts[..stream.len() - 1].iter().all(|&c| c == 6),
        "{counts:?}"
    );
}

#[test]
fn a_pause_holds_the_frame() {
    let t0 = Instant::now();
    let time_base = TimeBase::new(1, 30);
    let stream: Vec<StreamTime> = (0..30)
        .map(|pts| StreamTime {
            loop_index: 0,
            offset: time_base.to_duration(pts).expect("positive"),
        })
        .collect();
    let mut clock = PlaybackClock::new();
    clock.set_loop_duration(time_base.to_duration(30));
    clock.start(t0);
    let before = frame_at(&stream, clock.position(t0 + ns(350_000_000)));
    clock.pause(t0 + ns(350_000_000));
    for ms in [400u64, 900, 5_000] {
        assert_eq!(
            frame_at(&stream, clock.position(t0 + Duration::from_millis(ms))),
            before
        );
    }
    clock.resume(t0 + Duration::from_secs(10));
    assert_eq!(
        frame_at(&stream, clock.position(t0 + Duration::from_secs(10))),
        before
    );
    // 10/30 s later the next frame shows.
    assert_eq!(before, Some(10));
    assert_eq!(
        frame_at(
            &stream,
            clock.position(t0 + Duration::from_secs(10) + ns(33_333_334))
        ),
        Some(11)
    );
}
