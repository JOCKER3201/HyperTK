//! HyperTK, no upstream counterpart: live captures of windows and outputs
//! into GPU textures, written from ext-image-copy-capture-v1,
//! ext-image-capture-source-v1, hyperwm-toplevel-export-v1 (version 2) and
//! wlr-screencopy-unstable-v1 (version 3). Owner: svc-wayland-capture.
//!
//! **Backends** for a [`CaptureSource`] (the first that applies):
//!
//! | source | first | then |
//! |---|---|---|
//! | `Toplevel` with an ext handle | ext-image-copy-capture on `ext_foreign_toplevel_image_capture_source_manager_v1.create_source` | hyperwm-toplevel-export `capture_toplevel_with_wlr_toplevel_handle` |
//! | `Toplevel` without one | hyperwm-toplevel-export by wlr handle | |
//! | `HyperwmWindow(address)` | hyperwm-toplevel-export `capture_toplevel(handle = address as u32)` | |
//! | `Output(wl_output)` | ext-image-copy-capture on `ext_output_image_capture_source_manager_v1.create_source` | wlr-screencopy `capture_output` |
//!
//! Nothing applies: [`Error::Unsupported`].
//!
//! **Buffers.** dmabuf when the caller's connection has `zwp_linux_dmabuf_v1`
//! (version 3 or later, bound by this crate), the compositor offers a
//! dmabuf format for a device that is the Vulkan context's (ext: the
//! session's `dmabuf_device` equals `DeviceInfo::render_node` or
//! `primary_node`; hyperwm-toplevel-export and wlr-screencopy name no
//! device: the compositor's main device, which the `App`'s context already
//! is), and the context can create that format and one of the offered
//! modifiers with `SAMPLED` usage (`hyperwm_vulkan::format::format_info`,
//! `Context::supports_dmabuf_image`). The image is created exportable
//! (`Image::new_exportable` with the offered fourcc, the modifiers and
//! `SAMPLED` usage), exported once (`Image::export_dmabuf`),
//! wrapped once into a `wl_buffer` (`zwp_linux_buffer_params_v1`), and given
//! to the renderer with `Renderer::import_external_texture` (`foreign:
//! true`, `opaque` for X formats). Otherwise `wl_shm` (a memfd pool, format
//! XRGB8888 or ARGB8888 as offered): at `ready` the pixels are copied into
//! a renderer texture (`create_texture`/`update_texture`,
//! `TextureFormat::Bgra8Premultiplied`, alpha forced to 255 for X formats).
//! At most three buffers per live capture, one while it is not live; buffers
//! are reallocated when the compositor's constraints change (ext
//! `buffer_size`/formats, `failed(buffer_constraints)`, a new size from
//! hyperwm-toplevel-export).
//!
//! **Synchronisation** (dmabuf). At `ready` the dmabuf's fences are exported
//! (`hyperwm_vulkan::implicit_sync::export_sync_file(fd, DmabufAccess::Read)`;
//! `ENOTTY`: none) and handed to `Renderer::external_content_changed` as the acquire
//! fence, then the frame is published on the [`LiveTexture`]. The frame it
//! replaces is retired: `Renderer::external_release_fence` gives the fence
//! of the last submitted frame that sampled it; the buffer goes back to the
//! compositor only after that fence signalled (an `EventLoop::add_fd`
//! `READABLE` wait on the sync file, never a blocking wait), and the fence
//! is also imported into the dmabuf
//! (`dmabuf_sync::import_sync_file(fd, fence, false)`, ignoring `ENOTTY`).
//! The published buffer is never handed to the compositor.
//!
//! **Frames.** ext: one session per capture
//! (`create_session(source, options)`, `paint_cursors` from
//! [`LiveOptions::paint_cursor`]); each frame attaches a free buffer,
//! damages it whole (`damage_buffer(0, 0, w, h)`) and calls `capture`;
//! `transform` sets [`BufferTransform`], `ready` publishes, `failed`
//! (`unknown`: retried once; `buffer_constraints`: buffers reallocated, then
//! retried; `stopped`: [`StopReason::SourceGone`]). Session `stopped`:
//! [`StopReason::SourceGone`]. hyperwm-toplevel-export: a new frame object
//! per frame (`overlay_cursor` from `paint_cursor`), `buffer`/
//! `linux_dmabuf`/`buffer_done` give the constraints, `copy(buffer,
//! ignore_damage = 1)`, `flags` `y_invert` = [`BufferTransform::Flipped180`],
//! `ready` publishes, `failed` before any frame: [`StopReason::Refused`],
//! later: retried once, then [`StopReason::SourceGone`] (the window closed).
//! A `wl_display.sync` follows each `capture_toplevel`: a frame object that
//! got no event before its `done` was never made, so it is forgotten
//! without a request and the capture stops with [`StopReason::SourceGone`].
//! HyperWM never needs this: for a handle it does not know (a window that
//! closed, a kiosk window) it still creates the frame and answers `failed`
//! (`crates/compositor/src/protocols/toplevel_export.rs`), which is the
//! refusal above. The probe is a safety net against a compositor that
//! makes no frame object, where any request on the id would be the fatal
//! `invalid object` error that ends the whole connection; it costs one
//! round trip per frame and is kept because the fake in
//! `tests/capture_gpu.rs` and its gone-window test exercise it.
//! wlr-screencopy as hyperwm-toplevel-export (`copy`, `flags`, `ready`,
//! `failed`).
//!
//! **Demand.** A live capture requests frames continuously (the next when
//! the previous is published) while [`LiveCapture::is_live`] and the
//! texture's demand count is above zero (an element shows it); with
//! demand zero it requests none ([`CaptureState::Paused`], the last frame is
//! kept). Not live: one frame as soon as there is demand, then one per
//! [`LiveCapture::capture_frame`]. This is QML's `ScreencopyView` (`live`,
//! `captureFrame()`, `hasContent`, `sourceSize`, `stopped`) as Quickshell
//! documents it.
//!
//! Dropping the [`LiveCapture`] destroys the session or frame, frees the
//! buffers once the renderer released them, and clears the texture's frame.

mod backend;
mod buffers;

use std::cell::{Cell, RefCell};
use std::fmt;
use std::os::fd::{AsFd, OwnedFd};
use std::rc::Rc;
use std::time::Duration;

use hypertk_core::geom::IRect;
use hypertk_core::{EventLoop, Interest, Registration, Subscription};
use hypertk_protocols::{
    GlobalList, ext_image_capture_source_v1 as ext_source, ext_image_copy_capture_v1 as ext_copy,
    hyperwm_toplevel_export_v1 as export, linux_dmabuf_v1, wayland,
    wlr_screencopy_unstable_v1 as wlr, xdg_output_unstable_v1 as xdg_output,
};
use hypertk_render::{Renderer, Texture, TextureFormat};
use hypertk_scene::{LiveFrame, LiveTexture};
use hypertk_wayland_client::{Connection, Proxy, Sp};
use hyperwm_vulkan::format::format_info;
use hyperwm_vulkan::implicit_sync::{self, DmabufAccess};
use hyperwm_vulkan::sync::wait_sync_file;
use hyperwm_vulkan::vk;

#[doc(no_inline)]
pub use hypertk_scene::BufferTransform;

pub(crate) use backend::{Constraints, Event as BackendEvent, Failure, Session, Target};
pub(crate) use buffers::{
    Backing, CaptureBuffer, DRM_FORMAT_MOD_INVALID, DRM_FORMAT_MOD_LINEAR, READABLE_SHM_FORMATS,
    shm_format, shm_is_opaque, to_rgba,
};

use crate::error::Error;
use crate::toplevels::Toplevel;

/// What to capture.
#[derive(Clone, Debug, PartialEq)]
pub enum CaptureSource {
    /// A window of [`Toplevels`](crate::Toplevels).
    Toplevel(Toplevel),
    /// A window by its HyperWM address (`hypertk-svc-hyperwm`'s
    /// `Address`, as `j/clients` reports it); hyperwm-toplevel-export only.
    HyperwmWindow(u64),
    /// An output: a `wl_output` proxy of the caller's connection
    /// (`hypertk::Screen::wl_output`).
    Output(Proxy),
}

/// The capture protocols the compositor offers (bound versions; 0: none).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct CaptureBackends {
    /// `ext_image_copy_capture_manager_v1`.
    pub ext_image_copy_capture: u32,
    /// `ext_output_image_capture_source_manager_v1`.
    pub ext_output_source: u32,
    /// `ext_foreign_toplevel_image_capture_source_manager_v1`.
    pub ext_toplevel_source: u32,
    /// `hyperwm_toplevel_export_manager_v1`.
    pub hyperwm_toplevel_export: u32,
    /// `zwlr_screencopy_manager_v1`.
    pub wlr_screencopy: u32,
    /// `zwp_linux_dmabuf_v1` (dmabuf buffers; else `wl_shm`).
    pub linux_dmabuf: u32,
}

/// The protocol a capture uses.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum CaptureBackend {
    /// ext-image-copy-capture-v1.
    ExtImageCopyCapture,
    /// hyperwm-toplevel-export-v1.
    HyperwmToplevelExport,
    /// wlr-screencopy-unstable-v1.
    WlrScreencopy,
}

/// Why a capture stopped.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum StopReason {
    /// The window closed or the output went away (QML's `stopped`; the
    /// shell restarts a thumbnail a few times).
    SourceGone,
    /// The compositor refused the capture before the first frame.
    Refused,
    /// No usable buffer format or device.
    Unsupported,
    /// A system or Vulkan failure (logged).
    Error,
}

/// Where a live capture stands.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum CaptureState {
    /// Negotiating constraints and buffers; no frame yet.
    Starting,
    /// Frames arrive (or one arrived and the capture is not live).
    Running,
    /// Nothing shows the texture: no frames are requested.
    Paused,
    /// Ended; the last frame stays on the texture until the capture is
    /// dropped.
    Stopped(StopReason),
}

/// What a [`LiveCapture`] reports.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum CaptureEvent {
    /// A frame was published on the texture (its size in buffer pixels).
    Frame {
        /// Width.
        width: u32,
        /// Height.
        height: u32,
    },
    /// The state changed.
    State(CaptureState),
}

/// Options of a live capture.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct LiveOptions {
    /// Draw the cursor into the frames (QML's `paintCursor`).
    pub paint_cursor: bool,
    /// Capture continuously (QML's `live`); otherwise one frame, and one
    /// per [`LiveCapture::capture_frame`].
    pub live: bool,
}

/// The `zxdg_output_v1` of one output (logical sizes for screenshots).
pub(crate) struct XdgOutput {
    pub output: Proxy,
    pub xdg: Sp<xdg_output::CcZxdgOutputV1>,
    pub logical_size: Rc<Cell<Option<(i32, i32)>>>,
    /// Woken by `logical_size`.
    pub waker: Rc<RefCell<Option<std::task::Waker>>>,
}

/// A buffer kept until the renderer's release fence signals (a dropped
/// live capture's published frame).
struct Grave {
    fence: OwnedFd,
    _buffer: CaptureBuffer,
    _registration: Option<Registration>,
}

/// The globals and the renderer shared by every capture of a connection.
pub(crate) struct CaptureInner {
    pub(crate) renderer: Rc<RefCell<Renderer>>,
    pub(crate) vulkan: hyperwm_vulkan::Context,
    pub(crate) shm: Sp<wayland::CcWlShm>,
    pub(crate) dmabuf: Option<Sp<linux_dmabuf_v1::CcZwpLinuxDmabufV1>>,
    /// The compositor's dmabuf formats and modifiers (version 3 events).
    dmabuf_modifiers: Rc<RefCell<Vec<(u32, u64)>>>,
    pub(crate) ext_copy: Option<Sp<ext_copy::CcExtImageCopyCaptureManagerV1>>,
    pub(crate) ext_output_source: Option<Sp<ext_source::CcExtOutputImageCaptureSourceManagerV1>>,
    pub(crate) ext_toplevel_source:
        Option<Sp<ext_source::CcExtForeignToplevelImageCaptureSourceManagerV1>>,
    pub(crate) toplevel_export: Option<Sp<export::CcHyperwmToplevelExportManagerV1>>,
    pub(crate) screencopy: Option<Sp<wlr::CcZwlrScreencopyManagerV1>>,
    pub(crate) xdg_output_manager: Option<Sp<xdg_output::CcZxdgOutputManagerV1>>,
    pub(crate) xdg_outputs: RefCell<Vec<XdgOutput>>,
    graveyard: RefCell<Vec<Grave>>,
}

impl Drop for CaptureInner {
    fn drop(&mut self) {
        for output in self.xdg_outputs.borrow_mut().drain(..) {
            output.xdg.send_destroy();
        }
        if let Some(manager) = &self.xdg_output_manager {
            manager.send_destroy();
        }
        if let Some(manager) = &self.ext_copy {
            manager.send_destroy();
        }
        if let Some(manager) = &self.ext_output_source {
            manager.send_destroy();
        }
        if let Some(manager) = &self.ext_toplevel_source {
            manager.send_destroy();
        }
        if let Some(manager) = &self.toplevel_export {
            manager.send_destroy();
        }
        if let Some(manager) = &self.screencopy {
            manager.send_destroy();
        }
        if let Some(dmabuf) = &self.dmabuf {
            dmabuf.send_destroy();
        }
    }
}

impl CaptureInner {
    /// The protocol target of a source; `Err(None)` for a closed toplevel.
    pub(crate) fn target(&self, source: &CaptureSource) -> Result<Target, Option<Error>> {
        match source {
            CaptureSource::Toplevel(toplevel) => {
                if toplevel.is_closed() {
                    return Err(None);
                }
                if let Some(handle) = toplevel.ext_handle()
                    && self.ext_copy.is_some()
                    && self.ext_toplevel_source.is_some()
                {
                    return Ok(Target::ExtToplevel(handle));
                }
                if let Some(handle) = toplevel.wlr_handle()
                    && self
                        .toplevel_export
                        .as_ref()
                        .is_some_and(|m| m.version() >= 2)
                {
                    return Ok(Target::ExportHandle(handle));
                }
                Err(Some(Error::Unsupported(
                    "no capture protocol for windows (ext-image-copy-capture with an ext handle, or hyperwm-toplevel-export version 2)"
                        .into(),
                )))
            }
            CaptureSource::HyperwmWindow(address) => {
                if self.toplevel_export.is_some() {
                    Ok(Target::ExportAddress(*address as u32))
                } else {
                    Err(Some(Error::Unsupported(
                        "the compositor has no hyperwm_toplevel_export_manager_v1".into(),
                    )))
                }
            }
            CaptureSource::Output(output) => {
                if output.is_destroyed() {
                    return Err(None);
                }
                if self.ext_copy.is_some() && self.ext_output_source.is_some() {
                    Ok(Target::ExtOutput(output.clone()))
                } else if self.screencopy.is_some() {
                    Ok(Target::WlrOutput(output.clone()))
                } else {
                    Err(Some(Error::Unsupported(
                        "no capture protocol for outputs (ext-image-copy-capture or wlr-screencopy)"
                            .into(),
                    )))
                }
            }
        }
    }

    /// The dmabuf format and modifiers to allocate for `constraints`, when
    /// the device and the compositor fit (module docs).
    fn dmabuf_choice(
        &self,
        constraints: &Constraints,
        backend: CaptureBackend,
    ) -> Option<(u32, Vec<u64>)> {
        self.dmabuf.as_ref()?;
        let extensions = self.vulkan.extensions();
        if !extensions.dmabuf || !extensions.semaphore_sync_fd {
            return None;
        }
        let info = self.vulkan.info();
        let nodes: Vec<u64> = [info.render_node, info.primary_node]
            .into_iter()
            .flatten()
            .map(|n| n.dev_t())
            .collect();
        if nodes.is_empty() {
            // A device without DRM nodes (a software rasteriser) cannot be
            // the compositor's.
            return None;
        }
        if backend == CaptureBackend::ExtImageCopyCapture
            && !constraints.device.is_some_and(|d| nodes.contains(&d))
        {
            return None;
        }
        let (width, height) = (constraints.width, constraints.height);
        let compositor = self.dmabuf_modifiers.borrow();
        for (fourcc, offered) in &constraints.dmabuf {
            if format_info(*fourcc).is_none() {
                continue;
            }
            let mut candidates: Vec<u64> = if offered.is_empty() {
                compositor
                    .iter()
                    .filter(|(f, _)| f == fourcc)
                    .map(|(_, m)| *m)
                    .collect()
            } else {
                offered.clone()
            };
            if candidates.is_empty() {
                candidates.push(DRM_FORMAT_MOD_LINEAR);
            }
            candidates.retain(|m| *m != DRM_FORMAT_MOD_INVALID);
            let usable: Vec<u64> = if extensions.drm_format_modifier {
                let ours = self
                    .vulkan
                    .format_modifiers(*fourcc, vk::ImageUsageFlags::SAMPLED);
                candidates
                    .into_iter()
                    .filter(|m| ours.iter().any(|o| o.modifier == *m))
                    .filter(|m| {
                        self.vulkan.supports_dmabuf_image(
                            *fourcc,
                            *m,
                            vk::ImageUsageFlags::SAMPLED,
                            width,
                            height,
                        )
                    })
                    .collect()
            } else if candidates.contains(&DRM_FORMAT_MOD_LINEAR)
                && self.vulkan.supports_dmabuf_image(
                    *fourcc,
                    DRM_FORMAT_MOD_LINEAR,
                    vk::ImageUsageFlags::SAMPLED,
                    width,
                    height,
                )
            {
                vec![DRM_FORMAT_MOD_LINEAR]
            } else {
                Vec::new()
            };
            if !usable.is_empty() {
                return Some((*fourcc, usable));
            }
        }
        None
    }

    /// Keeps `buffer` until `fence` signals.
    fn bury(self: &Rc<Self>, fence: OwnedFd, buffer: CaptureBuffer) {
        let weak = Rc::downgrade(self);
        let registration = EventLoop::current().and_then(|event_loop| {
            event_loop
                .add_fd(fence.as_fd(), Interest::READABLE, move |_| {
                    if let Some(inner) = weak.upgrade() {
                        inner.sweep_graveyard();
                    }
                })
                .ok()
        });
        self.graveyard.borrow_mut().push(Grave {
            fence,
            _buffer: buffer,
            _registration: registration,
        });
        self.sweep_graveyard();
    }

    /// Frees the buried buffers whose fence signalled.
    fn sweep_graveyard(&self) {
        let done: Vec<Grave> = {
            let mut graves = self.graveyard.borrow_mut();
            let mut done = Vec::new();
            let mut i = 0;
            while i < graves.len() {
                if wait_sync_file(graves[i].fence.as_fd(), Some(Duration::ZERO)).unwrap_or(true) {
                    done.push(graves.swap_remove(i));
                } else {
                    i += 1;
                }
            }
            done
        };
        drop(done);
    }
}

/// The capture protocols of a connection and the renderer that receives the
/// frames. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct Capture {
    pub(crate) inner: Rc<CaptureInner>,
}

impl fmt::Debug for Capture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Capture")
            .field("backends", &self.backends())
            .finish_non_exhaustive()
    }
}

impl Capture {
    /// Binds whichever capture globals, `zwp_linux_dmabuf_v1`, `wl_shm` and
    /// `zxdg_output_manager_v1` the compositor has, on `conn`. `renderer`
    /// and `vulkan` are the `App`'s (`App::renderer`, `App::vulkan`). Never
    /// fails for a missing capture protocol (a capture then fails with
    /// [`Error::Unsupported`]); fails when `wl_shm` is missing.
    pub fn new(
        conn: &Connection,
        globals: &GlobalList,
        renderer: Rc<RefCell<Renderer>>,
        vulkan: &hyperwm_vulkan::Context,
    ) -> Result<Capture, Error> {
        let _ = conn;
        let shm = wayland::CcWlShm::new(globals.bind(&wayland::WL_SHM_INTERFACE, 1..=1)?);
        // Version 3 announces the formats and modifiers the compositor
        // imports (`modifier` events), which hyperwm-toplevel-export and
        // wlr-screencopy do not name.
        let dmabuf = globals
            .bind(&linux_dmabuf_v1::ZWP_LINUX_DMABUF_V1_INTERFACE, 3..=3)
            .ok()
            .map(linux_dmabuf_v1::CcZwpLinuxDmabufV1::new);
        let dmabuf_modifiers = Rc::new(RefCell::new(Vec::new()));
        if let Some(dmabuf) = &dmabuf {
            let list = dmabuf_modifiers.clone();
            dmabuf.set_modifier(move |_, format, hi, lo| {
                list.borrow_mut()
                    .push((format, (u64::from(hi) << 32) | u64::from(lo)));
            });
        }
        let inner = CaptureInner {
            renderer,
            vulkan: vulkan.clone(),
            shm,
            dmabuf,
            dmabuf_modifiers,
            ext_copy: globals
                .bind(
                    &ext_copy::EXT_IMAGE_COPY_CAPTURE_MANAGER_V1_INTERFACE,
                    1..=1,
                )
                .ok()
                .map(ext_copy::CcExtImageCopyCaptureManagerV1::new),
            ext_output_source: globals
                .bind(
                    &ext_source::EXT_OUTPUT_IMAGE_CAPTURE_SOURCE_MANAGER_V1_INTERFACE,
                    1..=1,
                )
                .ok()
                .map(ext_source::CcExtOutputImageCaptureSourceManagerV1::new),
            ext_toplevel_source: globals
                .bind(
                    &ext_source::EXT_FOREIGN_TOPLEVEL_IMAGE_CAPTURE_SOURCE_MANAGER_V1_INTERFACE,
                    1..=1,
                )
                .ok()
                .map(ext_source::CcExtForeignToplevelImageCaptureSourceManagerV1::new),
            toplevel_export: globals
                .bind(&export::HYPERWM_TOPLEVEL_EXPORT_MANAGER_V1_INTERFACE, 1..=2)
                .ok()
                .map(export::CcHyperwmToplevelExportManagerV1::new),
            screencopy: globals
                .bind(&wlr::ZWLR_SCREENCOPY_MANAGER_V1_INTERFACE, 1..=3)
                .ok()
                .map(wlr::CcZwlrScreencopyManagerV1::new),
            xdg_output_manager: globals
                .bind(&xdg_output::ZXDG_OUTPUT_MANAGER_V1_INTERFACE, 1..=3)
                .ok()
                .map(xdg_output::CcZxdgOutputManagerV1::new),
            xdg_outputs: RefCell::new(Vec::new()),
            graveyard: RefCell::new(Vec::new()),
        };
        Ok(Capture {
            inner: Rc::new(inner),
        })
    }

    /// The bound capture protocols.
    pub fn backends(&self) -> CaptureBackends {
        let i = &self.inner;
        CaptureBackends {
            ext_image_copy_capture: i.ext_copy.as_ref().map_or(0, |m| m.version()),
            ext_output_source: i.ext_output_source.as_ref().map_or(0, |m| m.version()),
            ext_toplevel_source: i.ext_toplevel_source.as_ref().map_or(0, |m| m.version()),
            hyperwm_toplevel_export: i.toplevel_export.as_ref().map_or(0, |m| m.version()),
            wlr_screencopy: i.screencopy.as_ref().map_or(0, |m| m.version()),
            linux_dmabuf: i.dmabuf.as_ref().map_or(0, |m| m.version()),
        }
    }

    /// Starts a live capture of `source` (module docs). The capture
    /// negotiates on the loop; frames appear on [`LiveCapture::texture`].
    pub fn live(&self, source: CaptureSource, options: LiveOptions) -> Result<LiveCapture, Error> {
        let target = self.inner.target(&source);
        let texture = LiveTexture::new();
        let live = Rc::new(LiveInner {
            capture: self.inner.clone(),
            source,
            texture: texture.clone(),
            callbacks: Callbacks::new(),
            state: RefCell::new(LiveState {
                phase: Some(CaptureState::Starting),
                live: options.live,
                frame_wanted: !options.live,
                ..LiveState::default()
            }),
            demand: RefCell::new(None),
            dropped: Cell::new(false),
        });
        match target {
            Err(None) => {
                // A closed window fails at once.
                live.state.borrow_mut().phase = Some(CaptureState::Stopped(StopReason::SourceGone));
            }
            Err(Some(error)) => return Err(error),
            Ok(target) => {
                let weak = Rc::downgrade(&live);
                let handler: Rc<dyn Fn(BackendEvent)> = Rc::new(move |event| {
                    if let Some(live) = weak.upgrade() {
                        handle_event(&live, event);
                    }
                });
                let session = Session::start(&self.inner, target, options.paint_cursor, handler)?;
                live.state.borrow_mut().session = Some(Rc::new(session));
                let weak = Rc::downgrade(&live);
                let subscription = texture.subscribe_demand(move |count| {
                    if let Some(live) = weak.upgrade() {
                        demand_changed(&live, count);
                    }
                });
                *live.demand.borrow_mut() = Some(subscription);
                pump(&live);
            }
        }
        Ok(LiveCapture { inner: live })
    }
}

/// A shared callback.
type Callback<E> = Rc<RefCell<dyn FnMut(&E)>>;

/// A list of callbacks with subscription ids (callbacks run outside every
/// borrow; one that is running is skipped by a nested emission).
struct Callbacks<E: ?Sized> {
    next: Cell<u64>,
    list: RefCell<Vec<(u64, Callback<E>)>>,
}

impl<E: ?Sized + 'static> Callbacks<E> {
    fn new() -> Rc<Callbacks<E>> {
        Rc::new(Callbacks {
            next: Cell::new(1),
            list: RefCell::new(Vec::new()),
        })
    }

    fn subscribe(self: &Rc<Self>, callback: impl FnMut(&E) + 'static) -> Subscription {
        let id = self.next.get();
        self.next.set(id + 1);
        self.list
            .borrow_mut()
            .push((id, Rc::new(RefCell::new(callback))));
        let weak = Rc::downgrade(self);
        Subscription::new(move || {
            if let Some(callbacks) = weak.upgrade() {
                let removed = {
                    let mut list = callbacks.list.borrow_mut();
                    list.iter()
                        .position(|(other, _)| *other == id)
                        .map(|index| list.remove(index))
                };
                drop(removed);
            }
        })
    }

    fn emit(&self, event: &E) {
        let snapshot: Vec<(u64, Callback<E>)> = self.list.borrow().clone();
        for (id, callback) in snapshot {
            let present = self.list.borrow().iter().any(|(other, _)| *other == id);
            if !present {
                continue;
            }
            if let Ok(mut callback) = callback.try_borrow_mut() {
                callback(event);
            }
        }
    }
}

/// How a capture buffer is used.
enum SlotUse {
    Free,
    /// Attached to the frame in flight.
    Capturing,
    /// Its content is the texture's frame.
    Published,
    /// Retired: waiting for the renderer's release fence.
    Releasing {
        fence: OwnedFd,
        registration: Option<Registration>,
    },
}

struct Slot {
    id: u64,
    buffer: CaptureBuffer,
    use_: SlotUse,
    /// Allocated for older constraints: dropped once free.
    stale: bool,
}

/// What a live capture does after its state borrow is released.
enum Action {
    Publish(Option<LiveFrame>),
    Emit(CaptureEvent),
}

#[derive(Default)]
struct LiveState {
    phase: Option<CaptureState>,
    live: bool,
    session: Option<Rc<Session>>,
    backend: Option<CaptureBackend>,
    constraints: Option<Constraints>,
    /// A frame object waits for its constraints (`buffer_done`).
    awaiting_constraints: bool,
    /// The frame's constraints are known; a buffer is to be attached.
    negotiated: bool,
    in_flight: Option<u64>,
    published: Option<u64>,
    slots: Vec<Slot>,
    next_slot: u64,
    /// The texture of the `wl_shm` path, its size and format.
    shm_texture: Option<(Texture, (u32, u32), TextureFormat)>,
    /// Not live: a frame was asked for.
    frame_wanted: bool,
    frames: u64,
    retried: bool,
    constraint_failures: u32,
    /// dmabuf failed: `wl_shm` from now on.
    force_shm: bool,
    source_size: Option<(u32, u32)>,
    serial: u64,
}

impl LiveState {
    fn phase(&self) -> CaptureState {
        self.phase.unwrap_or(CaptureState::Starting)
    }

    fn is_stopped(&self) -> bool {
        matches!(self.phase(), CaptureState::Stopped(_))
    }

    fn slot_mut(&mut self, id: u64) -> Option<&mut Slot> {
        self.slots.iter_mut().find(|s| s.id == id)
    }

    fn max_slots(&self) -> usize {
        if self.live { 3 } else { 1 }
    }

    /// Changes the phase; the event to emit when it changed.
    fn set_phase(&mut self, phase: CaptureState, actions: &mut Vec<Action>) {
        if self.phase() != phase {
            self.phase = Some(phase);
            actions.push(Action::Emit(CaptureEvent::State(phase)));
        }
    }
}

struct LiveInner {
    capture: Rc<CaptureInner>,
    source: CaptureSource,
    texture: LiveTexture,
    callbacks: Rc<Callbacks<CaptureEvent>>,
    state: RefCell<LiveState>,
    demand: RefCell<Option<Subscription>>,
    /// The `LiveCapture` was dropped: nothing more happens.
    dropped: Cell<bool>,
}

/// Runs actions with no borrow held.
fn run(live: &Rc<LiveInner>, actions: Vec<Action>) {
    for action in actions {
        if live.dropped.get() {
            return;
        }
        match action {
            Action::Publish(frame) => live.texture.set_frame(frame),
            Action::Emit(event) => live.callbacks.emit(&event),
        }
    }
}

/// Stops the capture: the session's objects are destroyed, the last frame
/// stays.
fn stop(live: &Rc<LiveInner>, reason: StopReason, actions: &mut Vec<Action>) {
    let session = {
        let mut st = live.state.borrow_mut();
        if st.is_stopped() {
            return;
        }
        st.set_phase(CaptureState::Stopped(reason), actions);
        st.awaiting_constraints = false;
        st.negotiated = false;
        if let Some(id) = st.in_flight.take()
            && let Some(slot) = st.slot_mut(id)
        {
            slot.use_ = SlotUse::Free;
        }
        st.session.take()
    };
    if reason == StopReason::Error || reason == StopReason::Unsupported {
        log::warn!("a capture of {:?} stopped: {reason:?}", live.source);
    }
    drop(session);
}

fn demand_changed(live: &Rc<LiveInner>, count: usize) {
    if live.dropped.get() {
        return;
    }
    let mut actions = Vec::new();
    {
        let mut st = live.state.borrow_mut();
        match st.phase() {
            CaptureState::Running if count == 0 => {
                st.set_phase(CaptureState::Paused, &mut actions);
            }
            CaptureState::Paused if count > 0 => {
                st.set_phase(CaptureState::Running, &mut actions);
            }
            _ => {}
        }
    }
    run(live, actions);
    pump(live);
}

/// Returns retired buffers whose release fence signalled (and drops stale
/// free ones).
fn reclaim(st: &mut LiveState) {
    for slot in &mut st.slots {
        if let SlotUse::Releasing { fence, .. } = &slot.use_
            && wait_sync_file(fence.as_fd(), Some(Duration::ZERO)).unwrap_or(true)
        {
            slot.use_ = SlotUse::Free;
        }
    }
    let max = st.max_slots();
    let mut free_kept = 0usize;
    let busy = st
        .slots
        .iter()
        .filter(|s| !matches!(s.use_, SlotUse::Free))
        .count();
    st.slots.retain(|slot| {
        if !matches!(slot.use_, SlotUse::Free) {
            return true;
        }
        if slot.stale || busy + free_kept >= max {
            return false;
        }
        free_kept += 1;
        true
    });
}

/// Requests the next frame when one is wanted and nothing is in flight.
fn pump(live: &Rc<LiveInner>) {
    if live.dropped.get() {
        return;
    }
    let demand = live.texture.demand_count();
    let session = {
        let mut st = live.state.borrow_mut();
        if st.is_stopped() {
            return;
        }
        reclaim(&mut st);
        if st.in_flight.is_some() || st.awaiting_constraints {
            return;
        }
        if demand == 0 || !(st.live || st.frame_wanted) {
            return;
        }
        if st.negotiated {
            None
        } else {
            st.session.clone()
        }
    };
    let mut actions = Vec::new();
    match session {
        None => attach_buffer(live, &mut actions),
        Some(session) => match session.begin_frame() {
            Ok(Some(constraints)) => {
                {
                    let mut st = live.state.borrow_mut();
                    st.negotiated = true;
                    st.constraints = Some(constraints);
                }
                attach_buffer(live, &mut actions);
            }
            Ok(None) => live.state.borrow_mut().awaiting_constraints = true,
            Err(Error::Gone) => stop(live, StopReason::SourceGone, &mut actions),
            Err(Error::Unsupported(what)) => {
                log::warn!("capture: {what}");
                stop(live, StopReason::Unsupported, &mut actions);
            }
            Err(e) => {
                log::warn!("capture: {e}");
                stop(live, StopReason::Error, &mut actions);
            }
        },
    }
    run(live, actions);
}

/// The buffer mode for the constraints: dmabuf `(fourcc, modifiers)` or
/// `wl_shm` format.
enum Mode {
    Dmabuf(u32, Vec<u64>),
    Shm(u32),
}

fn choose_mode(live: &LiveInner, st: &LiveState, constraints: &Constraints) -> Option<Mode> {
    let backend = st.session.as_ref().map(|s| s.backend())?;
    if !st.force_shm
        && let Some((fourcc, modifiers)) = live.capture.dmabuf_choice(constraints, backend)
    {
        return Some(Mode::Dmabuf(fourcc, modifiers));
    }
    READABLE_SHM_FORMATS
        .iter()
        .find(|f| constraints.shm_formats.contains(f))
        .map(|f| Mode::Shm(*f))
}

/// Attaches a free (or new) buffer to the negotiated frame and captures.
fn attach_buffer(live: &Rc<LiveInner>, actions: &mut Vec<Action>) {
    let mut st = live.state.borrow_mut();
    let Some(constraints) = st.constraints.clone() else {
        return;
    };
    if constraints.width == 0 || constraints.height == 0 {
        drop(st);
        stop(live, StopReason::Unsupported, actions);
        return;
    }
    let Some(mode) = choose_mode(live, &st, &constraints) else {
        drop(st);
        log::warn!(
            "capture: no usable buffer format among wl_shm {:?} and dmabuf {:?}",
            constraints.shm_formats,
            constraints
                .dmabuf
                .iter()
                .map(|(f, _)| *f)
                .collect::<Vec<_>>()
        );
        stop(live, StopReason::Unsupported, actions);
        return;
    };
    let (is_dmabuf, format) = match &mode {
        Mode::Dmabuf(fourcc, _) => (true, *fourcc),
        Mode::Shm(format) => (false, *format),
    };
    let (width, height) = (constraints.width, constraints.height);
    for slot in &mut st.slots {
        if !slot.buffer.fits(width, height, is_dmabuf, format) {
            slot.stale = true;
        }
    }
    reclaim(&mut st);
    let free = st
        .slots
        .iter()
        .find(|s| matches!(s.use_, SlotUse::Free))
        .map(|s| s.id);
    let id = match free {
        Some(id) => id,
        None if st.slots.len() < st.max_slots() => {
            let buffer = match &mode {
                Mode::Shm(format) => CaptureBuffer::shm(
                    &live.capture.shm,
                    width,
                    height,
                    *format,
                    constraints.shm_stride,
                ),
                Mode::Dmabuf(fourcc, modifiers) => {
                    let Ok(mut renderer) = live.capture.renderer.try_borrow_mut() else {
                        // Rendering: try again from the loop.
                        drop(st);
                        defer_pump(live);
                        return;
                    };
                    CaptureBuffer::dmabuf(
                        live.capture
                            .dmabuf
                            .as_ref()
                            .expect("dmabuf mode without linux-dmabuf"),
                        &live.capture.vulkan,
                        &mut renderer,
                        width,
                        height,
                        *fourcc,
                        modifiers.clone(),
                    )
                }
            };
            match buffer {
                Ok(buffer) => {
                    log::debug!(
                        "capture of {:?}: a {width}×{height} {} buffer (format {format:#x})",
                        live.source,
                        if is_dmabuf { "dmabuf" } else { "wl_shm" }
                    );
                    st.next_slot += 1;
                    let id = st.next_slot;
                    st.slots.push(Slot {
                        id,
                        buffer,
                        use_: SlotUse::Free,
                        stale: false,
                    });
                    id
                }
                Err(e) if is_dmabuf => {
                    log::info!("capture: a dmabuf buffer failed ({e}); using wl_shm");
                    st.force_shm = true;
                    drop(st);
                    attach_buffer(live, actions);
                    return;
                }
                Err(e) => {
                    drop(st);
                    log::warn!("capture: allocating a buffer failed: {e}");
                    stop(live, StopReason::Error, actions);
                    return;
                }
            }
        }
        // Every buffer is busy: a release brings the next one.
        None => return,
    };
    let session = st.session.clone();
    let Some(session) = session else {
        return;
    };
    let slot = st.slot_mut(id).expect("the slot just found");
    slot.use_ = SlotUse::Capturing;
    let wl_buffer = slot.buffer.wl_buffer.clone();
    st.in_flight = Some(id);
    st.negotiated = false;
    drop(st);
    if let Err(e) = session.capture(&wl_buffer, width, height) {
        let reason = if matches!(e, Error::Gone) {
            StopReason::SourceGone
        } else {
            log::warn!("capture: {e}");
            StopReason::Error
        };
        stop(live, reason, actions);
    }
}

/// Runs [`pump`] from the loop (the renderer was busy).
fn defer_pump(live: &Rc<LiveInner>) {
    let weak = Rc::downgrade(live);
    if let Some(event_loop) = EventLoop::current() {
        event_loop
            .add_idle(move || {
                if let Some(live) = weak.upgrade() {
                    pump(&live);
                }
            })
            .detach();
    }
}

fn handle_event(live: &Rc<LiveInner>, event: BackendEvent) {
    if live.dropped.get() {
        return;
    }
    let mut actions = Vec::new();
    match event {
        BackendEvent::Constraints(constraints) => {
            let proceed = {
                let mut st = live.state.borrow_mut();
                if st.backend.is_none() {
                    st.backend = st.session.as_ref().map(|s| s.backend());
                }
                st.source_size = Some((constraints.width, constraints.height));
                if st.constraints.as_ref() != Some(&constraints) {
                    st.constraint_failures = 0;
                }
                st.constraints = Some(constraints);
                let proceed = st.awaiting_constraints;
                if proceed {
                    st.awaiting_constraints = false;
                    st.negotiated = true;
                }
                proceed
            };
            if proceed {
                attach_buffer(live, &mut actions);
            }
            run(live, actions);
            pump(live);
        }
        BackendEvent::Ready(transform) => {
            if ready(live, transform, &mut actions) {
                run(live, actions);
                pump(live);
            } else {
                run(live, actions);
            }
        }
        BackendEvent::Failed(failure) => {
            failed(live, failure, &mut actions);
            run(live, actions);
            pump(live);
        }
        BackendEvent::Stopped => {
            stop(live, StopReason::SourceGone, &mut actions);
            run(live, actions);
        }
    }
}

/// Copies `wl_shm` pixels into the shm texture; returns its id and size.
fn upload_shm(
    renderer: &mut Renderer,
    texture: &mut Option<(Texture, (u32, u32), TextureFormat)>,
    buffer: &CaptureBuffer,
) -> Result<hypertk_scene::TextureId, Error> {
    let Backing::Shm {
        memory,
        format,
        stride,
    } = &buffer.backing
    else {
        return Err(Error::Invalid("not a wl_shm buffer".into()));
    };
    let (width, height) = (buffer.width, buffer.height);
    let data = memory.bytes();
    let (pixels, texture_format) = match *format {
        shm_format::ARGB8888 | shm_format::XRGB8888 => {
            let row = width as usize * 4;
            let mut pixels = Vec::with_capacity(row * height as usize);
            for y in 0..height as usize {
                let start = y * *stride as usize;
                pixels.extend_from_slice(&data[start..start + row]);
            }
            if shm_is_opaque(*format) {
                for px in pixels.as_chunks_mut::<4>().0 {
                    px[3] = 255;
                }
            }
            (pixels, TextureFormat::Bgra8Premultiplied)
        }
        other => (
            to_rgba(other, data, width, height, *stride)
                .ok_or_else(|| Error::Unsupported(format!("wl_shm format {other:#x}")))?,
            TextureFormat::Rgba8Premultiplied,
        ),
    };
    match texture {
        Some((existing, size, f)) if *size == (width, height) && *f == texture_format => {
            renderer.update_texture(
                existing,
                IRect::new(0, 0, width as i32, height as i32),
                &pixels,
            )?;
        }
        _ => {
            let created = renderer.create_texture(width, height, texture_format, &pixels, false)?;
            *texture = Some((created, (width, height), texture_format));
        }
    }
    Ok(texture.as_ref().expect("set above").0.id())
}

/// A frame is ready: publishes it and retires the previous one. False
/// when the work was deferred (the renderer was busy).
fn ready(live: &Rc<LiveInner>, transform: BufferTransform, actions: &mut Vec<Action>) -> bool {
    let Ok(mut renderer) = live.capture.renderer.try_borrow_mut() else {
        let weak = Rc::downgrade(live);
        if let Some(event_loop) = EventLoop::current() {
            event_loop
                .add_idle(move || {
                    if let Some(live) = weak.upgrade() {
                        handle_event(&live, BackendEvent::Ready(transform));
                    }
                })
                .detach();
        }
        return false;
    };
    let mut st = live.state.borrow_mut();
    let Some(id) = st.in_flight.take() else {
        return true;
    };
    let st = &mut *st;
    let Some(index) = st.slots.iter().position(|s| s.id == id) else {
        return true;
    };
    let (width, height) = (st.slots[index].buffer.width, st.slots[index].buffer.height);
    let is_dmabuf = matches!(st.slots[index].buffer.backing, Backing::Dmabuf { .. });
    let texture = if is_dmabuf {
        let Backing::Dmabuf { texture, fd, .. } = &st.slots[index].buffer.backing else {
            unreachable!("checked above");
        };
        let acquire = match implicit_sync::export_sync_file(fd.as_fd(), DmabufAccess::Read) {
            Ok(fence) => Some(fence),
            Err(e) if implicit_sync::is_unsupported(&e) => None,
            Err(e) => {
                log::debug!("exporting a captured dmabuf's fences failed: {e}");
                None
            }
        };
        if let Err(e) = renderer.external_content_changed(texture, acquire) {
            log::warn!("capture: {e}");
        }
        texture.id()
    } else {
        let result = upload_shm(&mut renderer, &mut st.shm_texture, &st.slots[index].buffer);
        st.slots[index].use_ = SlotUse::Free;
        match result {
            Ok(texture) => texture,
            Err(e) => {
                drop(renderer);
                log::warn!("capture: uploading a frame failed: {e}");
                st.set_phase(CaptureState::Stopped(StopReason::Error), actions);
                st.session = None;
                return false;
            }
        }
    };
    // Retire the frame it replaces (the published buffer is never handed to
    // the compositor).
    let new_published = if is_dmabuf {
        st.slots[index].use_ = SlotUse::Published;
        Some(st.slots[index].id)
    } else {
        None
    };
    let old = std::mem::replace(&mut st.published, new_published);
    if let Some(old) = old
        && let Some(old_slot) = st.slots.iter_mut().find(|s| s.id == old)
    {
        retire(live, &mut renderer, old_slot);
    }
    drop(renderer);
    st.serial += 1;
    st.frames += 1;
    st.retried = false;
    st.constraint_failures = 0;
    if !st.live {
        st.frame_wanted = false;
    }
    let frame = LiveFrame {
        texture,
        size: (width, height),
        transform,
        serial: st.serial,
    };
    actions.push(Action::Publish(Some(frame)));
    actions.push(Action::Emit(CaptureEvent::Frame { width, height }));
    let phase = if live.texture.demand_count() == 0 && st.live {
        CaptureState::Paused
    } else {
        CaptureState::Running
    };
    st.set_phase(phase, actions);
    true
}

/// Hands a retired dmabuf buffer back once the renderer's release fence
/// signalled.
fn retire(live: &Rc<LiveInner>, renderer: &mut Renderer, slot: &mut Slot) {
    let Backing::Dmabuf { texture, fd, .. } = &slot.buffer.backing else {
        slot.use_ = SlotUse::Free;
        return;
    };
    match renderer.external_release_fence(texture) {
        Ok(Some(fence)) => {
            // The compositor's implicit sync waits for it too.
            if let Err(e) =
                implicit_sync::import_sync_file(fd.as_fd(), fence.as_fd(), DmabufAccess::Read)
                && !implicit_sync::is_unsupported(&e)
            {
                log::debug!("importing a release fence into a dmabuf failed: {e}");
            }
            let weak = Rc::downgrade(live);
            let id = slot.id;
            let registration = EventLoop::current().and_then(|event_loop| {
                event_loop
                    .add_fd(fence.as_fd(), Interest::READABLE, move |_| {
                        let Some(live) = weak.upgrade() else {
                            return;
                        };
                        let registration = {
                            let mut st = live.state.borrow_mut();
                            match st.slot_mut(id) {
                                Some(slot) => {
                                    match std::mem::replace(&mut slot.use_, SlotUse::Free) {
                                        SlotUse::Releasing { registration, .. } => registration,
                                        other => {
                                            slot.use_ = other;
                                            None
                                        }
                                    }
                                }
                                None => None,
                            }
                        };
                        // Dropping the registration inside its own callback
                        // removes it.
                        drop(registration);
                        pump(&live);
                    })
                    .ok()
            });
            slot.use_ = SlotUse::Releasing {
                fence,
                registration,
            };
        }
        Ok(None) => slot.use_ = SlotUse::Free,
        Err(e) => {
            log::debug!("capture: no release fence ({e}); reusing the buffer");
            slot.use_ = SlotUse::Free;
        }
    }
}

fn failed(live: &Rc<LiveInner>, failure: Failure, actions: &mut Vec<Action>) {
    let (backend, frames, retried, dmabuf) = {
        let mut st = live.state.borrow_mut();
        let dmabuf = st.in_flight.take().is_some_and(|id| {
            st.slot_mut(id).is_some_and(|slot| {
                slot.use_ = SlotUse::Free;
                matches!(slot.buffer.backing, Backing::Dmabuf { .. })
            })
        });
        st.awaiting_constraints = false;
        st.negotiated = false;
        (
            st.session.as_ref().map(|s| s.backend()),
            st.frames,
            st.retried,
            dmabuf,
        )
    };
    let retry = |live: &Rc<LiveInner>| live.state.borrow_mut().retried = true;
    match (backend, failure) {
        (_, Failure::Stopped) => stop(live, StopReason::SourceGone, actions),
        (Some(CaptureBackend::ExtImageCopyCapture), Failure::BufferConstraints) => {
            let mut st = live.state.borrow_mut();
            st.constraint_failures += 1;
            if dmabuf {
                st.force_shm = true;
            }
            for slot in &mut st.slots {
                slot.stale = true;
            }
            if st.constraint_failures > 3 {
                drop(st);
                stop(live, StopReason::Unsupported, actions);
            }
        }
        (Some(CaptureBackend::ExtImageCopyCapture), _) => {
            if !retried {
                retry(live);
            } else {
                stop(live, StopReason::Error, actions);
            }
        }
        (_, _) => {
            if frames == 0 {
                if dmabuf {
                    // The compositor could not use the dmabuf: wl_shm.
                    let mut st = live.state.borrow_mut();
                    st.force_shm = true;
                    for slot in &mut st.slots {
                        slot.stale = true;
                    }
                } else {
                    stop(live, StopReason::Refused, actions);
                }
            } else if !retried {
                retry(live);
            } else {
                stop(live, StopReason::SourceGone, actions);
            }
        }
    }
}

/// A running capture; dropping it stops the capture. `!Send`.
pub struct LiveCapture {
    inner: Rc<LiveInner>,
}

impl fmt::Debug for LiveCapture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let st = self.inner.state.borrow();
        f.debug_struct("LiveCapture")
            .field("source", &self.inner.source)
            .field("state", &st.phase())
            .field("backend", &st.backend)
            .finish_non_exhaustive()
    }
}

impl Drop for LiveCapture {
    fn drop(&mut self) {
        let live = &self.inner;
        live.dropped.set(true);
        drop(live.demand.borrow_mut().take());
        let (session, slots, shm_texture) = {
            let mut st = live.state.borrow_mut();
            st.in_flight = None;
            st.published = None;
            (
                st.session.take(),
                std::mem::take(&mut st.slots),
                st.shm_texture.take(),
            )
        };
        drop(session);
        live.texture.set_frame(None);
        drop(shm_texture);
        let mut renderer = live.capture.renderer.try_borrow_mut().ok();
        for slot in slots {
            let fence = match slot.use_ {
                SlotUse::Releasing { fence, .. } => Some(fence),
                SlotUse::Published => match (&slot.buffer.backing, renderer.as_deref_mut()) {
                    (Backing::Dmabuf { texture, .. }, Some(renderer)) => {
                        renderer.external_release_fence(texture).ok().flatten()
                    }
                    _ => None,
                },
                _ => None,
            };
            match fence {
                Some(fence) => live.capture.bury(fence, slot.buffer),
                None => drop(slot.buffer),
            }
        }
    }
}

impl LiveCapture {
    /// The texture the frames are published on (give it to
    /// `hypertk::CaptureView::source`).
    pub fn texture(&self) -> LiveTexture {
        self.inner.texture.clone()
    }

    /// The source.
    pub fn source(&self) -> CaptureSource {
        self.inner.source.clone()
    }

    /// The protocol in use; `None` while starting.
    pub fn backend(&self) -> Option<CaptureBackend> {
        self.inner.state.borrow().backend
    }

    /// The state.
    pub fn state(&self) -> CaptureState {
        self.inner.state.borrow().phase()
    }

    /// The size of the source's frames in buffer pixels (QML's
    /// `sourceSize`), known from the constraints on.
    pub fn source_size(&self) -> Option<(u32, u32)> {
        self.inner.state.borrow().source_size
    }

    /// Whether frames are captured continuously.
    pub fn is_live(&self) -> bool {
        self.inner.state.borrow().live
    }

    /// Turns continuous capture on or off (the last frame stays).
    pub fn set_live(&self, live: bool) {
        {
            let mut st = self.inner.state.borrow_mut();
            if st.live == live {
                return;
            }
            st.live = live;
        }
        pump(&self.inner);
    }

    /// Captures one more frame (QML's `captureFrame()`); nothing while a
    /// frame is in flight or after the capture stopped.
    pub fn capture_frame(&self) {
        {
            let mut st = self.inner.state.borrow_mut();
            if st.is_stopped() || st.in_flight.is_some() || st.awaiting_constraints {
                return;
            }
            st.frame_wanted = true;
        }
        pump(&self.inner);
    }

    /// Calls `callback` after each frame and state change.
    pub fn subscribe(&self, callback: impl FnMut(&CaptureEvent) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }
}
