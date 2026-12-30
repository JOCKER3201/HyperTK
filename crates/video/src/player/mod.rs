// HyperTK, no upstream counterpart: the video player. Its behaviour follows
// mpvbackground (MIT; README and DESIGN.md: muted looping playback,
// hardware decoding only, HDR passthrough, notices). Owner: video-player.
//! The player: muted, looping playback of one file on its own clock, shown
//! as a scene texture and on subsurfaces.
//!
//! **Threads.** A [`Player`] lives on the main thread (`!Send`). For each
//! source it starts one decoding thread (`hypertk-video`) that opens the
//! file ([`probe`] first, then the demuxer and `decode::create_decoder` on
//! the [`VideoContext`]'s device), decodes ahead up to
//! [`PlayerOptions::decode_ahead`] frames, and sends `DecodedFrame`s with
//! their stream time through an `EventLoop::channel`; at the end of the
//! file it flushes, rewinds the demuxer, resets the decoder and continues
//! with the next loop index. Commands (pause, stop, restart) and the
//! number of frames the main thread holds go to it through a shared
//! control block (a mutex and a condition variable); it waits on the
//! decoder's capacity and the control block with bounded waits, never
//! forever.
//! Dropping the player (or changing the source) stops the thread and joins
//! it (bounded: 2 s, then it is detached with a warning).
//!
//! **Clock and pacing** (clock.rs). The clock starts when the first frame
//! is shown (published or presented; a slow first conversion does not cut
//! it short). Each output shows, at each of its presentation times, the
//! frame `clock::frame_at` picks: the scene texture publishes a frame on a
//! `Timer` at the instant its stream time is reached (the window then
//! draws it with its next frame); a surface output requests frame
//! callbacks and commits a new buffer only when the frame for the
//! callback's `FrameTiming::target_time` differs from the shown one (one
//! commit per video frame, not per refresh), else arms a timer for the next
//! frame's time minus one refresh, which presents the frame of the
//! following refresh (a commit is what requests the next callback). Frames
//! older than every output's shown frame are dropped (their pictures go
//! back to the decoder's pool). The loop duration is
//! `Demuxer::duration`; the frames of loop *n* have stream time `n ×
//! duration + (pts − first pts)`.
//!
//! **Demand.** The player decodes and advances only while something shows
//! the video: the texture has demand (`LiveTexture::demand_count` > 0) or
//! a surface output is visible. Without demand the clock pauses and the
//! decoding thread idles; with demand again both continue from where they
//! were. [`Player::set_paused`] (the shell: a covering screensaver, a
//! fullscreen window) does the same but is reported as
//! [`PlayerState::Paused`]. The last frame stays shown while paused. The
//! first frame of a source (and after [`Player::restart`]) is decoded even
//! while paused or without demand, so that a player paused before it
//! showed anything still shows its first frame once something shows it
//! (mpvbackground: a wallpaper made under a fullscreen window starts
//! paused and draws its first frame).
//!
//! **Scene texture** ([`Player::texture`]): a ring of three images of the
//! main context (`R8G8B8A8_UNORM`, visible size widened by the sample
//! aspect ratio, `SAMPLED | COLOR_ATTACHMENT`, exportable with the
//! modifiers `Context::format_modifiers` gives for both usages),
//! exported, imported into the video device as conversion targets, and
//! registered with the renderer as external textures
//! (`Renderer::import_external_texture` with `foreign: true, opaque:
//! true`). Per frame: wait (on the video device) for the image's release
//! fence (`Renderer::external_release_fence`, imported as a sync file),
//! convert with [`OutputPath::Sdr`] or [`OutputPath::ToneMapped`] and
//! dithering, export the conversion's signal as a sync file, hand it to
//! `Renderer::external_content_changed`, publish a `LiveFrame` (the
//! texture, its size, `BufferTransform::Normal`, the frame serial). The
//! shell shows it with `hypertk::CaptureView` or any element that draws a
//! `LiveTexture`. Without the dmabuf and sync-file features on both
//! devices the texture stays empty and an error is logged once.
//!
//! **Surface output** ([`Player::add_surface_output`]): a `wl_surface` with
//! a desynchronised `wl_subsurface` of the caller's surface (above it by
//! default, empty input region), presented through a
//! `hypertk_present::PresentSurface` of [`WaylandOutputs::present`] on the
//! main context (formats XBGR2101010, XRGB2101010, XBGR8888, XRGB8888 in
//! that order; three buffers; logical size from
//! [`SurfaceOutput::set_geometry`], scale and viewport by the present
//! surface). Per frame: acquire a `Frame`; with implicit sync
//! (`frame.acquire_wait`), submit on the main device a wait for it that
//! signals an exportable binary semaphore (a sync file); convert into the
//! frame's image (imported into the video device once per ring image; the
//! conversion acquires it from the foreign family without keeping its
//! contents, so no barrier on the main device is needed) waiting for that
//! sync file; submit on the main device a wait for the conversion's sync
//! file that signals `frame.render_done`; present with no damage list. The
//! image description is set when the path changes:
//! `hdr::passthrough_description` for [`OutputPath::Passthrough`],
//! `hdr::sdr_description` otherwise. While there is no frame (opening, a
//! notice) the surface has no buffer, so the parent's content shows.
//! Before the first frame on the passthrough path the output waits until
//! the compositor answered for the passthrough description (a description
//! of the outputs' own with the same parameters, colorcheck.rs); if it
//! failed, HDR content takes the tone-mapped path with the SDR
//! description, as mpvbackground falls back when the compositor refuses
//! its PQ description.
//!
//! **Shared-image output** ([`Player::add_shared_output`]): a ring of
//! images of the player's context (the compositor's device when embedded)
//! that the embedded shell hands to the compositor; shared.rs.
//!
//! **Notices.** No source: [`Notice::NoVideo`] with the options' role; the
//! probe's notices; a fatal decode error: [`Notice::Unsupported`] with the
//! error's text. The player then shows nothing (the scene texture's frame
//! is cleared, the surfaces have no buffer): the shell draws the notice
//! (notice.rs gives texts, colours, sizes and the walk).
//!
//! **Events** ([`Player::subscribe`]) run on the main thread after the
//! state they report holds, in the order the changes happened.

pub mod clock;
mod colorcheck;
pub mod convert;
mod gpu;
pub mod hdr;
pub mod notice;
pub mod peak;
pub mod probe;
pub mod shared;
mod surface;
mod texture;
mod worker;

pub use clock::{PlaybackClock, StreamTime, frame_at};
pub use convert::{ConvertParams, Converter};
pub use hdr::{
    ColorSupport, DisplayColor, HdrMode, HdrSettings, OutputPath, ToneMapping, choose_path,
    output_peak,
};
pub use notice::{Notice, Role};
pub use peak::PeakState;
pub use probe::{StreamInfo, probe, probe_with};
pub use shared::{SharedColor, SharedFrame, SharedOutput};

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use hypertk_core::{EventLoop, Registration, Sender, Subscription, Timer};
use hypertk_present::drm::fourcc;
use hypertk_present::{PresentContext, PresentSurface, SurfaceOptions, SyncMode};
use hypertk_protocols::{BindError, GlobalList, color_management_v1, wayland};
use hypertk_render::Renderer;
use hypertk_scene::{LiveFrame, LiveTexture};
use hypertk_wayland_client::{Connection, Sp};

use crate::decode::{DecodeCapabilities, DecodedFrame, VideoDevice};
use crate::error::{DecodeError, Error};
use crate::player::surface::SurfaceShared;
use crate::player::texture::TextureOutput;
use crate::player::worker::{FrameToken, Message};

/// How the picture fills an output.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum FillMode {
    /// Scaled to fit, black bars (mpv's `keepaspect`, mpvbackground's look).
    #[default]
    Fit,
    /// Scaled to cover, centred, the overflow cut.
    Crop,
    /// Stretched to the output.
    Stretch,
}

/// What a player needs from the process: the Vulkan context, the renderer
/// that draws the scene textures and the loop. Cheap to clone; `!Send`.
/// The video device is created on the first player that opens a file and
/// shared by every player of the context.
#[derive(Clone)]
pub struct VideoContext {
    inner: Rc<ContextInner>,
}

struct ContextInner {
    vulkan: hyperwm_vulkan::Context,
    renderer: Rc<RefCell<Renderer>>,
    event_loop: EventLoop,
    /// The video device, or the text of the error that creating it gave.
    device: RefCell<Option<Result<VideoDevice, String>>>,
    capabilities: RefCell<Option<DecodeCapabilities>>,
}

impl VideoContext {
    /// For the `App`'s context, renderer and loop (`App::vulkan`,
    /// `App::renderer`, `App::event_loop`). Creates nothing yet.
    pub fn new(
        vulkan: &hyperwm_vulkan::Context,
        renderer: Rc<RefCell<Renderer>>,
        event_loop: &EventLoop,
    ) -> VideoContext {
        VideoContext {
            inner: Rc::new(ContextInner {
                vulkan: vulkan.clone(),
                renderer,
                event_loop: event_loop.clone(),
                device: RefCell::new(None),
                capabilities: RefCell::new(None),
            }),
        }
    }

    /// The Vulkan context.
    pub fn vulkan(&self) -> &hyperwm_vulkan::Context {
        &self.inner.vulkan
    }

    /// The video device, created on the first call (a failure is kept and
    /// returned again: every player then shows "format not supported" with
    /// its text).
    pub fn device(&self) -> Result<VideoDevice, Error> {
        let mut cached = self.inner.device.borrow_mut();
        let result = cached.get_or_insert_with(|| {
            VideoDevice::new(&self.inner.vulkan).map_err(|e| {
                log::error!("the video device cannot be created: {e}");
                e.to_string()
            })
        });
        match result {
            Ok(device) => Ok(device.clone()),
            Err(text) => Err(Error::Decode(DecodeError::Unsupported(text.clone()))),
        }
    }

    /// What the device decodes, without creating it
    /// (`DecodeCapabilities::query`, cached).
    pub fn capabilities(&self) -> DecodeCapabilities {
        if let Some(Ok(device)) = self.inner.device.borrow().as_ref() {
            return device.capabilities().clone();
        }
        self.inner
            .capabilities
            .borrow_mut()
            .get_or_insert_with(|| DecodeCapabilities::query(&self.inner.vulkan))
            .clone()
    }
}

/// A player's fixed choices.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct PlayerOptions {
    /// The function, for the "no video" notice.
    pub role: Role,
    /// HDR settings (changeable with [`Player::set_hdr`]).
    pub hdr: HdrSettings,
    /// Frames decoded ahead of the shown one (2 to 16).
    pub decode_ahead: u32,
}

impl Default for PlayerOptions {
    /// Wallpaper, default HDR settings, 4 frames ahead.
    fn default() -> PlayerOptions {
        PlayerOptions {
            role: Role::Wallpaper,
            hdr: HdrSettings::default(),
            decode_ahead: 4,
        }
    }
}

/// Where a player is.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum PlayerState {
    /// No source was ever set.
    #[default]
    Stopped,
    /// Probing and opening the source; nothing shown yet.
    Opening,
    /// Frames are shown (or would be, given demand).
    Playing,
    /// Paused by [`Player::set_paused`]; the last frame stays.
    Paused,
    /// A notice instead of a video ([`Player::notice`]).
    Notice,
}

/// A change of a player.
#[derive(Clone, PartialEq, Debug)]
pub enum PlayerEvent {
    /// The state changed.
    State(PlayerState),
    /// The stream's information became known (or was cleared).
    Info(Option<StreamInfo>),
    /// A notice appeared (or went).
    Notice(Option<Notice>),
    /// The first frame of a source was published.
    FirstFrame,
    /// The stream started loop number `n` (1 for the first repetition).
    Looped(u64),
}

/// A decoded frame waiting to be shown (or shown and kept for redraws).
pub(crate) struct Queued {
    /// Order of arrival within the player.
    pub seq: u64,
    /// Its stream time.
    pub time: StreamTime,
    /// The frame.
    pub frame: DecodedFrame,
    /// Tells the decoding thread when the frame is dropped (after the
    /// frame, by field order).
    _token: FrameToken,
}

type EventCallback = Rc<RefCell<dyn FnMut(&PlayerEvent)>>;

/// One video source played muted and looped. Cheap to clone (shared);
/// `!Send`. Dropping the last clone stops playback and frees the outputs.
#[derive(Clone)]
pub struct Player {
    inner: Rc<PlayerInner>,
}

/// The mutable state of a player.
struct State {
    options: PlayerOptions,
    hdr: HdrSettings,
    source: Option<PathBuf>,
    status: PlayerState,
    info: Option<StreamInfo>,
    notice: Option<Notice>,
    paused: bool,
    /// Frames of older generations are stale.
    generation: u64,
    worker: Option<worker::Handle>,
    clock: PlaybackClock,
    /// Frames of this generation arrived.
    started: bool,
    /// The clock started (the generation's first frame was shown).
    clock_started: bool,
    /// Whether the clock runs (demand, not paused, playing).
    active: bool,
    frames: VecDeque<Queued>,
    next_seq: u64,
    converter: Option<Converter>,
    texture_out: TextureOutput,
    surfaces: Vec<Weak<SurfaceShared>>,
    shared_outputs: Vec<Weak<shared::SharedCore>>,
    first_frame_sent: bool,
    loops_reported: u64,
    loop_converted: u64,
}

/// A player's shared core.
pub(crate) struct PlayerInner {
    ctx: VideoContext,
    texture: LiveTexture,
    state: RefCell<State>,
    events: RefCell<VecDeque<PlayerEvent>>,
    subscribers: RefCell<Vec<(u64, EventCallback)>>,
    next_subscriber: Cell<u64>,
    delivering: Cell<bool>,
    sender: RefCell<Option<Sender<Message>>>,
    /// Keeps the channel's loop side alive.
    _channel: RefCell<Option<Registration>>,
    timer: RefCell<Option<Timer>>,
    /// Keeps the demand subscription alive.
    _demand: RefCell<Option<Subscription>>,
    /// A notice replaced the video: the texture's frame is cleared once
    /// the state is no longer borrowed (its subscribers may call in).
    clear_texture: Cell<bool>,
}

impl Player {
    /// A player without a source ([`PlayerState::Stopped`]).
    pub fn new(ctx: &VideoContext, options: PlayerOptions) -> Player {
        let inner = Rc::new_cyclic(|weak: &Weak<PlayerInner>| {
            let event_loop = &ctx.inner.event_loop;
            let w = weak.clone();
            let (sender, channel) = match event_loop.channel(move |message| {
                if let Some(inner) = w.upgrade() {
                    inner.on_message(message);
                }
            }) {
                Ok((sender, registration)) => (Some(sender), Some(registration)),
                Err(e) => {
                    log::error!("the player's channel cannot be created: {e}");
                    (None, None)
                }
            };
            let w = weak.clone();
            let timer = match Timer::new(event_loop, move || {
                if let Some(inner) = w.upgrade() {
                    inner.tick_texture();
                }
            }) {
                Ok(timer) => Some(timer),
                Err(e) => {
                    log::error!("the player's timer cannot be created: {e}");
                    None
                }
            };
            let texture = LiveTexture::new();
            let w = weak.clone();
            let demand = texture.subscribe_demand(move |_| {
                if let Some(inner) = w.upgrade() {
                    inner.demand_changed();
                }
            });
            PlayerInner {
                ctx: ctx.clone(),
                texture,
                state: RefCell::new(State {
                    options: PlayerOptions {
                        decode_ahead: options.decode_ahead.clamp(2, 16),
                        ..options
                    },
                    hdr: options.hdr,
                    source: None,
                    status: PlayerState::Stopped,
                    info: None,
                    notice: None,
                    paused: false,
                    generation: 0,
                    worker: None,
                    clock: PlaybackClock::new(),
                    started: false,
                    clock_started: false,
                    active: false,
                    frames: VecDeque::new(),
                    next_seq: 0,
                    converter: None,
                    texture_out: TextureOutput::default(),
                    surfaces: Vec::new(),
                    shared_outputs: Vec::new(),
                    first_frame_sent: false,
                    loops_reported: 0,
                    loop_converted: 0,
                }),
                events: RefCell::new(VecDeque::new()),
                subscribers: RefCell::new(Vec::new()),
                next_subscriber: Cell::new(0),
                delivering: Cell::new(false),
                sender: RefCell::new(sender),
                _channel: RefCell::new(channel),
                timer: RefCell::new(timer),
                _demand: RefCell::new(Some(demand)),
                clear_texture: Cell::new(false),
            }
        });
        Player { inner }
    }

    /// Plays `path` from its start (`None`: the "no video" notice). The
    /// same path again changes nothing ([`Player::reload`] forces).
    pub fn set_source(&self, path: Option<&Path>) {
        {
            let st = self.inner.state.borrow();
            let same = st.source.as_deref() == path;
            if same && st.status != PlayerState::Stopped {
                return;
            }
        }
        self.inner.open(path.map(Path::to_owned));
        self.inner.flush();
    }

    /// The source.
    pub fn source(&self) -> Option<PathBuf> {
        self.inner.state.borrow().source.clone()
    }

    /// Opens the source again (the file may have changed).
    pub fn reload(&self) {
        let source = self.inner.state.borrow().source.clone();
        self.inner.open(source);
        self.inner.flush();
    }

    /// Back to the first frame (the screensaver starts each showing from
    /// the beginning).
    pub fn restart(&self) {
        self.inner.restart();
        self.inner.flush();
    }

    /// The state.
    pub fn state(&self) -> PlayerState {
        self.inner.state.borrow().status
    }

    /// The stream's information, once probed.
    pub fn info(&self) -> Option<StreamInfo> {
        self.inner.state.borrow().info.clone()
    }

    /// The notice shown instead of the video.
    pub fn notice(&self) -> Option<Notice> {
        self.inner.state.borrow().notice.clone()
    }

    /// Pauses or resumes (module docs).
    pub fn set_paused(&self, paused: bool) {
        {
            let mut st = self.inner.state.borrow_mut();
            if st.paused == paused {
                return;
            }
            st.paused = paused;
            let status = match st.status {
                PlayerState::Playing if paused => Some(PlayerState::Paused),
                PlayerState::Paused if !paused => Some(PlayerState::Playing),
                _ => None,
            };
            if let Some(status) = status {
                st.status = status;
                self.inner.emit(PlayerEvent::State(status));
            }
        }
        self.inner.update_active();
        self.inner.flush();
    }

    /// Whether [`Player::set_paused`] paused it.
    pub fn is_paused(&self) -> bool {
        self.inner.state.borrow().paused
    }

    /// The position in the current loop.
    pub fn position(&self) -> Duration {
        let st = self.inner.state.borrow();
        if !st.clock_started {
            return Duration::ZERO;
        }
        st.clock.position(Instant::now()).offset
    }

    /// Changes the HDR settings; every output re-chooses its path from the
    /// next frame on.
    pub fn set_hdr(&self, settings: HdrSettings) {
        {
            let mut st = self.inner.state.borrow_mut();
            if st.hdr == settings {
                return;
            }
            st.hdr = settings;
            // Shown frames are converted again with the new settings (a
            // paused player has no next frame).
            st.texture_out.shown = None;
            for surface in st.surfaces.iter().filter_map(Weak::upgrade) {
                surface.state.borrow_mut().shown = None;
            }
            shared::invalidate(&st.shared_outputs);
        }
        self.inner.schedule_outputs();
        self.inner.flush();
    }

    /// The HDR settings.
    pub fn hdr(&self) -> HdrSettings {
        self.inner.state.borrow().hdr
    }

    /// The scene texture (module docs): frames only while something holds
    /// a `LiveDemand` on it.
    pub fn texture(&self) -> LiveTexture {
        self.inner.texture.clone()
    }

    /// A shared-image output on the player's context (the compositor's
    /// device when embedded; docs/EMBEDDED.md section 5.4): HDR content as
    /// PQ/BT.2020 when `hdr_target` is true, else tone mapped and encoded
    /// with gamma 2.2 ([`SharedColor::Gamma22`]); SDR content as sRGB
    /// ([`SharedColor::Srgb`]; shared.rs). [`Error::Unsupported`] without
    /// the dmabuf and sync-file features on either device.
    pub fn add_shared_output(&self, hdr_target: bool) -> Result<SharedOutput, Error> {
        self.inner.add_shared_output(hdr_target)
    }

    /// A subsurface of `parent` that shows the video (module docs).
    /// [`Error::Unsupported`] without dmabuf presentation (`wl_shm` only),
    /// or without the sync-file features on either device.
    pub fn add_surface_output(
        &self,
        outputs: &WaylandOutputs,
        parent: &Sp<wayland::CcWlSurface>,
        options: SurfaceOutputOptions,
    ) -> Result<SurfaceOutput, Error> {
        let vulkan = self.inner.ctx.vulkan().clone();
        let device = self.inner.ctx.device()?;
        let main = vulkan.extensions();
        let video = device.features();
        if !outputs.present.capabilities().dmabuf || !main.dmabuf || !video.dmabuf {
            return Err(Error::Unsupported(
                "a video surface without dmabuf presentation".into(),
            ));
        }
        if !main.semaphore_sync_fd || !video.semaphore_sync_fd {
            return Err(Error::Unsupported(
                "a video surface without sync-file support on both Vulkan devices".into(),
            ));
        }
        let surface = outputs.present.create_surface();
        let Some(proxy) = outputs.subcompositor.send_get_subsurface(&surface, parent) else {
            surface.send_destroy();
            return Err(Error::Io(std::io::Error::other(
                "the Wayland connection is closed",
            )));
        };
        let subsurface = wayland::CcWlSubsurface::new(proxy);
        subsurface.send_set_desync();
        if options.above_parent {
            subsurface.send_place_above(parent);
        } else {
            subsurface.send_place_below(parent);
        }
        if let Some(region) = outputs.present.compositor().send_create_region() {
            let region = wayland::CcWlRegion::new(region);
            surface.send_set_input_region(Some(&region));
            region.send_destroy();
        }
        let present = match PresentSurface::new(
            &outputs.present,
            &vulkan,
            surface.clone(),
            SurfaceOptions {
                formats: vec![
                    fourcc::XBGR2101010,
                    fourcc::XRGB2101010,
                    fourcc::XBGR8888,
                    fourcc::XRGB8888,
                ],
                buffer_count: 3,
                force_shm: false,
                image_description: None,
            },
        ) {
            Ok(present) if present.sync_mode() != SyncMode::Shm => present,
            Ok(present) => {
                present.destroy();
                subsurface.send_destroy();
                surface.send_destroy();
                return Err(Error::Unsupported(
                    "a video surface with wl_shm buffers".into(),
                ));
            }
            Err(e) => {
                subsurface.send_destroy();
                surface.send_destroy();
                return Err(e.into());
            }
        };
        surface.send_commit();
        let shared = Rc::new(SurfaceShared {
            player: Rc::downgrade(&self.inner),
            surface: surface.clone(),
            subsurface,
            support: outputs.color,
            checks: outputs.checks.clone(),
            check_subscription: Cell::new(0),
            vulkan,
            device,
            state: RefCell::new(SurfaceShared::new_state(
                present,
                options.display,
                options.fill,
                options.visible,
            )),
            timer: RefCell::new(None),
        });
        let w = Rc::downgrade(&shared);
        let timer = Timer::new(&self.inner.ctx.inner.event_loop, move || {
            if let Some(shared) = w.upgrade()
                && let Some(player) = shared.player.upgrade()
            {
                let refresh = shared.state.borrow().refresh;
                player.tick_surface(&shared, Instant::now() + refresh);
            }
        })?;
        *shared.timer.borrow_mut() = Some(timer);
        // A description check resolved: present again (on the path its
        // answer allows).
        let w = Rc::downgrade(&shared);
        let subscription = outputs.checks.subscribe(move || {
            let Some(shared) = w.upgrade() else { return };
            shared.state.borrow_mut().shown = None;
            if let Some(player) = shared.player.upgrade() {
                let refresh = shared.state.borrow().refresh;
                player.tick_surface(&shared, Instant::now() + refresh);
            }
        });
        shared.check_subscription.set(subscription);
        {
            let state = shared.state.borrow();
            let present = state.present.as_ref().expect("just created");
            let w = Rc::downgrade(&shared);
            present.set_frame_handler(move |timing| {
                let Some(shared) = w.upgrade() else { return };
                if let Some(presented) = timing.last_presented
                    && let Some(refresh) = presented.refresh
                    && !refresh.is_zero()
                {
                    shared.state.borrow_mut().refresh = refresh;
                }
                if let Some(player) = shared.player.upgrade() {
                    player.tick_surface(&shared, monotonic_instant(timing.target_time));
                }
            });
            let w = Rc::downgrade(&shared);
            present.set_release_handler(move || {
                let Some(shared) = w.upgrade() else { return };
                if let Some(player) = shared.player.upgrade() {
                    let refresh = shared.state.borrow().refresh;
                    player.tick_surface(&shared, Instant::now() + refresh);
                }
            });
            let w = Rc::downgrade(&shared);
            present.set_scale_handler(move |_| {
                let Some(shared) = w.upgrade() else { return };
                shared.state.borrow_mut().shown = None;
                if let Some(player) = shared.player.upgrade() {
                    player.tick_surface(&shared, Instant::now());
                }
            });
        }
        self.inner
            .state
            .borrow_mut()
            .surfaces
            .push(Rc::downgrade(&shared));
        self.inner.update_active();
        self.inner.flush();
        Ok(SurfaceOutput { surface, shared })
    }

    /// Calls `callback` after each change.
    pub fn subscribe(&self, callback: impl FnMut(&PlayerEvent) + 'static) -> Subscription {
        let id = self.inner.next_subscriber.get() + 1;
        self.inner.next_subscriber.set(id);
        self.inner
            .subscribers
            .borrow_mut()
            .push((id, Rc::new(RefCell::new(callback))));
        let weak = Rc::downgrade(&self.inner);
        Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.subscribers.borrow_mut().retain(|(i, _)| *i != id);
            }
        })
    }
}

/// The largest side of the scene texture: Vulkan guarantees 4096, every
/// desktop driver 16384.
const MAX_TEXTURE_SIDE: u64 = 16_384;

/// The scene texture's size for a visible picture of `visible` with
/// `sample_aspect`: the width widened (or narrowed) by the sample aspect
/// ratio (an invalid ratio counts as 1:1). A side that would exceed
/// [`MAX_TEXTURE_SIDE`] is limited to it and the other side shrunk by the
/// same factor, so the shape stays (a broken or extreme ratio such as
/// 65535:1 would otherwise ask for an image no device can create, and the
/// video would never show).
fn texture_size(visible: (u32, u32), sample_aspect: (u32, u32)) -> (u32, u32) {
    let (sar_n, sar_d) = match sample_aspect {
        (n, d) if n > 0 && d > 0 => (u64::from(n), u64::from(d)),
        _ => (1, 1),
    };
    let height = u64::from(visible.1).max(1);
    let width = ((u64::from(visible.0) * sar_n + sar_d / 2) / sar_d).max(1);
    let largest = width.max(height);
    let (width, height) = if largest > MAX_TEXTURE_SIDE {
        (
            (width * MAX_TEXTURE_SIDE).div_ceil(largest).max(1),
            (height * MAX_TEXTURE_SIDE).div_ceil(largest).max(1),
        )
    } else {
        (width, height)
    };
    // Both are at most MAX_TEXTURE_SIDE or the visible height here.
    (
        u32::try_from(width).unwrap_or(u32::MAX),
        u32::try_from(height).unwrap_or(u32::MAX),
    )
}

/// The instant of a `CLOCK_MONOTONIC` time (Rust's `Instant` is that clock
/// on Linux, but has no constructor from it).
fn monotonic_instant(time: Duration) -> Instant {
    let now = Instant::now();
    let spec = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    let monotonic = Duration::new(
        spec.tv_sec.max(0) as u64,
        spec.tv_nsec.clamp(0, 999_999_999) as u32,
    );
    if time >= monotonic {
        now + (time - monotonic)
    } else {
        now.checked_sub(monotonic - time).unwrap_or(now)
    }
}

impl PlayerInner {
    /// Queues an event (delivered by [`PlayerInner::flush`]).
    fn emit(&self, event: PlayerEvent) {
        self.events.borrow_mut().push_back(event);
    }

    /// Delivers queued events, outside every borrow of the state.
    fn flush(&self) {
        if self.delivering.replace(true) {
            return;
        }
        loop {
            let Some(event) = self.events.borrow_mut().pop_front() else {
                break;
            };
            let subscribers: Vec<(u64, EventCallback)> = self.subscribers.borrow().clone();
            for (id, callback) in subscribers {
                // A callback may unsubscribe another one.
                if !self.subscribers.borrow().iter().any(|(i, _)| *i == id) {
                    continue;
                }
                if let Ok(mut callback) = callback.try_borrow_mut() {
                    callback(&event);
                }
            }
        }
        self.delivering.set(false);
    }

    /// Sets the status (with its event).
    fn set_status(&self, st: &mut State, status: PlayerState) {
        if st.status != status {
            st.status = status;
            self.emit(PlayerEvent::State(status));
        }
    }

    /// Stops everything of the current source: the thread, the frames,
    /// the shown pictures.
    fn stop_source(&self, st: &mut State) {
        st.worker = None;
        st.frames.clear();
        st.generation += 1;
        st.clock = PlaybackClock::new();
        st.started = false;
        st.clock_started = false;
        st.first_frame_sent = false;
        st.loops_reported = 0;
        st.loop_converted = 0;
        st.texture_out.shown = None;
        if let Some(timer) = self.timer.borrow().as_ref() {
            timer.stop();
        }
        for surface in st.surfaces.iter().filter_map(Weak::upgrade) {
            surface.unmap();
            surface.arm(None);
        }
        shared::clear(&st.shared_outputs);
        if let Some(converter) = st.converter.as_mut() {
            converter.reset_peak();
        }
    }

    /// Opens `path` (`None`: the "no video" notice).
    fn open(self: &Rc<Self>, path: Option<PathBuf>) {
        {
            let mut st = self.state.borrow_mut();
            self.stop_source(&mut st);
            self.clear_texture.set(true);
            st.source = path.clone();
            if st.info.take().is_some() {
                self.emit(PlayerEvent::Info(None));
            }
            if st.notice.take().is_some() {
                self.emit(PlayerEvent::Notice(None));
            }
            match path {
                None => {
                    let role = st.options.role;
                    self.show_notice(&mut st, Notice::NoVideo(role));
                }
                Some(path) => self.start_worker(&mut st, path),
            }
        }
        self.apply_clear_texture();
        self.update_active();
    }

    /// Clears the texture's frame when a notice or a new source asked for
    /// it (outside every borrow of the state).
    fn apply_clear_texture(&self) {
        if self.clear_texture.replace(false) && self.texture.frame().is_some() {
            self.texture.set_frame(None);
        }
    }

    /// Starts the decoding thread for `path`.
    fn start_worker(&self, st: &mut State, path: PathBuf) {
        let notice = |reason: String| Notice::Unsupported {
            path: path.clone(),
            reason,
        };
        let device = match self.ctx.device() {
            Ok(device) => device,
            Err(e) => {
                self.show_notice(st, notice(e.to_string()));
                return;
            }
        };
        if st.converter.is_none() {
            match Converter::new(&device) {
                Ok(converter) => st.converter = Some(converter),
                Err(e) => {
                    log::error!("the video converter cannot be created: {e}");
                    self.show_notice(st, notice(e.to_string()));
                    return;
                }
            }
        }
        let Some(sender) = self.sender.borrow().clone() else {
            self.show_notice(st, notice("the player has no event channel".into()));
            return;
        };
        match worker::Handle::spawn(
            device,
            path.clone(),
            st.generation,
            st.options.decode_ahead,
            !st.active,
            sender,
        ) {
            Ok(handle) => {
                st.worker = Some(handle);
                self.set_status(st, PlayerState::Opening);
            }
            Err(e) => self.show_notice(st, notice(format!("cannot start decoding: {e}"))),
        }
    }

    /// Replaces the video by `notice`.
    fn show_notice(&self, st: &mut State, notice: Notice) {
        log::info!("{}", notice.describe());
        st.worker = None;
        st.frames.clear();
        st.started = false;
        st.clock_started = false;
        st.texture_out.shown = None;
        self.clear_texture.set(true);
        if let Some(timer) = self.timer.borrow().as_ref() {
            timer.stop();
        }
        for surface in st.surfaces.iter().filter_map(Weak::upgrade) {
            surface.unmap();
            surface.arm(None);
        }
        shared::clear(&st.shared_outputs);
        st.notice = Some(notice.clone());
        self.emit(PlayerEvent::Notice(Some(notice)));
        self.set_status(st, PlayerState::Notice);
    }

    fn restart(self: &Rc<Self>) {
        {
            let mut st = self.state.borrow_mut();
            if st.worker.is_none() {
                return;
            }
            st.generation += 1;
            st.frames.clear();
            st.clock = PlaybackClock::new();
            st.started = false;
            st.clock_started = false;
            st.loops_reported = 0;
            st.loop_converted = 0;
            if let Some(converter) = st.converter.as_mut() {
                converter.reset_peak();
            }
            let generation = st.generation;
            if let Some(worker) = st.worker.as_ref() {
                worker.control().restart(generation);
            }
        }
        self.update_active();
    }

    /// Whether something shows the video.
    fn has_demand(&self, st: &State) -> bool {
        self.texture.demand_count() > 0
            || st
                .surfaces
                .iter()
                .filter_map(Weak::upgrade)
                .any(|surface| surface.is_active())
            || shared::any_active(&st.shared_outputs)
    }

    fn demand_changed(self: &Rc<Self>) {
        self.update_active();
        self.flush();
    }

    /// Runs or freezes the clock and the decoding thread after a change of
    /// demand, pause or state; then lets the outputs catch up.
    fn update_active(self: &Rc<Self>) {
        {
            let mut st = self.state.borrow_mut();
            st.surfaces.retain(|w| w.strong_count() > 0);
            st.shared_outputs.retain(|w| w.strong_count() > 0);
            let playing = matches!(
                st.status,
                PlayerState::Opening | PlayerState::Playing | PlayerState::Paused
            );
            let active = playing && !st.paused && self.has_demand(&st);
            if active != st.active {
                st.active = active;
                let now = Instant::now();
                if st.clock_started {
                    if active {
                        st.clock.resume(now);
                    } else {
                        st.clock.pause(now);
                    }
                }
                if let Some(worker) = st.worker.as_ref() {
                    worker.control().set_paused(!active);
                }
            }
        }
        self.schedule_outputs();
    }

    fn on_message(self: &Rc<Self>, message: Message) {
        {
            let mut st = self.state.borrow_mut();
            match message {
                Message::Info(generation, info) => {
                    if generation == st.generation {
                        log::info!("video: {}", info.describe());
                        st.info = Some(info.clone());
                        self.emit(PlayerEvent::Info(Some(info)));
                    }
                }
                Message::LoopDuration(generation, duration) => {
                    if generation == st.generation {
                        st.clock.set_loop_duration(Some(duration));
                    }
                }
                Message::Notice(generation, notice) => {
                    if generation == st.generation {
                        self.show_notice(&mut st, notice);
                    }
                }
                Message::Frame(generation, time, frame) => {
                    if generation != st.generation {
                        // Dropping it returns the picture; the token does
                        // not exist yet, so tell its thread directly (unless
                        // the thread is gone: a new source).
                        if let Some(worker) = st.worker.as_ref()
                            && worker.owns(generation)
                        {
                            worker.control().frame_dropped();
                        }
                        drop(frame);
                    } else {
                        self.accept_frame(&mut st, time, *frame);
                    }
                }
            }
        }
        self.apply_clear_texture();
        self.schedule_outputs();
        self.flush();
    }

    /// Queues a frame of the current generation.
    fn accept_frame(&self, st: &mut State, time: StreamTime, frame: DecodedFrame) {
        let Some(token) = st.worker.as_ref().map(worker::Handle::token) else {
            return;
        };
        let seq = st.next_seq;
        st.next_seq += 1;
        let queued = Queued {
            seq,
            time,
            frame,
            _token: token,
        };
        // Frames arrive in output order; keep the queue sorted anyway.
        let at = st.frames.partition_point(|q| q.time <= time);
        st.frames.insert(at, queued);
        st.started = true;
        if st.status == PlayerState::Opening {
            let status = if st.paused {
                PlayerState::Paused
            } else {
                PlayerState::Playing
            };
            self.set_status(st, status);
        }
    }

    /// Lets every output show the frame of now.
    fn schedule_outputs(self: &Rc<Self>) {
        self.tick_texture();
        let surfaces: Vec<Rc<SurfaceShared>> = self
            .state
            .borrow()
            .surfaces
            .iter()
            .filter_map(Weak::upgrade)
            .collect();
        for surface in surfaces {
            let refresh = surface.state.borrow().refresh;
            self.tick_surface(&surface, Instant::now() + refresh);
        }
        self.tick_shared_outputs();
    }

    /// The index of the frame to show at `at` and the instant of the next
    /// frame.
    fn pick(st: &State, at: Instant) -> (Option<usize>, Option<Instant>) {
        let times: Vec<StreamTime> = st.frames.iter().map(|q| q.time).collect();
        let index = frame_at(&times, st.clock.position(at));
        let next = match index {
            Some(i) => times.get(i + 1),
            None => times.first(),
        };
        (index, next.and_then(|&t| st.clock.instant_of(t)))
    }

    /// Records that frame `index` is shown somewhere (first frame, loop
    /// events, the detector's reset at a loop).
    fn note_shown(&self, st: &mut State, index: usize) {
        if !st.clock_started {
            // The clock starts with the first frame shown, so that a slow
            // first conversion does not cut it short.
            st.clock_started = true;
            let now = Instant::now();
            st.clock.start(now);
            if !st.active {
                st.clock.pause(now);
            }
        }
        let loop_index = st.frames[index].time.loop_index;
        if loop_index > st.loops_reported {
            st.loops_reported = loop_index;
            self.emit(PlayerEvent::Looped(loop_index));
        }
        if !st.first_frame_sent {
            st.first_frame_sent = true;
            self.emit(PlayerEvent::FirstFrame);
        }
    }

    /// Resets the peak detector before the first conversion of a new loop.
    fn before_convert(st: &mut State, index: usize) {
        let loop_index = st.frames[index].time.loop_index;
        if loop_index > st.loop_converted {
            st.loop_converted = loop_index;
            if let Some(converter) = st.converter.as_mut() {
                converter.reset_peak();
            }
        }
    }

    /// The scene texture output: publishes the frame of now, arms the timer
    /// for the next one.
    fn tick_texture(self: &Rc<Self>) {
        let mut publish: Option<LiveFrame> = None;
        {
            let mut guard = self.state.borrow_mut();
            let st = &mut *guard;
            let timer = self.timer.borrow();
            if self.texture.demand_count() == 0 || !st.started || st.frames.is_empty() {
                if let Some(timer) = timer.as_ref() {
                    timer.stop();
                }
                return;
            }
            let (index, _) = Self::pick(st, Instant::now());
            if let Some(i) = index
                && st.texture_out.shown != Some(st.frames[i].seq)
                && !st.texture_out.failed
            {
                Self::before_convert(st, i);
                match self.convert_texture(st, i) {
                    Ok(frame) => {
                        st.texture_out.shown = Some(st.frames[i].seq);
                        publish = Some(frame);
                        self.note_shown(st, i);
                    }
                    Err(e) => {
                        if matches!(e, Error::Unsupported(_)) {
                            st.texture_out.failed = true;
                        }
                        log::error!("the video texture shows nothing: {e}");
                    }
                }
            }
            // After the conversion: the clock may have started with it.
            let (_, next) = Self::pick(st, Instant::now());
            if let Some(timer) = timer.as_ref() {
                match next {
                    Some(at) => timer.start_at(at.max(Instant::now())),
                    None => timer.stop(),
                }
            }
            drop(timer);
            self.prune(st);
        }
        if let Some(frame) = publish {
            self.texture.set_frame(Some(frame));
        }
        self.flush();
    }

    fn convert_texture(&self, st: &mut State, index: usize) -> Result<LiveFrame, Error> {
        let State {
            frames,
            converter,
            texture_out,
            hdr,
            ..
        } = st;
        let converter = converter
            .as_mut()
            .ok_or_else(|| Error::Unsupported("a player without a converter".into()))?;
        let queued = &frames[index];
        let frame = &queued.frame;
        let path = choose_path(&frame.color, hdr, None, &ColorSupport::default(), false);
        let params = ConvertParams {
            color: frame.color,
            hdr: frame.hdr,
            path,
            settings: *hdr,
            fill: FillMode::Stretch,
            sample_aspect: frame.sample_aspect,
            dither: true,
        };
        let visible = frame.picture.visible().extent;
        let size = texture_size((visible.width, visible.height), frame.sample_aspect);
        texture_out.show(&self.ctx, converter, &frame.picture, &params, size)
    }

    /// A surface output: presents the frame for `target` when it differs
    /// from the shown one, arms its timer for the next frame.
    fn tick_surface(self: &Rc<Self>, surface: &Rc<SurfaceShared>, target: Instant) {
        {
            let mut guard = self.state.borrow_mut();
            let st = &mut *guard;
            if !surface.is_active() || !st.started || st.frames.is_empty() {
                surface.arm(None);
                return;
            }
            let (index, _) = Self::pick(st, target);
            if let Some(i) = index
                && surface.state.borrow().shown != Some(st.frames[i].seq)
            {
                Self::before_convert(st, i);
                let hdr = st.hdr;
                let result = match st.converter.as_mut() {
                    Some(converter) => surface.render(converter, &st.frames[i], &hdr),
                    None => Err(Error::Unsupported("a player without a converter".into())),
                };
                match result {
                    Ok(true) => self.note_shown(st, i),
                    // Every buffer is held: the release handler retries.
                    Ok(false) => {}
                    Err(e) => log::error!("the video surface shows nothing: {e}"),
                }
            }
            let (_, next) = Self::pick(st, target);
            let refresh = surface.state.borrow().refresh;
            surface.arm(next.map(|at| at.checked_sub(refresh).unwrap_or(at)));
            self.prune(st);
        }
        self.flush();
    }

    /// Drops frames older than every active output's shown frame.
    fn prune(&self, st: &mut State) {
        let mut oldest: Option<u64> = None;
        let mut any = false;
        let mut consider = |shown: Option<u64>| {
            any = true;
            oldest = match (oldest, shown) {
                (_, None) => Some(0),
                (None, Some(s)) => Some(s),
                (Some(o), Some(s)) => Some(o.min(s)),
            };
        };
        if self.texture.demand_count() > 0 && !st.texture_out.failed {
            consider(st.texture_out.shown);
        }
        for surface in st.surfaces.iter().filter_map(Weak::upgrade) {
            if surface.is_active() {
                consider(surface.state.borrow().shown);
            }
        }
        shared::each_shown(&st.shared_outputs, &mut consider);
        if !any {
            return;
        }
        let oldest = oldest.unwrap_or(0);
        while st.frames.front().is_some_and(|q| q.seq < oldest) {
            st.frames.pop_front();
        }
    }
}

impl Drop for PlayerInner {
    fn drop(&mut self) {
        let st = self.state.get_mut();
        st.worker = None;
        st.frames.clear();
        let surfaces: Vec<Rc<SurfaceShared>> =
            st.surfaces.drain(..).filter_map(|w| w.upgrade()).collect();
        if let Some(converter) = st.converter.as_mut() {
            for surface in &surfaces {
                surface.retire_targets(converter);
            }
            shared::detach(&st.shared_outputs, converter);
            st.texture_out.release(converter);
        }
        if self.texture.frame().is_some() {
            self.texture.set_frame(None);
        }
        // The converter waits for its work before it goes.
        st.converter = None;
    }
}

/// The Wayland side of surface outputs on one connection (the `App`'s):
/// `wl_subcompositor`, the colour manager's supported features and a
/// `PresentContext` of its own. `!Send`.
pub struct WaylandOutputs {
    color: ColorSupport,
    subcompositor: Sp<wayland::CcWlSubcompositor>,
    present: PresentContext,
    checks: Rc<colorcheck::DescriptionChecks>,
}

impl WaylandOutputs {
    /// Binds `wl_subcompositor` ([`Error::Unsupported`] without it) and
    /// `wp_color_manager_v1` (version 1 or 2: its supported intents,
    /// features, transfer functions and primaries until `done`, one round
    /// trip), and creates a `PresentContext` (`App::connection`,
    /// `App::globals`, `App::event_loop`).
    pub fn new(
        conn: &Connection,
        globals: &GlobalList,
        event_loop: &EventLoop,
    ) -> Result<WaylandOutputs, Error> {
        let subcompositor = match globals.bind(&wayland::WL_SUBCOMPOSITOR_INTERFACE, 1..=1) {
            Ok(proxy) => wayland::CcWlSubcompositor::new(proxy),
            Err(BindError::Missing(_)) => {
                return Err(Error::Unsupported(
                    "a compositor without wl_subcompositor".into(),
                ));
            }
            Err(e) => return Err(Error::Unsupported(format!("wl_subcompositor ({e})"))),
        };
        let support = Rc::new(Cell::new(ColorSupport::default()));
        let color_manager =
            match globals.bind(&color_management_v1::WP_COLOR_MANAGER_V1_INTERFACE, 1..=2) {
                Ok(proxy) => {
                    let manager = color_management_v1::CcWpColorManagerV1::new(proxy);
                    support.set(ColorSupport {
                        available: true,
                        ..ColorSupport::default()
                    });
                    use color_management_v1::{
                        WpColorManagerV1Feature as Feature, WpColorManagerV1Primaries as Primaries,
                        WpColorManagerV1TransferFunction as Tf,
                    };
                    let s = support.clone();
                    manager.set_supported_feature(move |_, feature| {
                        let mut value = s.get();
                        if feature == Feature::PARAMETRIC {
                            value.parametric = true;
                        }
                        if feature == Feature::SET_LUMINANCES {
                            value.set_luminances = true;
                        }
                        s.set(value);
                    });
                    let s = support.clone();
                    manager.set_supported_tf_named(move |_, tf| {
                        if tf == Tf::ST2084_PQ {
                            let mut value = s.get();
                            value.pq = true;
                            s.set(value);
                        }
                    });
                    let s = support.clone();
                    manager.set_supported_primaries_named(move |_, primaries| {
                        if primaries == Primaries::BT2020 {
                            let mut value = s.get();
                            value.bt2020 = true;
                            s.set(value);
                        }
                    });
                    Some(manager)
                }
                Err(BindError::Missing(_)) => None,
                Err(e) => {
                    log::info!("not using wp_color_manager_v1: {e}");
                    None
                }
            };
        if color_manager.is_some() {
            conn.roundtrip()?;
        }
        let present = PresentContext::new(conn, globals, event_loop)?;
        let color = support.get();
        Ok(WaylandOutputs {
            color,
            subcompositor,
            present,
            checks: colorcheck::DescriptionChecks::new(
                color_manager,
                color.set_luminances,
                event_loop,
            ),
        })
    }

    /// What the colour manager supports.
    pub fn color_support(&self) -> ColorSupport {
        self.color
    }

    /// The presentation context the surface outputs use.
    pub fn present(&self) -> &PresentContext {
        &self.present
    }
}

/// How a surface output starts.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct SurfaceOutputOptions {
    /// The output's colour capability.
    pub display: DisplayColor,
    /// How the picture fills the surface.
    pub fill: FillMode,
    /// Above the parent's own content (else below it).
    pub above_parent: bool,
    /// Visible from the start.
    pub visible: bool,
}

impl Default for SurfaceOutputOptions {
    /// SDR display, fit, above the parent, visible.
    fn default() -> SurfaceOutputOptions {
        SurfaceOutputOptions {
            display: DisplayColor::default(),
            fill: FillMode::Fit,
            above_parent: true,
            visible: true,
        }
    }
}

/// A subsurface showing a player's video. `!Send`. Dropping it destroys the
/// subsurface and its surface (after its buffers were released).
pub struct SurfaceOutput {
    surface: Sp<wayland::CcWlSurface>,
    shared: Rc<SurfaceShared>,
}

impl SurfaceOutput {
    /// The output's own `wl_surface`.
    pub fn surface(&self) -> &Sp<wayland::CcWlSurface> {
        &self.surface
    }

    /// Position (relative to the parent) and logical size. Position and
    /// stacking take effect with the parent's next commit (a hypertk window
    /// commits when it draws: request a frame on it).
    pub fn set_geometry(&self, x: i32, y: i32, width: u32, height: u32) {
        self.shared.subsurface.send_set_position(x, y);
        {
            let mut state = self.shared.state.borrow_mut();
            if state.size == (width, height) {
                return;
            }
            state.size = (width, height);
            state.shown = None;
            if let Some(present) = state.present.as_mut() {
                present.set_logical_size(width, height);
            }
        }
        self.changed();
    }

    /// The output's colour capability changed (the output's image
    /// description, or the surface moved to another output).
    pub fn set_display(&self, display: DisplayColor) {
        {
            let mut state = self.shared.state.borrow_mut();
            if state.display == display {
                return;
            }
            state.display = display;
            state.shown = None;
        }
        self.changed();
    }

    /// Shows or hides the video (hidden: no buffer, no demand).
    pub fn set_visible(&self, visible: bool) {
        {
            let mut state = self.shared.state.borrow_mut();
            if state.visible == visible {
                return;
            }
            state.visible = visible;
        }
        if !visible {
            self.shared.unmap();
            self.shared.arm(None);
        }
        self.changed();
    }

    /// Changes how the picture fills the surface.
    pub fn set_fill(&self, fill: FillMode) {
        {
            let mut state = self.shared.state.borrow_mut();
            if state.fill == fill {
                return;
            }
            state.fill = fill;
            state.shown = None;
        }
        self.changed();
    }

    /// The path the output uses for the current stream (`None` before a
    /// stream is open).
    pub fn path(&self) -> Option<OutputPath> {
        self.shared.state.borrow().path
    }

    /// Lets the player react to a change of this output.
    fn changed(&self) {
        if let Some(player) = self.shared.player.upgrade() {
            player.update_active();
            player.flush();
        }
    }
}

impl Drop for SurfaceOutput {
    fn drop(&mut self) {
        match self.shared.player.upgrade() {
            Some(player) => {
                {
                    let mut st = player.state.borrow_mut();
                    st.surfaces
                        .retain(|w| w.upgrade().is_some_and(|s| !Rc::ptr_eq(&s, &self.shared)));
                    self.shared.destroy(st.converter.as_mut());
                }
                player.update_active();
                player.flush();
            }
            None => self.shared.destroy(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texture_size_follows_the_sample_aspect_within_the_limit() {
        assert_eq!(texture_size((1920, 1080), (1, 1)), (1920, 1080));
        // Anamorphic 1440×1080 with 4:3 samples, and invalid ratios.
        assert_eq!(texture_size((1440, 1080), (4, 3)), (1920, 1080));
        assert_eq!(texture_size((1920, 1080), (0, 0)), (1920, 1080));
        assert_eq!(texture_size((1920, 1080), (7, 0)), (1920, 1080));
        // An extreme ratio (aspect_ratio_idc 255 with 65535:1): the width
        // is limited and the height shrinks with it.
        let (w, h) = texture_size((1920, 1080), (65535, 1));
        assert_eq!((w, h), (MAX_TEXTURE_SIDE as u32, 1));
        let (w, h) = texture_size((3840, 2160), (8, 1));
        assert_eq!((w, h), (16_384, 1152));
        // A narrowing ratio never gives an empty texture.
        assert_eq!(texture_size((1920, 1080), (1, 65535)), (1, 1080));
    }
}
