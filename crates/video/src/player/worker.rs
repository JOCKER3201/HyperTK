// HyperTK, no upstream counterpart: the player's decoding thread (probe,
// demuxer, decoder, loop), controlled by the main thread. Owner:
// video-player.
//! The decoding thread of a [`crate::player::Player`].
//!
//! It probes the file against the device's capabilities, opens the
//! demuxer and the decoder, and sends the frames in output order with their
//! stream time through the loop's channel. The main thread controls it with
//! a [`Control`] block (pause, restart, stop, and the number of frames it
//! holds); every wait is bounded, so a stop request is seen within
//! [`WAIT_SLICE`].

use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use hypertk_core::channel::Sender;

use crate::container::Demuxer;
use crate::decode::{self, DecodedFrame, Decoder, DecoderConfig, VideoDevice};
use crate::player::clock::StreamTime;
use crate::player::{Notice, StreamInfo, probe};
use crate::types::TimeBase;

/// The longest single wait of the thread.
pub(crate) const WAIT_SLICE: Duration = Duration::from_millis(50);
/// How long dropping the player waits for the thread.
const JOIN_LIMIT: Duration = Duration::from_secs(2);

/// What the thread tells the main thread. Every message carries the
/// generation it belongs to (a restart or a new source makes older ones
/// stale).
pub(crate) enum Message {
    /// The probe's result.
    Info(u64, StreamInfo),
    /// The loop duration, once known.
    LoopDuration(u64, Duration),
    /// A frame in output order.
    Frame(u64, StreamTime, Box<DecodedFrame>),
    /// The source cannot be played; the thread has ended.
    Notice(u64, Notice),
}

/// The shared control block.
pub(crate) struct Control {
    state: Mutex<ControlState>,
    wake: Condvar,
}

struct ControlState {
    stop: bool,
    paused: bool,
    /// The generation the thread should decode (a change restarts it).
    generation: u64,
    /// Frames sent and not yet dropped by the main thread.
    in_flight: usize,
    /// Frames the thread may have in flight.
    limit: usize,
}

impl Control {
    fn lock(&self) -> MutexGuard<'_, ControlState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Pauses or resumes decoding.
    pub(crate) fn set_paused(&self, paused: bool) {
        self.lock().paused = paused;
        self.wake.notify_all();
    }

    /// Starts over from the first packet with frames of `generation`.
    pub(crate) fn restart(&self, generation: u64) {
        self.lock().generation = generation;
        self.wake.notify_all();
    }

    /// A frame the main thread held was dropped.
    pub(crate) fn frame_dropped(&self) {
        let mut state = self.lock();
        state.in_flight = state.in_flight.saturating_sub(1);
        drop(state);
        self.wake.notify_all();
    }

    fn stop(&self) {
        self.lock().stop = true;
        self.wake.notify_all();
    }
}

/// Decrements the control block's frame count when a frame is dropped.
pub(crate) struct FrameToken {
    control: Arc<Control>,
}

impl Drop for FrameToken {
    fn drop(&mut self) {
        self.control.frame_dropped();
    }
}

/// The main thread's side of a running thread.
pub(crate) struct Handle {
    control: Arc<Control>,
    thread: Option<JoinHandle<()>>,
    /// The generation the thread started with (restarts only raise it).
    first_generation: u64,
}

impl Handle {
    /// Starts the thread for `path` on `device`.
    pub(crate) fn spawn(
        device: VideoDevice,
        path: PathBuf,
        generation: u64,
        decode_ahead: u32,
        paused: bool,
        sender: Sender<Message>,
    ) -> std::io::Result<Handle> {
        let control = Arc::new(Control {
            state: Mutex::new(ControlState {
                stop: false,
                paused,
                generation,
                in_flight: 0,
                limit: decode_ahead.clamp(2, 16) as usize,
            }),
            wake: Condvar::new(),
        });
        let worker_control = control.clone();
        let thread = std::thread::Builder::new()
            .name("hypertk-video".into())
            .spawn(move || {
                let worker = Worker {
                    device,
                    path,
                    decode_ahead,
                    sender,
                    control: worker_control,
                };
                worker.run(generation);
            })?;
        Ok(Handle {
            control,
            thread: Some(thread),
            first_generation: generation,
        })
    }

    /// The control block.
    pub(crate) fn control(&self) -> &Arc<Control> {
        &self.control
    }

    /// Whether frames of `generation` came from this thread (and not from
    /// one of an earlier source whose messages are still queued).
    pub(crate) fn owns(&self, generation: u64) -> bool {
        generation >= self.first_generation
    }

    /// A token for a frame received from the thread.
    pub(crate) fn token(&self) -> FrameToken {
        FrameToken {
            control: self.control.clone(),
        }
    }
}

impl Drop for Handle {
    /// Stops the thread and joins it (bounded: 2 s, then it is detached
    /// with a warning).
    fn drop(&mut self) {
        self.control.stop();
        let Some(thread) = self.thread.take() else {
            return;
        };
        let deadline = Instant::now() + JOIN_LIMIT;
        while !thread.is_finished() {
            if Instant::now() >= deadline {
                log::warn!("the video decoding thread did not stop within 2 s; detaching it");
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        if thread.join().is_err() {
            log::warn!("the video decoding thread panicked");
        }
    }
}

/// What the thread owns.
struct Worker {
    device: VideoDevice,
    path: PathBuf,
    decode_ahead: u32,
    sender: Sender<Message>,
    control: Arc<Control>,
}

/// What a control check decided.
enum Step {
    Stop,
    Restart(u64),
    Decode,
}

impl Worker {
    fn run(self, generation: u64) {
        let notice = |reason: String| Notice::Unsupported {
            path: self.path.clone(),
            reason,
        };
        let info = match probe::probe_with(&self.path, self.device.capabilities()) {
            Ok(info) => info,
            Err(notice) => {
                let _ = self.sender.send(Message::Notice(generation, notice));
                return;
            }
        };
        let _ = self.sender.send(Message::Info(generation, info));
        let mut demuxer = match Demuxer::open(&self.path) {
            Ok(demuxer) => demuxer,
            Err(e) => {
                let _ = self
                    .sender
                    .send(Message::Notice(generation, notice(e.to_string())));
                return;
            }
        };
        let track = demuxer.selected_track().clone();
        let time_base = track.time_base;
        let config = DecoderConfig {
            track,
            extra_pictures: self.decode_ahead.clamp(2, 16) + 2,
        };
        let mut decoder = match decode::create_decoder(&self.device, &config) {
            Ok(decoder) => decoder,
            Err(e) => {
                let _ = self
                    .sender
                    .send(Message::Notice(generation, notice(e.to_string())));
                return;
            }
        };
        let mut lp = LoopState::new(generation, time_base);
        if let Some(duration) = demuxer.duration().and_then(|d| time_base.to_duration(d)) {
            lp.set_duration(duration);
            let _ = self
                .sender
                .send(Message::LoopDuration(generation, duration));
        }
        if let Err(reason) = self.decode_loop(&mut demuxer, decoder.as_mut(), &mut lp) {
            let _ = self
                .sender
                .send(Message::Notice(lp.generation, notice(reason)));
        }
    }

    /// Decodes until stopped; `Err` with the notice's reason on a fatal
    /// error.
    fn decode_loop(
        &self,
        demuxer: &mut Demuxer,
        decoder: &mut dyn Decoder,
        lp: &mut LoopState,
    ) -> Result<(), String> {
        loop {
            match self.wait_for_work(lp.generation, lp.sent == 0) {
                Step::Stop => return Ok(()),
                Step::Restart(generation) => {
                    demuxer.rewind().map_err(|e| e.to_string())?;
                    decoder.reset();
                    lp.restart(generation);
                    continue;
                }
                Step::Decode => {}
            }
            if !decoder.wait_for_capacity(WAIT_SLICE) {
                continue;
            }
            match demuxer.next_packet() {
                Ok(Some(packet)) => {
                    decoder.decode(&packet).map_err(|e| e.to_string())?;
                    self.drain(decoder, lp)?;
                }
                end => {
                    if let Err(e) = end {
                        log::warn!("{}: {e}; looping from the start", self.path.display());
                    }
                    decoder.flush().map_err(|e| e.to_string())?;
                    self.drain(decoder, lp)?;
                    if lp.frames_this_loop == 0 {
                        return Err("the file has no frames that can be decoded".into());
                    }
                    if lp.duration.is_none() {
                        let ticks = demuxer.duration();
                        let duration = ticks
                            .and_then(|d| lp.time_base.to_duration(d))
                            .filter(|d| !d.is_zero())
                            .unwrap_or_else(|| lp.measured_duration());
                        lp.set_duration(duration);
                        let _ = self
                            .sender
                            .send(Message::LoopDuration(lp.generation, duration));
                    }
                    demuxer.rewind().map_err(|e| e.to_string())?;
                    decoder.reset();
                    lp.next_loop();
                }
            }
        }
    }

    /// Sends every frame the decoder has ready.
    fn drain(&self, decoder: &mut dyn Decoder, lp: &mut LoopState) -> Result<(), String> {
        while let Some(frame) = decoder.next_frame() {
            let time = lp.time_of(&frame);
            {
                let mut state = self.control.lock();
                if state.generation != lp.generation || state.stop {
                    // Stale: dropped here (back to the pool).
                    continue;
                }
                state.in_flight += 1;
            }
            lp.sent += 1;
            if self
                .sender
                .send(Message::Frame(lp.generation, time, Box::new(frame)))
                .is_err()
            {
                // The player is gone.
                self.control.stop();
                return Ok(());
            }
        }
        Ok(())
    }

    /// Waits while paused or while enough frames are in flight. While
    /// `first` (no frame of this generation was sent yet) it decodes even
    /// when paused: a player paused before it showed anything still shows
    /// the first frame (mpvbackground's wallpaper made under a fullscreen
    /// window starts paused and draws its first frame).
    fn wait_for_work(&self, generation: u64, first: bool) -> Step {
        let mut state = self.control.lock();
        loop {
            if state.stop {
                return Step::Stop;
            }
            if state.generation != generation {
                return Step::Restart(state.generation);
            }
            if (!state.paused || first) && state.in_flight < state.limit {
                return Step::Decode;
            }
            state = self
                .control
                .wake
                .wait_timeout(state, WAIT_SLICE)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

/// Stream times of one generation.
struct LoopState {
    generation: u64,
    time_base: TimeBase,
    loop_index: u64,
    /// The first output frame's pts (stream time zero).
    first_pts: Option<i64>,
    duration: Option<Duration>,
    frames_this_loop: u64,
    /// Frames of this generation sent to the main thread.
    sent: u64,
    /// The latest end (pts + duration) seen in the first loop, in ticks.
    last_end: Option<i64>,
    /// The smallest frame interval seen, in ticks.
    min_interval: Option<i64>,
    last_pts: Option<i64>,
}

impl LoopState {
    fn new(generation: u64, time_base: TimeBase) -> LoopState {
        LoopState {
            generation,
            time_base,
            loop_index: 0,
            first_pts: None,
            duration: None,
            frames_this_loop: 0,
            sent: 0,
            last_end: None,
            min_interval: None,
            last_pts: None,
        }
    }

    fn set_duration(&mut self, duration: Duration) {
        self.duration = Some(duration);
    }

    fn restart(&mut self, generation: u64) {
        self.generation = generation;
        self.loop_index = 0;
        self.frames_this_loop = 0;
        self.sent = 0;
        self.last_pts = None;
    }

    fn next_loop(&mut self) {
        self.loop_index += 1;
        self.frames_this_loop = 0;
        self.last_pts = None;
    }

    /// The loop duration measured from the frames: the latest end minus
    /// the first pts (a missing last duration counts as the shortest
    /// interval seen).
    fn measured_duration(&self) -> Duration {
        let first = self.first_pts.unwrap_or(0);
        let end = self.last_end.unwrap_or(first);
        self.time_base
            .to_duration(end.saturating_sub(first))
            .filter(|d| !d.is_zero())
            .unwrap_or(Duration::from_millis(40))
    }

    fn time_of(&mut self, frame: &DecodedFrame) -> StreamTime {
        let first = *self.first_pts.get_or_insert(frame.pts);
        self.frames_this_loop += 1;
        if self.loop_index == 0 {
            if let Some(last) = self.last_pts {
                let interval = frame.pts.saturating_sub(last);
                if interval > 0 {
                    self.min_interval =
                        Some(self.min_interval.map_or(interval, |m| m.min(interval)));
                }
            }
            let length = frame.duration.filter(|&d| d > 0).or(self.min_interval);
            let end = frame.pts.saturating_add(length.unwrap_or(0));
            self.last_end = Some(self.last_end.map_or(end, |e| e.max(end)));
        }
        self.last_pts = Some(frame.pts);
        let mut offset = self
            .time_base
            .to_duration(frame.pts.saturating_sub(first))
            .unwrap_or(Duration::ZERO);
        if let Some(duration) = self.duration
            && offset >= duration
        {
            offset = duration.saturating_sub(Duration::from_nanos(1));
        }
        StreamTime {
            loop_index: self.loop_index,
            offset,
        }
    }
}
