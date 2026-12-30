//! HyperTK, no upstream counterpart: the three capture protocols behind one
//! interface, written from ext-image-copy-capture-v1 with
//! ext-image-capture-source-v1, hyperwm-toplevel-export-v1 (version 2) and
//! wlr-screencopy-unstable-v1 (version 3).
//!
//! A [`Session`] captures one source. The driver (a live capture or a
//! screenshot) asks for a frame's constraints with [`Session::begin_frame`]
//! (ext-image-copy-capture knows them from the session's `done`;
//! hyperwm-toplevel-export and wlr-screencopy create a frame object per
//! frame and announce them with `buffer_done`), then hands a buffer to
//! [`Session::capture`]. The session reports through its handler, which is
//! never called while one of its own borrows is held.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use hypertk_core::geom::IRect;
use hypertk_protocols::{
    ext_foreign_toplevel_list_v1 as ext_list, ext_image_capture_source_v1 as ext_source,
    ext_image_copy_capture_v1 as ext_copy, hyperwm_toplevel_export_v1 as export, wayland,
    wlr_foreign_toplevel_management_unstable_v1 as wlr_toplevel, wlr_screencopy_unstable_v1 as wlr,
};
use hypertk_scene::BufferTransform;
use hypertk_wayland_client::{Proxy, Sp};

use super::{CaptureBackend, CaptureInner};
use crate::error::Error;

/// What a session captures and how.
#[derive(Clone, Debug)]
pub(crate) enum Target {
    /// ext-image-copy-capture of an ext foreign toplevel handle.
    ExtToplevel(Proxy),
    /// ext-image-copy-capture of a `wl_output`.
    ExtOutput(Proxy),
    /// hyperwm-toplevel-export by wlr foreign toplevel handle.
    ExportHandle(Proxy),
    /// hyperwm-toplevel-export by HyperWM window address.
    ExportAddress(u32),
    /// wlr-screencopy of a whole `wl_output`.
    WlrOutput(Proxy),
    /// wlr-screencopy of a region of a `wl_output` (logical coordinates).
    WlrRegion(Proxy, IRect),
}

impl Target {
    /// The protocol of the target.
    pub(crate) fn backend(&self) -> CaptureBackend {
        match self {
            Target::ExtToplevel(_) | Target::ExtOutput(_) => CaptureBackend::ExtImageCopyCapture,
            Target::ExportHandle(_) | Target::ExportAddress(_) => {
                CaptureBackend::HyperwmToplevelExport
            }
            Target::WlrOutput(_) | Target::WlrRegion(..) => CaptureBackend::WlrScreencopy,
        }
    }
}

/// The buffers the compositor accepts for a frame.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(crate) struct Constraints {
    /// The buffer size in pixels.
    pub width: u32,
    /// The buffer height.
    pub height: u32,
    /// `wl_shm` format codes (0 and 1 for ARGB8888 and XRGB8888, else the
    /// fourcc), in the compositor's order.
    pub shm_formats: Vec<u32>,
    /// The row stride hyperwm-toplevel-export and wlr-screencopy ask for.
    pub shm_stride: Option<u32>,
    /// dmabuf fourccs with their modifiers (empty: the protocol names
    /// none).
    pub dmabuf: Vec<(u32, Vec<u64>)>,
    /// The `dev_t` of ext-image-copy-capture's `dmabuf_device`.
    pub device: Option<u64>,
}

/// Why a frame failed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Failure {
    /// ext `unknown`; hyperwm-toplevel-export and wlr-screencopy `failed`.
    Unknown,
    /// ext `buffer_constraints`.
    BufferConstraints,
    /// ext `stopped`.
    Stopped,
}

/// What a session reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    /// The constraints are known (or changed).
    Constraints(Constraints),
    /// The frame was copied into the buffer.
    Ready(BufferTransform),
    /// The frame failed.
    Failed(Failure),
    /// The source is gone (ext session `stopped`).
    Stopped,
}

/// The frame object of the frame in flight.
enum Frame {
    None,
    Ext(Sp<ext_copy::CcExtImageCopyCaptureFrameV1>),
    Export(ExportFrame),
    Wlr(Sp<wlr::CcZwlrScreencopyFrameV1>),
}

impl Frame {
    fn destroy(&mut self) {
        match std::mem::replace(self, Frame::None) {
            Frame::None => {}
            Frame::Ext(frame) => frame.send_destroy(),
            Frame::Export(frame) => frame.release(),
            Frame::Wlr(frame) => frame.send_destroy(),
        }
    }
}

/// A hyperwm-toplevel-export frame object and whether the compositor made
/// it.
///
/// A compositor that makes no frame object when `capture_toplevel` names a
/// window it no longer has (a window that closed after the client last
/// heard of it, e.g. while the overview captures it live) sends nothing,
/// and the id stays unknown to it, so any later request on the frame
/// (`destroy`, when the capture stops) would be the fatal protocol error
/// `invalid object <id>`. HyperWM is not such a compositor: for an unknown
/// handle it creates the frame without a session and answers `failed`
/// (`crates/compositor/src/protocols/toplevel_export.rs`), so against
/// HyperWM the probe below is a safety net it does not need. It is kept
/// because the failure it guards against ends the whole connection, it
/// costs one round trip per frame, and the fake of `tests/capture_gpu.rs`
/// (`hyperwm_export_of_a_gone_window`) covers it. Every frame HyperWM does
/// make sends `buffer`/`buffer_done` or `failed` while it handles
/// `capture_toplevel`, so the `wl_display.sync` sent right after that
/// request tells ([`probe_export_frame`]): an event of the frame before
/// the callback's `done` means the frame exists. A frame without one is
/// forgotten on the client side only (the compositor sends no `delete_id`
/// for it, so its id is never reused) and the window counts as gone.
struct ExportFrame {
    frame: Sp<export::CcHyperwmToplevelExportFrameV1>,
    probe: Rc<FrameProbe>,
}

/// What is known of a [`ExportFrame`]'s existence.
#[derive(Default)]
struct FrameProbe {
    /// An event of the frame arrived: the compositor made it.
    confirmed: Cell<bool>,
    /// The `wl_display.sync` sent after `capture_toplevel` was answered.
    answered: Cell<bool>,
    /// The session let go of the frame before the answer: the answer
    /// destroys it (or forgets it).
    released: Cell<bool>,
}

impl ExportFrame {
    /// Destroys the frame object once it is known to exist: now when an
    /// event of it arrived, when the probe is answered while it is pending,
    /// never when the compositor did not make it.
    fn release(self) {
        if self.probe.confirmed.get() {
            self.frame.send_destroy();
        } else if !self.probe.answered.get() {
            self.probe.released.set(true);
        }
    }
}

struct SessionInner {
    capture: Rc<CaptureInner>,
    target: Target,
    paint_cursor: bool,
    handler: Rc<dyn Fn(Event)>,
    source: Option<Sp<ext_source::CcExtImageCaptureSourceV1>>,
    ext_session: Option<Sp<ext_copy::CcExtImageCopyCaptureSessionV1>>,
    /// The ext constraints being collected until `done`.
    pending: RefCell<Constraints>,
    /// The ext constraints of the last `done`.
    constraints: RefCell<Option<Constraints>>,
    frame: RefCell<Frame>,
    /// The transform of the frame in flight.
    transform: Cell<BufferTransform>,
    stopped: Cell<bool>,
}

impl Drop for SessionInner {
    fn drop(&mut self) {
        self.frame.borrow_mut().destroy();
        if let Some(session) = &self.ext_session {
            session.send_destroy();
        }
        if let Some(source) = &self.source {
            source.send_destroy();
        }
    }
}

/// One source being captured; dropping it destroys the protocol objects.
pub(crate) struct Session {
    inner: Rc<SessionInner>,
}

/// Calls the handler without any borrow held.
fn report(inner: &Rc<SessionInner>, event: Event) {
    let handler = inner.handler.clone();
    handler(event);
}

impl Session {
    /// Starts capturing `target` (ext: creates the source and the session;
    /// the others create a frame object per [`Session::begin_frame`]).
    pub(crate) fn start(
        capture: &Rc<CaptureInner>,
        target: Target,
        paint_cursor: bool,
        handler: Rc<dyn Fn(Event)>,
    ) -> Result<Session, Error> {
        let missing = |what: &str| Error::Unsupported(format!("the compositor has no {what}"));
        let (source, ext_session) = match &target {
            Target::ExtToplevel(handle) => {
                let manager = capture.ext_toplevel_source.as_ref().ok_or_else(|| {
                    missing("ext_foreign_toplevel_image_capture_source_manager_v1")
                })?;
                if handle.is_destroyed() {
                    return Err(Error::Gone);
                }
                let wrapper = ext_list::CcExtForeignToplevelHandleV1::new(handle.create_wrapper());
                let source = manager.send_create_source(&wrapper);
                forget(wrapper.proxy());
                let source = source.ok_or(Error::Gone)?;
                let session = start_ext(capture, source, paint_cursor)?;
                (Some(session.0), Some(session.1))
            }
            Target::ExtOutput(output) => {
                let manager = capture
                    .ext_output_source
                    .as_ref()
                    .ok_or_else(|| missing("ext_output_image_capture_source_manager_v1"))?;
                if output.is_destroyed() {
                    return Err(Error::Gone);
                }
                let wrapper = wayland::CcWlOutput::new(output.create_wrapper());
                let source = manager.send_create_source(&wrapper);
                forget(wrapper.proxy());
                let source = source.ok_or(Error::Gone)?;
                let session = start_ext(capture, source, paint_cursor)?;
                (Some(session.0), Some(session.1))
            }
            Target::ExportHandle(_) | Target::ExportAddress(_) => {
                if capture.toplevel_export.is_none() {
                    return Err(missing("hyperwm_toplevel_export_manager_v1"));
                }
                (None, None)
            }
            Target::WlrOutput(_) | Target::WlrRegion(..) => {
                if capture.screencopy.is_none() {
                    return Err(missing("zwlr_screencopy_manager_v1"));
                }
                (None, None)
            }
        };
        let inner = Rc::new(SessionInner {
            capture: capture.clone(),
            target,
            paint_cursor,
            handler,
            source,
            ext_session,
            pending: RefCell::new(Constraints::default()),
            constraints: RefCell::new(None),
            frame: RefCell::new(Frame::None),
            transform: Cell::new(BufferTransform::Normal),
            stopped: Cell::new(false),
        });
        if let Some(session) = &inner.ext_session {
            install_ext_session(&inner, session);
        }
        Ok(Session { inner })
    }

    /// The protocol in use.
    pub(crate) fn backend(&self) -> CaptureBackend {
        self.inner.target.backend()
    }

    /// Prepares a frame: the constraints when they are known already (ext),
    /// else `None` and an [`Event::Constraints`] follows.
    pub(crate) fn begin_frame(&self) -> Result<Option<Constraints>, Error> {
        let inner = &self.inner;
        if inner.stopped.get() {
            return Err(Error::Gone);
        }
        inner.transform.set(BufferTransform::Normal);
        let overlay = i32::from(inner.paint_cursor);
        match &inner.target {
            Target::ExtToplevel(_) | Target::ExtOutput(_) => Ok(inner.constraints.borrow().clone()),
            Target::ExportHandle(handle) => {
                let manager = inner.capture.toplevel_export.as_ref().ok_or(Error::Gone)?;
                if handle.is_destroyed() {
                    return Err(Error::Gone);
                }
                if manager.version() < 2 {
                    return Err(Error::Unsupported(
                        "hyperwm_toplevel_export_manager_v1 version 2 is needed to capture by handle"
                            .into(),
                    ));
                }
                let wrapper =
                    wlr_toplevel::CcZwlrForeignToplevelHandleV1::new(handle.create_wrapper());
                let proxy =
                    manager.send_capture_toplevel_with_wlr_toplevel_handle(overlay, &wrapper);
                forget(wrapper.proxy());
                let proxy = proxy.ok_or(Error::Gone)?;
                install_export_frame(inner, proxy);
                Ok(None)
            }
            Target::ExportAddress(address) => {
                let manager = inner.capture.toplevel_export.as_ref().ok_or(Error::Gone)?;
                let proxy = manager
                    .send_capture_toplevel(overlay, *address)
                    .ok_or(Error::Gone)?;
                install_export_frame(inner, proxy);
                Ok(None)
            }
            Target::WlrOutput(output) | Target::WlrRegion(output, _) => {
                let manager = inner.capture.screencopy.as_ref().ok_or(Error::Gone)?;
                if output.is_destroyed() {
                    return Err(Error::Gone);
                }
                let wrapper = wayland::CcWlOutput::new(output.create_wrapper());
                let proxy = match &inner.target {
                    Target::WlrRegion(_, r) => manager
                        .send_capture_output_region(overlay, &wrapper, r.x, r.y, r.width, r.height),
                    _ => manager.send_capture_output(overlay, &wrapper),
                };
                forget(wrapper.proxy());
                let proxy = proxy.ok_or(Error::Gone)?;
                install_wlr_frame(inner, proxy);
                Ok(None)
            }
        }
    }

    /// Copies the frame into `buffer` (`width × height`, damaged whole).
    pub(crate) fn capture(
        &self,
        buffer: &wayland::CcWlBuffer,
        width: u32,
        height: u32,
    ) -> Result<(), Error> {
        let inner = &self.inner;
        if inner.stopped.get() {
            return Err(Error::Gone);
        }
        match &inner.target {
            Target::ExtToplevel(_) | Target::ExtOutput(_) => {
                let session = inner.ext_session.as_ref().ok_or(Error::Gone)?;
                let proxy = session.send_create_frame().ok_or(Error::Gone)?;
                let frame = install_ext_frame(inner, proxy);
                frame.send_attach_buffer(buffer);
                frame.send_damage_buffer(0, 0, width as i32, height as i32);
                frame.send_capture();
            }
            Target::ExportHandle(_) | Target::ExportAddress(_) => match &*inner.frame.borrow() {
                Frame::Export(frame) => frame.frame.send_copy(buffer, 1),
                _ => return Err(Error::Failed("no frame object to copy into".into())),
            },
            Target::WlrOutput(_) | Target::WlrRegion(..) => match &*inner.frame.borrow() {
                Frame::Wlr(frame) => frame.send_copy(buffer),
                _ => return Err(Error::Failed("no frame object to copy into".into())),
            },
        }
        Ok(())
    }
}

/// Marks a request wrapper destroyed: it only names the caller's object,
/// and dropping it then sends nothing.
fn forget(wrapper: Option<Proxy>) {
    if let Some(proxy) = wrapper {
        proxy.destroy();
    }
}

/// Creates the ext session of a source.
fn start_ext(
    capture: &Rc<CaptureInner>,
    source: Proxy,
    paint_cursor: bool,
) -> Result<
    (
        Sp<ext_source::CcExtImageCaptureSourceV1>,
        Sp<ext_copy::CcExtImageCopyCaptureSessionV1>,
    ),
    Error,
> {
    let source = ext_source::CcExtImageCaptureSourceV1::new(source);
    let manager = capture.ext_copy.as_ref().ok_or_else(|| {
        Error::Unsupported("the compositor has no ext_image_copy_capture_manager_v1".into())
    })?;
    let options = if paint_cursor {
        ext_copy::ExtImageCopyCaptureManagerV1Options::PAINT_CURSORS
    } else {
        ext_copy::ExtImageCopyCaptureManagerV1Options(0)
    };
    let session = manager
        .send_create_session(&source, options)
        .ok_or(Error::Gone)?;
    Ok((
        source,
        ext_copy::CcExtImageCopyCaptureSessionV1::new(session),
    ))
}

fn install_ext_session(
    inner: &Rc<SessionInner>,
    session: &ext_copy::CcExtImageCopyCaptureSessionV1,
) {
    let weak = Rc::downgrade(inner);
    session.set_buffer_size(move |_, width, height| {
        if let Some(inner) = weak.upgrade() {
            let mut pending = inner.pending.borrow_mut();
            pending.width = width;
            pending.height = height;
        }
    });
    let weak = Rc::downgrade(inner);
    session.set_shm_format(move |_, format| {
        if let Some(inner) = weak.upgrade() {
            inner.pending.borrow_mut().shm_formats.push(format.0);
        }
    });
    let weak = Rc::downgrade(inner);
    session.set_dmabuf_device(move |_, device| {
        if let Some(inner) = weak.upgrade() {
            inner.pending.borrow_mut().device = dev_t_from_bytes(device);
        }
    });
    let weak = Rc::downgrade(inner);
    session.set_dmabuf_format(move |_, format, modifiers| {
        if let Some(inner) = weak.upgrade() {
            let modifiers = modifiers
                .as_chunks::<8>()
                .0
                .iter()
                .map(|c| u64::from_ne_bytes(*c))
                .collect();
            inner.pending.borrow_mut().dmabuf.push((format, modifiers));
        }
    });
    let weak = Rc::downgrade(inner);
    session.set_done(move |_| {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let constraints = std::mem::take(&mut *inner.pending.borrow_mut());
        *inner.constraints.borrow_mut() = Some(constraints.clone());
        report(&inner, Event::Constraints(constraints));
    });
    let weak = Rc::downgrade(inner);
    session.set_stopped(move |_| {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        inner.stopped.set(true);
        report(&inner, Event::Stopped);
    });
}

/// A `dev_t` from a protocol array (native endianness, 4 or 8 bytes).
pub(crate) fn dev_t_from_bytes(bytes: &[u8]) -> Option<u64> {
    match bytes.len() {
        8 => Some(u64::from_ne_bytes(bytes.try_into().ok()?)),
        4 => Some(u64::from(u32::from_ne_bytes(bytes.try_into().ok()?))),
        _ => None,
    }
}

fn install_ext_frame(
    inner: &Rc<SessionInner>,
    proxy: Proxy,
) -> Sp<ext_copy::CcExtImageCopyCaptureFrameV1> {
    let frame = ext_copy::CcExtImageCopyCaptureFrameV1::new(proxy);
    let weak: Weak<SessionInner> = Rc::downgrade(inner);
    frame.set_transform(move |_, transform| {
        if let Some(inner) = weak.upgrade() {
            inner
                .transform
                .set(BufferTransform::from_wl(transform.0).unwrap_or_default());
        }
    });
    let weak = Rc::downgrade(inner);
    frame.set_ready(move |_| {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        inner.frame.borrow_mut().destroy();
        report(&inner, Event::Ready(inner.transform.get()));
    });
    let weak = Rc::downgrade(inner);
    frame.set_failed(move |_, reason| {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        inner.frame.borrow_mut().destroy();
        let failure = match reason {
            ext_copy::ExtImageCopyCaptureFrameV1FailureReason::BUFFER_CONSTRAINTS => {
                Failure::BufferConstraints
            }
            ext_copy::ExtImageCopyCaptureFrameV1FailureReason::STOPPED => Failure::Stopped,
            _ => Failure::Unknown,
        };
        report(&inner, Event::Failed(failure));
    });
    let old = std::mem::replace(&mut *inner.frame.borrow_mut(), Frame::Ext(frame.clone()));
    let mut old = old;
    old.destroy();
    frame
}

fn install_export_frame(inner: &Rc<SessionInner>, proxy: Proxy) {
    inner.frame.borrow_mut().destroy();
    let frame = export::CcHyperwmToplevelExportFrameV1::new(proxy);
    let probe = Rc::new(FrameProbe::default());
    // Every event confirms the frame; a frame the session let go of before
    // the probe's answer ignores its events (the session has moved on).
    let seen = |probe: &Rc<FrameProbe>| {
        probe.confirmed.set(true);
        !probe.released.get()
    };
    let pending = Rc::new(RefCell::new(Constraints::default()));
    let (p, pr) = (pending.clone(), probe.clone());
    frame.set_buffer(move |_, format, width, height, stride| {
        if !seen(&pr) {
            return;
        }
        let mut c = p.borrow_mut();
        c.width = width;
        c.height = height;
        c.shm_stride = Some(stride);
        c.shm_formats.push(format.0);
    });
    let (p, pr) = (pending.clone(), probe.clone());
    frame.set_linux_dmabuf(move |_, format, width, height| {
        if !seen(&pr) {
            return;
        }
        let mut c = p.borrow_mut();
        c.width = width;
        c.height = height;
        c.dmabuf.push((format, Vec::new()));
    });
    let (weak, pr) = (Rc::downgrade(inner), probe.clone());
    frame.set_buffer_done(move |_| {
        if seen(&pr)
            && let Some(inner) = weak.upgrade()
        {
            let constraints = pending.borrow().clone();
            report(&inner, Event::Constraints(constraints));
        }
    });
    let (weak, pr) = (Rc::downgrade(inner), probe.clone());
    frame.set_flags(move |_, flags| {
        if seen(&pr)
            && let Some(inner) = weak.upgrade()
            && flags.0 & export::HyperwmToplevelExportFrameV1Flags::Y_INVERT.0 != 0
        {
            inner.transform.set(BufferTransform::Flipped180);
        }
    });
    let (weak, pr) = (Rc::downgrade(inner), probe.clone());
    frame.set_ready(move |_, _, _, _| {
        if !seen(&pr) {
            return;
        }
        let Some(inner) = weak.upgrade() else {
            return;
        };
        inner.frame.borrow_mut().destroy();
        report(&inner, Event::Ready(inner.transform.get()));
    });
    let (weak, pr) = (Rc::downgrade(inner), probe.clone());
    frame.set_failed(move |_| {
        if !seen(&pr) {
            return;
        }
        let Some(inner) = weak.upgrade() else {
            return;
        };
        inner.frame.borrow_mut().destroy();
        report(&inner, Event::Failed(Failure::Unknown));
    });
    probe_export_frame(inner, &frame, &probe);
    *inner.frame.borrow_mut() = Frame::Export(ExportFrame { frame, probe });
}

/// Sends the `wl_display.sync` that tells whether the compositor made
/// `frame` ([`ExportFrame`]), on the frame's queue so that the frame's
/// events come first. On the answer: a confirmed frame the session let go of
/// meanwhile is destroyed; an unconfirmed one is forgotten on the client
/// side only and, unless the session let go of it, reported as
/// `failed(stopped)`: the window is gone.
fn probe_export_frame(
    inner: &Rc<SessionInner>,
    frame: &Sp<export::CcHyperwmToplevelExportFrameV1>,
    probe: &Rc<FrameProbe>,
) {
    let Some(frame_proxy) = frame.proxy() else {
        return;
    };
    let Some(connection) = frame_proxy.connection() else {
        return;
    };
    let display = connection.display().create_wrapper();
    display.set_queue(Some(&frame_proxy.queue()));
    let display = wayland::CcWlDisplay::new(display);
    let callback = display.send_sync();
    forget(display.proxy());
    let Some(callback) = callback.map(wayland::CcWlCallback::new) else {
        // The connection is gone: nothing more is sent on the frame either.
        probe.answered.set(true);
        return;
    };
    // The callback keeps itself (and the frame) alive until its `done`.
    let keep = Rc::new(RefCell::new(Some(callback.clone())));
    let (frame, probe, weak) = (frame.clone(), probe.clone(), Rc::downgrade(inner));
    callback.set_done(move |_, _| {
        keep.borrow_mut().take();
        probe.answered.set(true);
        if probe.confirmed.get() {
            if probe.released.get() {
                frame.send_destroy();
            }
            return;
        }
        forget(frame.proxy());
        if !probe.released.get()
            && let Some(inner) = weak.upgrade()
        {
            log::debug!("capture: the compositor made no frame object (the window is gone)");
            report(&inner, Event::Failed(Failure::Stopped));
        }
    });
}

fn install_wlr_frame(inner: &Rc<SessionInner>, proxy: Proxy) {
    inner.frame.borrow_mut().destroy();
    let frame = wlr::CcZwlrScreencopyFrameV1::new(proxy);
    let version = frame.version();
    let pending = Rc::new(RefCell::new(Constraints::default()));
    let p = pending.clone();
    let weak = Rc::downgrade(inner);
    frame.set_buffer(move |_, format, width, height, stride| {
        {
            let mut c = p.borrow_mut();
            c.width = width;
            c.height = height;
            c.shm_stride = Some(stride);
            c.shm_formats.push(format.0);
        }
        // Before version 3 there is no buffer_done: wl_shm is all there is.
        if version < 3
            && let Some(inner) = weak.upgrade()
        {
            let constraints = p.borrow().clone();
            report(&inner, Event::Constraints(constraints));
        }
    });
    let p = pending.clone();
    frame.set_linux_dmabuf(move |_, format, width, height| {
        let mut c = p.borrow_mut();
        c.width = width;
        c.height = height;
        c.dmabuf.push((format, Vec::new()));
    });
    let weak = Rc::downgrade(inner);
    frame.set_buffer_done(move |_| {
        if let Some(inner) = weak.upgrade() {
            let constraints = pending.borrow().clone();
            report(&inner, Event::Constraints(constraints));
        }
    });
    let weak = Rc::downgrade(inner);
    frame.set_flags(move |_, flags| {
        if let Some(inner) = weak.upgrade()
            && flags.0 & wlr::ZwlrScreencopyFrameV1Flags::Y_INVERT.0 != 0
        {
            inner.transform.set(BufferTransform::Flipped180);
        }
    });
    let weak = Rc::downgrade(inner);
    frame.set_ready(move |_, _, _, _| {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        inner.frame.borrow_mut().destroy();
        report(&inner, Event::Ready(inner.transform.get()));
    });
    let weak = Rc::downgrade(inner);
    frame.set_failed(move |_| {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        inner.frame.borrow_mut().destroy();
        report(&inner, Event::Failed(Failure::Unknown));
    });
    *inner.frame.borrow_mut() = Frame::Wlr(frame);
}
