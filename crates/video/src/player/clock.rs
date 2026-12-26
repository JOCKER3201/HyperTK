// HyperTK, no upstream counterpart: the player's clock and frame selection.
// Owner: video-player.
//! The playback clock: stream time from the loop's monotonic clock, with
//! pauses and loops, and which frame a presentation time shows.
//!
//! Stream time is the time since the first frame (`pts − first pts`) plus
//! the loop count × the loop duration (the track's duration:
//! `Demuxer::duration`). A frame shown at presentation time `T` is the
//! last frame whose stream time ≤ the clock's position at `T`; it stays
//! until the next frame's time. Pausing freezes the position; resuming
//! continues from it. Nothing here touches the GPU or the loop: tests run
//! it headless with made-up instants.

use std::time::{Duration, Instant};

/// A position in the looped stream.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub struct StreamTime {
    /// How many times the stream looped before.
    pub loop_index: u64,
    /// Time since the first frame within this loop (below the loop
    /// duration once that is known).
    pub offset: Duration,
}

/// Whether the clock advances.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Run {
    /// Never started (position zero).
    #[default]
    Stopped,
    /// Frozen at `accumulated`.
    Paused,
    /// Advancing since `since`, on top of `accumulated`.
    Running { since: Instant },
}

/// The clock. Starts stopped at position zero.
#[derive(Clone, Debug, Default)]
pub struct PlaybackClock {
    loop_duration: Option<Duration>,
    /// Playback time before the last start or resume.
    accumulated: Duration,
    run: Run,
}

impl PlaybackClock {
    /// A stopped clock at zero with an unknown loop duration.
    pub fn new() -> PlaybackClock {
        PlaybackClock::default()
    }

    /// Sets the loop duration (zero is treated as unknown). Until it is
    /// known, the position never wraps.
    pub fn set_loop_duration(&mut self, duration: Option<Duration>) {
        self.loop_duration = duration.filter(|d| !d.is_zero());
    }

    /// The loop duration, when known.
    pub fn loop_duration(&self) -> Option<Duration> {
        self.loop_duration
    }

    /// Position zero at `now`, running.
    pub fn start(&mut self, now: Instant) {
        self.accumulated = Duration::ZERO;
        self.run = Run::Running { since: now };
    }

    /// Freezes the position at `now` (no effect when paused or stopped).
    pub fn pause(&mut self, now: Instant) {
        if let Run::Running { since } = self.run {
            self.accumulated += now.saturating_duration_since(since);
            self.run = Run::Paused;
        }
    }

    /// Continues from the frozen position at `now`.
    pub fn resume(&mut self, now: Instant) {
        if self.run == Run::Paused {
            self.run = Run::Running { since: now };
        }
    }

    /// Whether the position advances.
    pub fn is_running(&self) -> bool {
        matches!(self.run, Run::Running { .. })
    }

    /// Playback time since `start` without the pauses, at `at` (instants
    /// before the last start or resume count as that moment).
    pub fn elapsed(&self, at: Instant) -> Duration {
        match self.run {
            Run::Running { since } => self.accumulated + at.saturating_duration_since(since),
            Run::Paused | Run::Stopped => self.accumulated,
        }
    }

    /// The stream position at `at`: `elapsed` split into whole loops and
    /// the offset in the current one.
    pub fn position(&self, at: Instant) -> StreamTime {
        split(self.elapsed(at), self.loop_duration)
    }

    /// When the clock reaches `time`; `None` while paused or stopped, or
    /// when `time.loop_index` > 0 and the loop duration is unknown.
    pub fn instant_of(&self, time: StreamTime) -> Option<Instant> {
        let Run::Running { since } = self.run else {
            return None;
        };
        let target = if time.loop_index == 0 {
            time.offset
        } else {
            let duration = self.loop_duration?;
            let loops = u32::try_from(time.loop_index).ok()?;
            duration.checked_mul(loops)?.checked_add(time.offset)?
        };
        if target >= self.accumulated {
            since.checked_add(target - self.accumulated)
        } else {
            // A time the clock passed already: before the last resume.
            Some(
                since
                    .checked_sub(self.accumulated - target)
                    .unwrap_or(since),
            )
        }
    }
}

/// `elapsed` as whole loops of `loop_duration` and the rest.
fn split(elapsed: Duration, loop_duration: Option<Duration>) -> StreamTime {
    let Some(duration) = loop_duration else {
        return StreamTime {
            loop_index: 0,
            offset: elapsed,
        };
    };
    let total = elapsed.as_nanos();
    let period = duration.as_nanos().max(1);
    let loops = total / period;
    let rest = total % period;
    StreamTime {
        loop_index: u64::try_from(loops).unwrap_or(u64::MAX),
        // `rest` < `period`, which came from a `Duration`.
        offset: Duration::from_nanos(u64::try_from(rest).unwrap_or(u64::MAX)),
    }
}

/// The index of the frame to show at `at`: the last of `frames` (sorted
/// by stream time) whose time ≤ `at`; `None` when every frame is later.
pub fn frame_at(frames: &[StreamTime], at: StreamTime) -> Option<usize> {
    frames.partition_point(|&time| time <= at).checked_sub(1)
}
