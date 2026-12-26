//! HyperTK, no upstream counterpart: the clipboard and the primary
//! selection.
//!
//! The clipboard is `wl_data_device_manager` (v3) / `wl_data_device`; the
//! primary selection `zwp_primary_selection_device_manager_v1`. Both are
//! bound for the [`crate::Seat`]'s `wl_seat`.
//!
//! - **Offers**: every `data_offer` event creates an offer that collects
//!   its `offer` mime types; the device's `selection` event makes it the
//!   current one of its kind (the previous one is destroyed), `selection`
//!   with no offer clears it. The compositor sends the current selection
//!   when the client gets keyboard focus, so it is known only while one of
//!   the app's surfaces has keyboard focus (Wayland's rule).
//! - **Receiving**: `receive(mime, write end of a pipe)` on the offer, the
//!   write end closed at once, then the read end is read on the event loop
//!   (non-blocking, registered with `add_fd`) until end of file, up to
//!   [`MAX_TRANSFER`] bytes (more: an error); the callback runs on the
//!   loop's thread. Dropping the [`Transfer`] handle stops reading and
//!   closes the pipe.
//! - **Owning**: [`Clipboard::set_selection`] creates a source offering the
//!   given mime types and sets it with the serial of the last input event
//!   (`Seat::last_serial`); each `send(mime, fd)` writes the data on the
//!   loop (non-blocking, `add_fd` writable) and closes the fd;
//!   `cancelled` (another client took the selection) destroys the source
//!   and calls the change handler. Text sources offer
//!   [`TEXT_MIME_TYPES`].
//! - **Text**: `receive_text` picks the first of [`TEXT_MIME_TYPES`] the
//!   offer has and decodes UTF-8 lossily.
//!
//! Offers that never become a selection (drag-and-drop offers, which batch
//! 2 does not handle) are destroyed at the next `selection` event of their
//! device. While this client owns a selection, the compositor's offer for
//! it is still tracked, but reads and mime types are answered from the
//! owned data.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::rc::{Rc, Weak};

use hypertk_core::{EventLoop, Interest, Readiness, Registration};
use hypertk_protocols::GlobalList;
use hypertk_protocols::primary_selection_unstable_v1::{
    CcZwpPrimarySelectionDeviceManagerV1, CcZwpPrimarySelectionDeviceV1,
    CcZwpPrimarySelectionOfferV1, CcZwpPrimarySelectionSourceV1,
    ZWP_PRIMARY_SELECTION_DEVICE_MANAGER_V1_INTERFACE,
};
use hypertk_protocols::wayland::{
    CcWlDataDevice, CcWlDataDeviceManager, CcWlDataOffer, CcWlDataSource,
    WL_DATA_DEVICE_MANAGER_INTERFACE,
};
use hypertk_wayland_client::{Connection, Proxy, Sp};

use crate::seat::{Seat, SerialSource};

/// The largest transfer `receive` accepts (64 MiB).
pub const MAX_TRANSFER: usize = 64 << 20;

/// The mime types of text, in order of preference (offered in this order).
pub const TEXT_MIME_TYPES: &[&str] = &[
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "TEXT",
    "STRING",
];

/// Which selection.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SelectionKind {
    /// The clipboard (`wl_data_device`): copy and paste.
    Clipboard,
    /// The primary selection (`zwp_primary_selection_device_v1`): select and
    /// middle-click paste.
    Primary,
}

impl SelectionKind {
    fn index(self) -> usize {
        match self {
            SelectionKind::Clipboard => 0,
            SelectionKind::Primary => 1,
        }
    }
}

/// The data of a selection this client owns: per mime type, its bytes.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct SelectionData {
    /// (mime type, bytes) pairs, in order of preference.
    pub entries: Vec<(String, Rc<[u8]>)>,
}

impl SelectionData {
    /// Text under every mime type of [`TEXT_MIME_TYPES`].
    pub fn text(text: &str) -> SelectionData {
        let bytes: Rc<[u8]> = Rc::from(text.as_bytes());
        SelectionData {
            entries: TEXT_MIME_TYPES
                .iter()
                .map(|mime| ((*mime).to_owned(), bytes.clone()))
                .collect(),
        }
    }

    /// The bytes of `mime`.
    fn get(&self, mime: &str) -> Option<Rc<[u8]>> {
        self.entries
            .iter()
            .find(|(m, _)| m == mime)
            .map(|(_, b)| b.clone())
    }
}

/// The state of a running receive.
enum TransferKind {
    /// This client's own data, answered on the next loop iteration.
    Local(Registration),
    /// Reading a pipe.
    Pipe(Rc<PipeRead>),
}

/// A running receive; dropping it cancels the transfer and its callback.
#[must_use = "dropping a Transfer cancels it"]
pub struct Transfer {
    inner: Option<TransferKind>,
}

impl Transfer {
    fn none() -> Transfer {
        Transfer { inner: None }
    }

    /// Whether the transfer is still running (its callback has not run).
    pub fn is_active(&self) -> bool {
        match &self.inner {
            None => false,
            Some(TransferKind::Local(r)) => r.is_active(),
            Some(TransferKind::Pipe(p)) => p.done.borrow().is_some(),
        }
    }
}

type Done = Box<dyn FnOnce(io::Result<Vec<u8>>)>;

type ChangeHandler = Rc<dyn Fn(SelectionKind)>;

/// The read end of a receive pipe and what was read so far.
struct PipeRead {
    fd: OwnedFd,
    buf: RefCell<Vec<u8>>,
    done: RefCell<Option<Done>>,
    registration: RefCell<Option<Registration>>,
}

impl PipeRead {
    /// Reads what is available; finishes on end of file, an error or more
    /// than [`MAX_TRANSFER`] bytes.
    fn on_readable(&self) {
        let mut chunk = [0u8; 16384];
        let result = loop {
            match rustix::io::read(&self.fd, &mut chunk) {
                Ok(0) => break Some(Ok(())),
                Ok(n) => {
                    let mut buf = self.buf.borrow_mut();
                    if buf.len() + n > MAX_TRANSFER {
                        break Some(Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("selection larger than {MAX_TRANSFER} bytes"),
                        )));
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                Err(rustix::io::Errno::AGAIN) => break None,
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => break Some(Err(e.into())),
            }
        };
        if let Some(result) = result {
            // Unregister (from inside the callback, which the loop allows)
            // before calling back, so the callback may start a new read.
            drop(self.registration.borrow_mut().take());
            let done = self.done.borrow_mut().take();
            let buf = std::mem::take(&mut *self.buf.borrow_mut());
            if let Some(done) = done {
                done(result.map(|()| buf));
            }
        }
    }
}

/// A compositor offer of either kind.
enum OfferProxy {
    Data(Sp<CcWlDataOffer>),
    Primary(Sp<CcZwpPrimarySelectionOfferV1>),
}

struct Offer {
    proxy: OfferProxy,
    id: Proxy,
    mimes: Rc<RefCell<Vec<String>>>,
}

impl Offer {
    fn receive(&self, mime: &str, fd: &OwnedFd) {
        match &self.proxy {
            OfferProxy::Data(o) => o.send_receive(mime, fd.as_fd()),
            OfferProxy::Primary(o) => o.send_receive(mime, fd.as_fd()),
        }
    }
}

/// A source of either kind (dropping it destroys it).
enum SourceProxy {
    Data(Sp<CcWlDataSource>),
    Primary(Sp<CcZwpPrimarySelectionSourceV1>),
}

/// A selection this client owns.
struct Owned {
    data: SelectionData,
    /// `None` when the protocol is missing (a local-only selection).
    source: Option<SourceProxy>,
    /// Identifies this ownership in the source's callbacks.
    generation: u64,
}

#[derive(Default)]
struct KindState {
    /// The current offer (from the last `selection` event).
    current: Option<Offer>,
    /// Offers introduced by `data_offer` and not yet selected.
    pending: Vec<Offer>,
    owned: Option<Owned>,
}

/// A write of owned data to a requesting client's fd.
struct Writer {
    fd: OwnedFd,
    data: Rc<[u8]>,
    pos: usize,
    registration: Option<Registration>,
}

enum Device {
    Data(Sp<CcWlDataDevice>),
    Primary(Sp<CcZwpPrimarySelectionDeviceV1>),
}

struct Inner {
    conn: Connection,
    event_loop: EventLoop,
    serial: SerialSource,
    data_manager: Option<Sp<CcWlDataDeviceManager>>,
    primary_manager: Option<Sp<CcZwpPrimarySelectionDeviceManagerV1>>,
    devices: RefCell<Vec<Device>>,
    kinds: RefCell<[KindState; 2]>,
    handler: RefCell<Option<ChangeHandler>>,
    writers: RefCell<HashMap<u64, Writer>>,
    next_id: Cell<u64>,
}

/// The clipboard and primary selection of a seat. `!Send`.
pub struct Clipboard {
    inner: Rc<Inner>,
}

impl Clipboard {
    /// Binds `wl_data_device_manager` (v1..=3) and, when offered,
    /// `zwp_primary_selection_device_manager_v1` for `seat`'s `wl_seat`.
    /// Without a data device manager or a seat the clipboard works locally
    /// only (owning and reading back this client's own selection).
    pub fn new(
        conn: &Connection,
        globals: &GlobalList,
        seat: &Seat,
        event_loop: &EventLoop,
    ) -> io::Result<Clipboard> {
        if let Some(error) = conn.get_error() {
            return Err(error);
        }
        let wl_seat = seat.wl_seat();
        let data_manager = wl_seat.as_ref().and_then(|_| {
            globals
                .bind(&WL_DATA_DEVICE_MANAGER_INTERFACE, 1..=3)
                .map_err(|e| log::info!("clipboard is local only: {e}"))
                .ok()
                .map(CcWlDataDeviceManager::new)
        });
        let primary_manager = wl_seat.as_ref().and_then(|_| {
            globals
                .bind(&ZWP_PRIMARY_SELECTION_DEVICE_MANAGER_V1_INTERFACE, 1..=1)
                .map_err(|e| log::info!("primary selection is local only: {e}"))
                .ok()
                .map(CcZwpPrimarySelectionDeviceManagerV1::new)
        });
        let inner = Rc::new(Inner {
            conn: conn.clone(),
            event_loop: event_loop.clone(),
            serial: seat.serial_source(),
            data_manager,
            primary_manager,
            devices: RefCell::new(Vec::new()),
            kinds: RefCell::new(Default::default()),
            handler: RefCell::new(None),
            writers: RefCell::new(HashMap::new()),
            next_id: Cell::new(1),
        });
        if let Some(wl_seat) = &wl_seat {
            if let Some(manager) = &inner.data_manager
                && let Some(proxy) = manager.send_get_data_device(wl_seat)
            {
                let device = CcWlDataDevice::new(proxy);
                Inner::setup_data_device(&inner, &device);
                inner.devices.borrow_mut().push(Device::Data(device));
            }
            if let Some(manager) = &inner.primary_manager
                && let Some(proxy) = manager.send_get_device(wl_seat)
            {
                let device = CcZwpPrimarySelectionDeviceV1::new(proxy);
                Inner::setup_primary_device(&inner, &device);
                inner.devices.borrow_mut().push(Device::Primary(device));
            }
        }
        inner.flush();
        Ok(Clipboard { inner })
    }

    /// Whether the compositor supports the primary selection.
    pub fn has_primary(&self) -> bool {
        self.inner.primary_manager.is_some()
    }

    /// Called (outside every internal borrow) whenever the current offer or
    /// ownership of a kind changes; replaces the previous handler.
    pub fn set_change_handler(&self, handler: impl Fn(SelectionKind) + 'static) {
        *self.inner.handler.borrow_mut() = Some(Rc::new(handler));
    }

    /// The mime types of the current selection of `kind` (this client's own
    /// when it owns it; empty when there is none).
    pub fn mime_types(&self, kind: SelectionKind) -> Vec<String> {
        let kinds = self.inner.kinds.borrow();
        let state = &kinds[kind.index()];
        if let Some(owned) = &state.owned {
            return owned.data.entries.iter().map(|(m, _)| m.clone()).collect();
        }
        state
            .current
            .as_ref()
            .map(|o| o.mimes.borrow().clone())
            .unwrap_or_default()
    }

    /// Whether the current selection of `kind` has text.
    pub fn has_text(&self, kind: SelectionKind) -> bool {
        let mimes = self.mime_types(kind);
        TEXT_MIME_TYPES.iter().any(|t| mimes.iter().any(|m| m == t))
    }

    /// Receives the selection of `kind` as `mime` (see the module
    /// documentation); this client's own selection is answered from memory
    /// on the next loop iteration.
    pub fn receive(
        &self,
        kind: SelectionKind,
        mime: &str,
        done: impl FnOnce(io::Result<Vec<u8>>) + 'static,
    ) -> Transfer {
        self.inner.receive(kind, mime, Box::new(done))
    }

    /// Receives text (`None`: no selection or no text type).
    pub fn receive_text(
        &self,
        kind: SelectionKind,
        done: impl FnOnce(Option<String>) + 'static,
    ) -> Transfer {
        let mimes = self.mime_types(kind);
        let Some(mime) = TEXT_MIME_TYPES
            .iter()
            .find(|t| mimes.iter().any(|m| m == *t))
        else {
            // Answer on the loop, as every other outcome.
            let registration = self.inner.event_loop.add_idle(move || done(None));
            return Transfer {
                inner: Some(TransferKind::Local(registration)),
            };
        };
        self.receive(kind, mime, move |result| match result {
            Ok(bytes) => done(Some(String::from_utf8_lossy(&bytes).into_owned())),
            Err(e) => {
                log::info!("cannot read the selection: {e}");
                done(None)
            }
        })
    }

    /// Takes the selection of `kind` with `data` (serial: the seat's last
    /// input serial). Returns false when the protocol for `kind` is missing
    /// (the selection is then owned locally only).
    pub fn set_selection(&self, kind: SelectionKind, data: SelectionData) -> bool {
        let ok = Inner::set_selection(&self.inner, kind, data);
        self.inner.notify(kind);
        ok
    }

    /// `set_selection` with [`SelectionData::text`].
    pub fn set_text(&self, kind: SelectionKind, text: &str) -> bool {
        self.set_selection(kind, SelectionData::text(text))
    }

    /// Gives up the selection of `kind` if this client owns it
    /// (`set_selection(null)`).
    pub fn clear(&self, kind: SelectionKind) {
        let owned = self.inner.kinds.borrow_mut()[kind.index()].owned.take();
        let Some(owned) = owned else {
            return;
        };
        if owned.source.is_some() {
            let serial = self.inner.serial.get();
            self.inner.with_device(kind, |device| match device {
                Device::Data(d) => d.send_set_selection(None, serial),
                Device::Primary(d) => d.send_set_selection(None, serial),
            });
        }
        drop(owned);
        self.inner.flush();
        self.inner.notify(kind);
    }

    /// Whether this client owns the selection of `kind`.
    pub fn owns(&self, kind: SelectionKind) -> bool {
        self.inner.kinds.borrow()[kind.index()].owned.is_some()
    }
}

impl Inner {
    fn flush(&self) {
        if let Err(e) = self.conn.flush()
            && e.kind() != io::ErrorKind::WouldBlock
        {
            log::debug!("clipboard flush: {e}");
        }
    }

    fn alloc_id(&self) -> u64 {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        id
    }

    fn notify(&self, kind: SelectionKind) {
        let handler = self.handler.borrow().clone();
        if let Some(handler) = handler {
            handler(kind);
        }
    }

    fn with_device(&self, kind: SelectionKind, f: impl FnOnce(&Device)) {
        let devices = self.devices.borrow();
        let found = devices.iter().find(|d| {
            matches!(
                (d, kind),
                (Device::Data(_), SelectionKind::Clipboard)
                    | (Device::Primary(_), SelectionKind::Primary)
            )
        });
        if let Some(device) = found {
            f(device);
        }
    }

    // ------------------------------------------------------------------
    // Offers
    // ------------------------------------------------------------------

    fn setup_data_device(this: &Rc<Inner>, device: &CcWlDataDevice) {
        let weak = Rc::downgrade(this);
        device.set_data_offer(move |_, proxy| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let offer = CcWlDataOffer::new(proxy.clone());
            let mimes: Rc<RefCell<Vec<String>>> = Rc::default();
            let m = mimes.clone();
            offer.set_offer(move |_, mime| m.borrow_mut().push(mime.to_owned()));
            inner.kinds.borrow_mut()[0].pending.push(Offer {
                proxy: OfferProxy::Data(offer),
                id: proxy.clone(),
                mimes,
            });
        });
        let weak = Rc::downgrade(this);
        device.set_selection(move |_, proxy| {
            if let Some(inner) = weak.upgrade() {
                inner.on_selection(SelectionKind::Clipboard, proxy);
            }
        });
        // Drag and drop is not part of batch 2: a drag's offer is
        // forgotten when it leaves or drops.
        let weak = Rc::downgrade(this);
        device.set_leave(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.kinds.borrow_mut()[0].pending.clear();
            }
        });
    }

    fn setup_primary_device(this: &Rc<Inner>, device: &CcZwpPrimarySelectionDeviceV1) {
        let weak = Rc::downgrade(this);
        device.set_data_offer(move |_, proxy| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let offer = CcZwpPrimarySelectionOfferV1::new(proxy.clone());
            let mimes: Rc<RefCell<Vec<String>>> = Rc::default();
            let m = mimes.clone();
            offer.set_offer(move |_, mime| m.borrow_mut().push(mime.to_owned()));
            inner.kinds.borrow_mut()[1].pending.push(Offer {
                proxy: OfferProxy::Primary(offer),
                id: proxy.clone(),
                mimes,
            });
        });
        let weak = Rc::downgrade(this);
        device.set_selection(move |_, proxy| {
            if let Some(inner) = weak.upgrade() {
                inner.on_selection(SelectionKind::Primary, proxy);
            }
        });
    }

    fn on_selection(&self, kind: SelectionKind, proxy: Option<&Proxy>) {
        let (old, rest) = {
            let mut kinds = self.kinds.borrow_mut();
            let state = &mut kinds[kind.index()];
            let mut pending = std::mem::take(&mut state.pending);
            let new = proxy.and_then(|p| {
                pending
                    .iter()
                    .position(|o| &o.id == p)
                    .map(|i| pending.remove(i))
            });
            let old = std::mem::replace(&mut state.current, new);
            (old, pending)
        };
        // Destroy outside the borrow.
        drop(old);
        drop(rest);
        self.notify(kind);
    }

    // ------------------------------------------------------------------
    // Receiving
    // ------------------------------------------------------------------

    fn receive(&self, kind: SelectionKind, mime: &str, done: Done) -> Transfer {
        enum Source {
            Local(Option<Rc<[u8]>>),
            Remote,
            Nothing,
        }
        let source = {
            let kinds = self.kinds.borrow();
            let state = &kinds[kind.index()];
            if let Some(owned) = &state.owned {
                Source::Local(owned.data.get(mime))
            } else if state.current.is_some() {
                Source::Remote
            } else {
                Source::Nothing
            }
        };
        let mime_owned = mime.to_owned();
        match source {
            Source::Local(bytes) => {
                let registration = self.event_loop.add_idle(move || match bytes {
                    Some(bytes) => done(Ok(bytes.to_vec())),
                    None => done(Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("the selection has no {mime_owned}"),
                    ))),
                });
                Transfer {
                    inner: Some(TransferKind::Local(registration)),
                }
            }
            Source::Nothing => {
                let registration = self.event_loop.add_idle(move || {
                    done(Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "there is no selection",
                    )))
                });
                Transfer {
                    inner: Some(TransferKind::Local(registration)),
                }
            }
            Source::Remote => match self.receive_remote(kind, mime) {
                Ok(read) => {
                    *read.done.borrow_mut() = Some(done);
                    Transfer {
                        inner: Some(TransferKind::Pipe(read)),
                    }
                }
                Err(e) => {
                    let registration = self.event_loop.add_idle(move || done(Err(e)));
                    Transfer {
                        inner: Some(TransferKind::Local(registration)),
                    }
                }
            },
        }
    }

    /// Sends `receive` with a pipe and registers its read end.
    fn receive_remote(&self, kind: SelectionKind, mime: &str) -> io::Result<Rc<PipeRead>> {
        // Only the read end is non-blocking: O_NONBLOCK of pipe2 would also
        // apply to the write end the other client writes to.
        let (read, write) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)?;
        rustix::fs::fcntl_setfl(&read, rustix::fs::OFlags::NONBLOCK)?;
        {
            let kinds = self.kinds.borrow();
            let Some(offer) = &kinds[kind.index()].current else {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "there is no selection",
                ));
            };
            // The request carries a duplicate of the write end; ours closes
            // now, so end of file comes when the other client closes its.
            offer.receive(mime, &write);
        }
        drop(write);
        self.flush();
        let pipe = Rc::new(PipeRead {
            fd: read,
            buf: RefCell::new(Vec::new()),
            done: RefCell::new(None),
            registration: RefCell::new(None),
        });
        let weak: Weak<PipeRead> = Rc::downgrade(&pipe);
        let registration =
            self.event_loop
                .add_fd(pipe.fd.as_fd(), Interest::READABLE, move |_| {
                    if let Some(pipe) = weak.upgrade() {
                        pipe.on_readable();
                    }
                })?;
        *pipe.registration.borrow_mut() = Some(registration);
        Ok(pipe)
    }

    // ------------------------------------------------------------------
    // Owning
    // ------------------------------------------------------------------

    fn set_selection(this: &Rc<Inner>, kind: SelectionKind, data: SelectionData) -> bool {
        let generation = this.alloc_id();
        let source = match kind {
            SelectionKind::Clipboard => this
                .data_manager
                .as_ref()
                .and_then(|m| m.send_create_data_source())
                .map(|proxy| {
                    let source = CcWlDataSource::new(proxy);
                    for (mime, _) in &data.entries {
                        source.send_offer(mime);
                    }
                    let weak = Rc::downgrade(this);
                    source.set_send(move |_, mime, fd| {
                        if let Some(inner) = weak.upgrade() {
                            Inner::serve(&inner, kind, generation, mime, fd);
                        }
                    });
                    let weak = Rc::downgrade(this);
                    source.set_cancelled(move |_| {
                        if let Some(inner) = weak.upgrade() {
                            inner.cancelled(kind, generation);
                        }
                    });
                    SourceProxy::Data(source)
                }),
            SelectionKind::Primary => this
                .primary_manager
                .as_ref()
                .and_then(|m| m.send_create_source())
                .map(|proxy| {
                    let source = CcZwpPrimarySelectionSourceV1::new(proxy);
                    for (mime, _) in &data.entries {
                        source.send_offer(mime);
                    }
                    let weak = Rc::downgrade(this);
                    source.set_send(move |_, mime, fd| {
                        if let Some(inner) = weak.upgrade() {
                            Inner::serve(&inner, kind, generation, mime, fd);
                        }
                    });
                    let weak = Rc::downgrade(this);
                    source.set_cancelled(move |_| {
                        if let Some(inner) = weak.upgrade() {
                            inner.cancelled(kind, generation);
                        }
                    });
                    SourceProxy::Primary(source)
                }),
        };
        let has_device = this.devices.borrow().iter().any(|d| {
            matches!(
                (d, kind),
                (Device::Data(_), SelectionKind::Clipboard)
                    | (Device::Primary(_), SelectionKind::Primary)
            )
        });
        let source = source.filter(|_| has_device);
        let ok = source.is_some();
        if let Some(source) = &source {
            let serial = this.serial.get();
            this.with_device(kind, |device| match (device, source) {
                (Device::Data(d), SourceProxy::Data(s)) => d.send_set_selection(Some(s), serial),
                (Device::Primary(d), SourceProxy::Primary(s)) => {
                    d.send_set_selection(Some(s), serial)
                }
                _ => {}
            });
        }
        let old = this.kinds.borrow_mut()[kind.index()].owned.replace(Owned {
            data,
            source,
            generation,
        });
        drop(old);
        this.flush();
        ok
    }

    /// `cancelled`: another client took the selection.
    fn cancelled(&self, kind: SelectionKind, generation: u64) {
        let old = {
            let mut kinds = self.kinds.borrow_mut();
            let state = &mut kinds[kind.index()];
            if state.owned.as_ref().map(|o| o.generation) != Some(generation) {
                return;
            }
            state.owned.take()
        };
        drop(old);
        self.flush();
        self.notify(kind);
    }

    /// `send(mime, fd)`: writes the owned data for `mime` to `fd` on the
    /// loop and closes it.
    fn serve(this: &Rc<Inner>, kind: SelectionKind, generation: u64, mime: &str, fd: OwnedFd) {
        let data = {
            let kinds = this.kinds.borrow();
            kinds[kind.index()]
                .owned
                .as_ref()
                .filter(|o| o.generation == generation)
                .and_then(|o| o.data.get(mime))
        };
        let Some(data) = data else {
            // Closing the fd tells the other client there is nothing.
            return;
        };
        if let Err(e) = rustix::fs::fcntl_setfl(&fd, rustix::fs::OFlags::NONBLOCK) {
            log::debug!("clipboard: cannot make the fd non-blocking: {e}");
        }
        let id = this.alloc_id();
        let mut writer = Writer {
            fd,
            data,
            pos: 0,
            registration: None,
        };
        if write_some(&mut writer) {
            return;
        }
        let weak = Rc::downgrade(this);
        match this
            .event_loop
            .add_fd(writer.fd.as_fd(), Interest::WRITABLE, move |readiness| {
                if let Some(inner) = weak.upgrade() {
                    inner.on_writable(id, readiness);
                }
            }) {
            Ok(registration) => {
                writer.registration = Some(registration);
                this.writers.borrow_mut().insert(id, writer);
            }
            Err(e) => log::warn!("clipboard: cannot watch the fd: {e}"),
        }
    }

    fn on_writable(&self, id: u64, readiness: Readiness) {
        let finished = {
            let mut writers = self.writers.borrow_mut();
            let Some(writer) = writers.get_mut(&id) else {
                return;
            };
            readiness.contains(Readiness::ERROR) || write_some(writer)
        };
        if finished {
            let writer = self.writers.borrow_mut().remove(&id);
            drop(writer);
        }
    }
}

/// Writes as much as the fd takes; true when finished (all written or an
/// error such as the reader having gone).
fn write_some(writer: &mut Writer) -> bool {
    loop {
        if writer.pos >= writer.data.len() {
            return true;
        }
        match rustix::io::write(&writer.fd, &writer.data[writer.pos..]) {
            Ok(n) => writer.pos += n,
            Err(rustix::io::Errno::AGAIN) => return false,
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => {
                log::debug!("clipboard: write failed: {e}");
                return true;
            }
        }
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        if let Some(TransferKind::Pipe(pipe)) = &self.inner {
            pipe.done.borrow_mut().take();
            drop(pipe.registration.borrow_mut().take());
        }
    }
}

impl Default for Transfer {
    fn default() -> Self {
        Transfer::none()
    }
}
