//! HyperTK, no upstream counterpart: clipboard management, written from
//! ext-data-control-v1 (version 1) and wlr-data-control-unstable-v1
//! (version 2) as the fallback. Owner: svc-wayland-control.
//!
//! - One device per seat (`get_data_device(seat)`). `data_offer` introduces
//!   an offer whose `offer(mime)` events list its types; `selection(offer)`
//!   and `primary_selection(offer)` (ext: always; wlr: version 2) make it
//!   the current one (`None` offer: empty). The previous offer of that kind
//!   is destroyed when replaced ([`Offer::is_valid`] turns false). `finished`
//!   ends the device ([`DataControl::is_finished`]; every call then fails
//!   with [`Error::Gone`]).
//! - Receiving: `receive(mime, fd)` with the write end of a `O_CLOEXEC`
//!   pipe, flushed, the write end closed here, the read end read on the loop
//!   until EOF ([`Offer::receive`], bounded by `max_bytes` and 5 s:
//!   [`Error::Failed`] past either).
//! - Setting: `create_data_source`, `offer(mime)` for each type of the
//!   [`SelectionData`], `set_selection`/`set_primary_selection`. `send(mime,
//!   fd)` is answered by writing that type's bytes to the fd from the loop
//!   (non-blocking, `WRITABLE` readiness, bounded by 5 s) and closing it;
//!   an unknown type closes it at once. `cancelled` destroys the source
//!   ([`DataControl::owns_selection`] false).
//! - The device also reports the selection this client set (an offer for
//!   its own source); reading it works because both sides run on the loop.
//!   A history policy (what to keep, how long) is the caller's.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::rc::Rc;
use std::task::Waker;
use std::time::Duration;

use hypertk_core::{EventLoop, Interest, Readiness, Registration, Subscription, Timer};
use hypertk_protocols::ext_data_control_v1::{
    CcExtDataControlDeviceV1, CcExtDataControlManagerV1, CcExtDataControlOfferV1,
    CcExtDataControlSourceV1, EXT_DATA_CONTROL_MANAGER_V1_INTERFACE,
};
use hypertk_protocols::wlr_data_control_unstable_v1::{
    CcZwlrDataControlDeviceV1, CcZwlrDataControlManagerV1, CcZwlrDataControlOfferV1,
    CcZwlrDataControlSourceV1, ZWLR_DATA_CONTROL_MANAGER_V1_INTERFACE,
};
use hypertk_protocols::{GlobalList, wayland};
use hypertk_wayland_client::{Connection, Proxy, Sp};

use crate::error::Error;

/// How long reading an offer and writing a source's data may take.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(5);

/// Which selection.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SelectionKind {
    /// The clipboard (`selection`).
    Clipboard,
    /// The primary selection (middle click).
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

/// The protocol in use.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum DataControlProtocol {
    /// ext-data-control-v1.
    Ext,
    /// wlr-data-control-unstable-v1.
    Wlr,
}

/// A subscribed callback, shared with the round that runs it.
type Callback<T> = Rc<RefCell<dyn FnMut(&T)>>;

/// Callbacks in subscription order. A callback runs with no borrow held, so
/// it may subscribe, unsubscribe (also itself) or drop its owner.
struct Subscribers<T> {
    next: Cell<u64>,
    list: RefCell<Vec<(u64, Callback<T>)>>,
}

impl<T> Subscribers<T> {
    fn new() -> Subscribers<T> {
        Subscribers {
            next: Cell::new(1),
            list: RefCell::new(Vec::new()),
        }
    }

    fn add(&self, callback: impl FnMut(&T) + 'static) -> u64 {
        let id = self.next.get();
        self.next.set(id + 1);
        self.list
            .borrow_mut()
            .push((id, Rc::new(RefCell::new(callback))));
        id
    }

    fn remove(&self, id: u64) {
        let removed = {
            let mut list = self.list.borrow_mut();
            list.iter()
                .position(|(other, _)| *other == id)
                .map(|index| list.remove(index))
        };
        drop(removed);
    }

    fn emit(&self, value: &T) {
        let snapshot: Vec<_> = self.list.borrow().clone();
        for (id, callback) in snapshot {
            if !self.list.borrow().iter().any(|(other, _)| *other == id) {
                continue;
            }
            if let Ok(mut callback) = callback.try_borrow_mut() {
                callback(value);
            }
        }
    }
}

/// Sends buffered requests. A full socket is no failure (the event loop
/// flushes later).
fn flush(conn: &Connection) -> io::Result<()> {
    match conn.flush() {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(()),
        Err(error) => Err(error),
    }
}

fn flush_logged(conn: &Connection) {
    if let Err(error) = flush(conn) {
        log::debug!("clipboard: flushing the connection failed: {error}");
    }
}

// ----------------------------------------------------------------------
// The two protocols behind one interface
// ----------------------------------------------------------------------

/// An offer proxy of either protocol (dropping it destroys it).
enum OfferProxy {
    Ext(Sp<CcExtDataControlOfferV1>),
    Wlr(Sp<CcZwlrDataControlOfferV1>),
}

impl OfferProxy {
    fn send_receive(&self, mime: &str, fd: BorrowedFd<'_>) {
        match self {
            OfferProxy::Ext(offer) => offer.send_receive(mime, fd),
            OfferProxy::Wlr(offer) => offer.send_receive(mime, fd),
        }
    }
}

/// A source proxy of either protocol (dropping it destroys it).
enum SourceProxy {
    Ext(Sp<CcExtDataControlSourceV1>),
    Wlr(Sp<CcZwlrDataControlSourceV1>),
}

impl SourceProxy {
    fn send_offer(&self, mime: &str) {
        match self {
            SourceProxy::Ext(source) => source.send_offer(mime),
            SourceProxy::Wlr(source) => source.send_offer(mime),
        }
    }
}

/// A device proxy of either protocol (dropping it destroys it).
enum DeviceProxy {
    Ext(Sp<CcExtDataControlDeviceV1>),
    Wlr(Sp<CcZwlrDataControlDeviceV1>),
}

impl DeviceProxy {
    fn send_set_selection(&self, kind: SelectionKind, source: Option<&SourceProxy>) {
        match (self, source, kind) {
            (
                DeviceProxy::Ext(device),
                Some(SourceProxy::Ext(source)),
                SelectionKind::Clipboard,
            ) => {
                device.send_set_selection(Some(source));
            }
            (DeviceProxy::Ext(device), Some(SourceProxy::Ext(source)), SelectionKind::Primary) => {
                device.send_set_primary_selection(Some(source));
            }
            (DeviceProxy::Ext(device), None, SelectionKind::Clipboard) => {
                device.send_set_selection(None);
            }
            (DeviceProxy::Ext(device), None, SelectionKind::Primary) => {
                device.send_set_primary_selection(None);
            }
            (
                DeviceProxy::Wlr(device),
                Some(SourceProxy::Wlr(source)),
                SelectionKind::Clipboard,
            ) => {
                device.send_set_selection(Some(source));
            }
            (DeviceProxy::Wlr(device), Some(SourceProxy::Wlr(source)), SelectionKind::Primary) => {
                device.send_set_primary_selection(Some(source));
            }
            (DeviceProxy::Wlr(device), None, SelectionKind::Clipboard) => {
                device.send_set_selection(None);
            }
            (DeviceProxy::Wlr(device), None, SelectionKind::Primary) => {
                device.send_set_primary_selection(None);
            }
            // A source of the other protocol never exists.
            _ => {}
        }
    }
}

/// A manager proxy of either protocol (dropping it destroys it).
enum ManagerProxy {
    Ext(Sp<CcExtDataControlManagerV1>),
    Wlr(Sp<CcZwlrDataControlManagerV1>),
}

// ----------------------------------------------------------------------
// Offers
// ----------------------------------------------------------------------

struct OfferInner {
    conn: Connection,
    /// The offer object (events and requests); `None` once invalidated.
    proxy: RefCell<Option<OfferProxy>>,
    /// The offer object's proxy, to match the `selection` events.
    id: Proxy,
    mimes: Rc<RefCell<Vec<String>>>,
}

impl OfferInner {
    /// Ends the offer: no more requests, the object destroyed.
    fn invalidate(&self) {
        let proxy = self.proxy.borrow_mut().take();
        if proxy.is_some() {
            drop(proxy);
            flush_logged(&self.conn);
        }
    }
}

impl Drop for OfferInner {
    fn drop(&mut self) {
        self.invalidate();
    }
}

/// A selection offered by a client. A handle: clones are the same offer.
/// `!Send`.
#[derive(Clone)]
pub struct Offer {
    inner: Rc<OfferInner>,
}

impl PartialEq for Offer {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }
}

impl fmt::Debug for Offer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Offer")
            .field("mime_types", &*self.inner.mimes.borrow())
            .field("valid", &self.is_valid())
            .finish_non_exhaustive()
    }
}

impl Offer {
    /// The MIME types, in the order offered.
    pub fn mime_types(&self) -> Vec<String> {
        self.inner.mimes.borrow().clone()
    }

    /// Whether it is still the current offer of its selection.
    pub fn is_valid(&self) -> bool {
        self.inner.proxy.borrow().is_some()
    }

    /// The read end of a pipe the offering client writes `mime` into (the
    /// request is flushed before returning).
    pub fn receive_fd(&self, mime: &str) -> Result<OwnedFd, Error> {
        if self.inner.conn.get_error().is_some() {
            return Err(Error::Gone);
        }
        let (read, write) =
            rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).map_err(io::Error::from)?;
        {
            let proxy = self.inner.proxy.borrow();
            let Some(proxy) = proxy.as_ref() else {
                return Err(Error::Gone);
            };
            // The request carries a duplicate of the write end; ours closes
            // below, so end of file comes when the offering client closes
            // its copy.
            proxy.send_receive(mime, write.as_fd());
        }
        drop(write);
        flush(&self.inner.conn)?;
        Ok(read)
    }

    /// Reads `mime` completely on the loop (at most `max_bytes`, 5 s).
    pub async fn receive(&self, mime: &str, max_bytes: usize) -> Result<Vec<u8>, Error> {
        // The wait for the pipe and the timeout are the thread's event loop's.
        if EventLoop::current().is_none() {
            return Err(Error::Failed(
                "receiving a selection needs the thread's event loop".to_owned(),
            ));
        }
        let fd = self.receive_fd(mime)?;
        let read = read_all(fd, max_bytes);
        let timeout = async {
            hypertk_core::sleep(TRANSFER_TIMEOUT).await;
            Err(Error::Failed(format!(
                "the offering client did not finish sending {mime} within {} s",
                TRANSFER_TIMEOUT.as_secs()
            )))
        };
        futures_lite::future::or(read, timeout).await
    }
}

/// Reads `fd` until end of file, waiting on the thread's event loop
/// whenever it has nothing; more than `max_bytes` is [`Error::Failed`].
async fn read_all(fd: OwnedFd, max_bytes: usize) -> Result<Vec<u8>, Error> {
    // Only the read end is non-blocking: the write end belongs to another
    // process and keeps its own file status flags.
    rustix::fs::fcntl_setfl(&fd, rustix::fs::OFlags::NONBLOCK).map_err(io::Error::from)?;
    let waker: Rc<RefCell<Option<Waker>>> = Rc::default();
    let mut registration: Option<Registration> = None;
    let mut data = Vec::new();
    std::future::poll_fn(|cx| {
        let mut chunk = [0u8; 16384];
        loop {
            match rustix::io::read(&fd, &mut chunk) {
                Ok(0) => return std::task::Poll::Ready(Ok(std::mem::take(&mut data))),
                Ok(count) => {
                    if data.len() + count > max_bytes {
                        return std::task::Poll::Ready(Err(Error::Failed(format!(
                            "the selection is larger than {max_bytes} bytes"
                        ))));
                    }
                    data.extend_from_slice(&chunk[..count]);
                }
                Err(rustix::io::Errno::AGAIN) => break,
                Err(rustix::io::Errno::INTR) => {}
                Err(error) => {
                    return std::task::Poll::Ready(Err(Error::Io(error.into())));
                }
            }
        }
        *waker.borrow_mut() = Some(cx.waker().clone());
        if registration.is_none() {
            let Some(event_loop) = EventLoop::current() else {
                return std::task::Poll::Ready(Err(Error::Failed(
                    "reading a selection needs the thread's event loop".to_owned(),
                )));
            };
            let wake = waker.clone();
            match event_loop.add_fd(fd.as_fd(), Interest::READABLE, move |_| {
                if let Some(waker) = wake.borrow_mut().take() {
                    waker.wake();
                }
            }) {
                Ok(added) => registration = Some(added),
                Err(error) => return std::task::Poll::Ready(Err(Error::Io(error))),
            }
        }
        std::task::Poll::Pending
    })
    .await
}

// ----------------------------------------------------------------------
// Selection data
// ----------------------------------------------------------------------

/// The content of a selection this client sets: bytes per MIME type.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct SelectionData {
    /// The types and their bytes, in the order offered.
    pub entries: Vec<(String, Rc<[u8]>)>,
}

impl SelectionData {
    /// Empty.
    pub fn new() -> SelectionData {
        SelectionData::default()
    }

    /// Adds a type (replacing an earlier entry of the same type).
    pub fn with(mut self, mime: &str, bytes: impl Into<Rc<[u8]>>) -> SelectionData {
        self.entries.retain(|(other, _)| other != mime);
        self.entries.push((mime.to_owned(), bytes.into()));
        self
    }

    /// Text as `text/plain;charset=utf-8`, `text/plain`, `UTF8_STRING`,
    /// `STRING` and `TEXT` (the types toolkits ask for).
    pub fn text(text: &str) -> SelectionData {
        let bytes: Rc<[u8]> = Rc::from(text.as_bytes());
        let mut data = SelectionData::new();
        for mime in [
            "text/plain;charset=utf-8",
            "text/plain",
            "UTF8_STRING",
            "STRING",
            "TEXT",
        ] {
            data.entries.push((mime.to_owned(), bytes.clone()));
        }
        data
    }

    /// The bytes of `mime`.
    fn get(&self, mime: &str) -> Option<Rc<[u8]>> {
        self.entries
            .iter()
            .find(|(other, _)| other == mime)
            .map(|(_, bytes)| bytes.clone())
    }
}

/// A new current offer.
#[derive(Clone, Debug, PartialEq)]
pub struct SelectionChange {
    /// Which selection.
    pub kind: SelectionKind,
    /// The offer; `None`: the selection is empty.
    pub offer: Option<Offer>,
}

// ----------------------------------------------------------------------
// The device
// ----------------------------------------------------------------------

/// A selection this client owns.
struct Owned {
    data: SelectionData,
    /// Dropping it destroys the source.
    _source: SourceProxy,
    /// Tells this ownership apart in the source's callbacks.
    generation: u64,
}

#[derive(Default)]
struct KindState {
    current: Option<Rc<OfferInner>>,
    owned: Option<Owned>,
}

/// A write of owned data to a requesting client's fd.
struct Writer {
    fd: OwnedFd,
    data: Rc<[u8]>,
    position: usize,
    /// Dropping them stops the watch and the timeout.
    _registration: Option<Registration>,
    _timeout: Option<Timer>,
}

struct Inner {
    conn: Connection,
    protocol: DataControlProtocol,
    supports_primary: bool,
    manager: RefCell<Option<ManagerProxy>>,
    device: RefCell<Option<DeviceProxy>>,
    finished: Cell<bool>,
    /// Offers introduced by `data_offer` that no `selection` named yet.
    pending: RefCell<Vec<Rc<OfferInner>>>,
    kinds: RefCell<[KindState; 2]>,
    subscribers: Subscribers<SelectionChange>,
    writers: RefCell<HashMap<u64, Writer>>,
    next_id: Cell<u64>,
}

impl Inner {
    fn alloc_id(&self) -> u64 {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        id
    }

    fn notify(&self, kind: SelectionKind, offer: Option<Rc<OfferInner>>) {
        self.subscribers.emit(&SelectionChange {
            kind,
            offer: offer.map(|inner| Offer { inner }),
        });
    }

    /// `data_offer`: a new offer collects its types.
    fn on_data_offer(&self, offer: OfferProxy, id: Proxy, mimes: Rc<RefCell<Vec<String>>>) {
        self.pending.borrow_mut().push(Rc::new(OfferInner {
            conn: self.conn.clone(),
            proxy: RefCell::new(Some(offer)),
            id,
            mimes,
        }));
    }

    /// `selection` and `primary_selection`: `proxy` names the new current
    /// offer, `None` empties the selection.
    fn on_selection(&self, kind: SelectionKind, proxy: Option<&Proxy>) {
        let new = proxy.and_then(|proxy| {
            let mut pending = self.pending.borrow_mut();
            let index = pending.iter().position(|offer| &offer.id == proxy)?;
            Some(pending.remove(index))
        });
        let old = std::mem::replace(
            &mut self.kinds.borrow_mut()[kind.index()].current,
            new.clone(),
        );
        if let Some(old) = old {
            old.invalidate();
        }
        self.notify(kind, new);
    }

    /// `finished`: the device is dead; everything it handed out ends.
    fn on_finished(&self) {
        if self.finished.replace(true) {
            return;
        }
        let (offers, owned): (Vec<_>, Vec<_>) = {
            let mut kinds = self.kinds.borrow_mut();
            let mut offers = Vec::new();
            let mut owned = Vec::new();
            for (index, state) in kinds.iter_mut().enumerate() {
                if let Some(offer) = state.current.take() {
                    offers.push((index, offer));
                }
                owned.push(state.owned.take());
            }
            (offers, owned)
        };
        let pending = std::mem::take(&mut *self.pending.borrow_mut());
        drop(owned);
        for pending in pending {
            pending.invalidate();
        }
        // The protocol wants the finished device destroyed.
        let device = self.device.borrow_mut().take();
        drop(device);
        flush_logged(&self.conn);
        for (index, offer) in offers {
            offer.invalidate();
            let kind = if index == 0 {
                SelectionKind::Clipboard
            } else {
                SelectionKind::Primary
            };
            self.notify(kind, None);
        }
    }

    /// `cancelled`: another client took the selection.
    fn on_cancelled(&self, kind: SelectionKind, generation: u64) {
        let old = {
            let mut kinds = self.kinds.borrow_mut();
            let state = &mut kinds[kind.index()];
            if state.owned.as_ref().map(|owned| owned.generation) != Some(generation) {
                return;
            }
            state.owned.take()
        };
        drop(old);
        flush_logged(&self.conn);
    }

    /// `send(mime, fd)`: writes the owned data of `mime` to `fd` on the
    /// loop and closes it.
    fn serve(this: &Rc<Inner>, kind: SelectionKind, generation: u64, mime: &str, fd: OwnedFd) {
        let data = {
            let kinds = this.kinds.borrow();
            kinds[kind.index()]
                .owned
                .as_ref()
                .filter(|owned| owned.generation == generation)
                .and_then(|owned| owned.data.get(mime))
        };
        // Closing the fd tells the other client there is nothing.
        let Some(data) = data else {
            return;
        };
        if let Err(error) = rustix::fs::fcntl_setfl(&fd, rustix::fs::OFlags::NONBLOCK) {
            log::debug!("clipboard: cannot make the fd non-blocking: {error}");
        }
        let mut writer = Writer {
            fd,
            data,
            position: 0,
            _registration: None,
            _timeout: None,
        };
        if write_some(&mut writer) {
            return;
        }
        let Some(event_loop) = EventLoop::current() else {
            log::warn!("clipboard: writing a selection needs the thread's event loop");
            return;
        };
        let id = this.alloc_id();
        let weak = Rc::downgrade(this);
        let watched = event_loop.add_fd(writer.fd.as_fd(), Interest::WRITABLE, {
            let weak = weak.clone();
            move |readiness| {
                if let Some(inner) = weak.upgrade() {
                    inner.on_writable(id, readiness);
                }
            }
        });
        let registration = match watched {
            Ok(registration) => registration,
            Err(error) => {
                log::warn!("clipboard: cannot watch the fd: {error}");
                return;
            }
        };
        writer._registration = Some(registration);
        writer._timeout = Timer::new(&event_loop, move || {
            if let Some(inner) = weak.upgrade() {
                log::debug!("clipboard: a transfer timed out");
                let writer = inner.writers.borrow_mut().remove(&id);
                drop(writer);
            }
        })
        .inspect(|timer| timer.start(TRANSFER_TIMEOUT))
        .ok();
        this.writers.borrow_mut().insert(id, writer);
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

impl Drop for Inner {
    fn drop(&mut self) {
        // Sources, device and manager are destroyed in this order.
        for state in self.kinds.get_mut() {
            drop(state.owned.take());
            if let Some(offer) = state.current.take() {
                offer.invalidate();
            }
        }
        for pending in self.pending.get_mut().drain(..) {
            pending.invalidate();
        }
        drop(self.device.get_mut().take());
        drop(self.manager.get_mut().take());
        flush_logged(&self.conn);
    }
}

/// Writes as much as the fd takes; true when finished (everything written
/// or an error such as the reader having gone).
fn write_some(writer: &mut Writer) -> bool {
    loop {
        if writer.position >= writer.data.len() {
            return true;
        }
        match rustix::io::write(&writer.fd, &writer.data[writer.position..]) {
            Ok(count) => writer.position += count,
            Err(rustix::io::Errno::AGAIN) => return false,
            Err(rustix::io::Errno::INTR) => {}
            Err(error) => {
                log::debug!("clipboard: writing a selection failed: {error}");
                return true;
            }
        }
    }
}

/// Clipboard management for one seat. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct DataControl {
    inner: Rc<Inner>,
}

impl fmt::Debug for DataControl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DataControl")
            .field("protocol", &self.inner.protocol)
            .field("finished", &self.inner.finished.get())
            .finish_non_exhaustive()
    }
}

impl DataControl {
    /// Binds `ext_data_control_manager_v1` (`1`), else
    /// `zwlr_data_control_manager_v1` (`1..=2`), on `conn`, and gets the
    /// device of `seat` (the `App`'s).
    pub fn new(
        conn: &Connection,
        globals: &GlobalList,
        seat: &Sp<wayland::CcWlSeat>,
    ) -> Result<DataControl, Error> {
        if conn.get_error().is_some() {
            return Err(Error::Gone);
        }
        let (protocol, manager, version) =
            match globals.bind(&EXT_DATA_CONTROL_MANAGER_V1_INTERFACE, 1..=1) {
                Ok(proxy) => {
                    let manager = CcExtDataControlManagerV1::new(proxy);
                    let version = manager.version();
                    (
                        DataControlProtocol::Ext,
                        ManagerProxy::Ext(manager),
                        version,
                    )
                }
                Err(ext_error) => {
                    let proxy = globals
                        .bind(&ZWLR_DATA_CONTROL_MANAGER_V1_INTERFACE, 1..=2)
                        .inspect_err(|error| {
                            log::debug!(
                                "clipboard: no ext-data-control ({ext_error}) and no \
                                 wlr-data-control ({error})"
                            );
                        })?;
                    let manager = CcZwlrDataControlManagerV1::new(proxy);
                    let version = manager.version();
                    (
                        DataControlProtocol::Wlr,
                        ManagerProxy::Wlr(manager),
                        version,
                    )
                }
            };
        let supports_primary = match protocol {
            DataControlProtocol::Ext => true,
            DataControlProtocol::Wlr => version >= 2,
        };
        let inner = Rc::new(Inner {
            conn: conn.clone(),
            protocol,
            supports_primary,
            manager: RefCell::new(None),
            device: RefCell::new(None),
            finished: Cell::new(false),
            pending: RefCell::new(Vec::new()),
            kinds: RefCell::new(Default::default()),
            subscribers: Subscribers::new(),
            writers: RefCell::new(HashMap::new()),
            next_id: Cell::new(1),
        });
        let device = match &manager {
            ManagerProxy::Ext(manager) => manager
                .send_get_data_device(seat)
                .map(|proxy| DeviceProxy::Ext(ext_device(&inner, proxy))),
            ManagerProxy::Wlr(manager) => manager
                .send_get_data_device(seat)
                .map(|proxy| DeviceProxy::Wlr(wlr_device(&inner, proxy))),
        }
        .ok_or(Error::Gone)?;
        *inner.device.borrow_mut() = Some(device);
        *inner.manager.borrow_mut() = Some(manager);
        flush(conn)?;
        Ok(DataControl { inner })
    }

    /// The protocol in use.
    pub fn protocol(&self) -> DataControlProtocol {
        self.inner.protocol
    }

    /// Whether the primary selection is available (ext, or wlr version 2).
    pub fn supports_primary(&self) -> bool {
        self.inner.supports_primary
    }

    /// The current offer of a selection.
    pub fn selection(&self, kind: SelectionKind) -> Option<Offer> {
        self.inner.kinds.borrow()[kind.index()]
            .current
            .clone()
            .map(|inner| Offer { inner })
    }

    /// Sets a selection to `data` ([`Error::Invalid`] without entries,
    /// [`Error::Unsupported`] for the primary selection without support).
    pub fn set_selection(&self, kind: SelectionKind, data: SelectionData) -> Result<(), Error> {
        let inner = &self.inner;
        if data.entries.is_empty() {
            return Err(Error::Invalid(
                "a selection needs at least one MIME type".to_owned(),
            ));
        }
        self.check_usable(kind)?;
        let generation = inner.alloc_id();
        let source = {
            let manager = inner.manager.borrow();
            match manager.as_ref().ok_or(Error::Gone)? {
                ManagerProxy::Ext(manager) => {
                    let source = CcExtDataControlSourceV1::new(
                        manager.send_create_data_source().ok_or(Error::Gone)?,
                    );
                    let weak = Rc::downgrade(inner);
                    source.set_send(move |_, mime, fd| {
                        if let Some(inner) = weak.upgrade() {
                            Inner::serve(&inner, kind, generation, mime, fd);
                        }
                    });
                    let weak = Rc::downgrade(inner);
                    source.set_cancelled(move |_| {
                        if let Some(inner) = weak.upgrade() {
                            inner.on_cancelled(kind, generation);
                        }
                    });
                    SourceProxy::Ext(source)
                }
                ManagerProxy::Wlr(manager) => {
                    let source = CcZwlrDataControlSourceV1::new(
                        manager.send_create_data_source().ok_or(Error::Gone)?,
                    );
                    let weak = Rc::downgrade(inner);
                    source.set_send(move |_, mime, fd| {
                        if let Some(inner) = weak.upgrade() {
                            Inner::serve(&inner, kind, generation, mime, fd);
                        }
                    });
                    let weak = Rc::downgrade(inner);
                    source.set_cancelled(move |_| {
                        if let Some(inner) = weak.upgrade() {
                            inner.on_cancelled(kind, generation);
                        }
                    });
                    SourceProxy::Wlr(source)
                }
            }
        };
        let mut offered: Vec<&str> = Vec::new();
        for (mime, _) in &data.entries {
            if !offered.contains(&mime.as_str()) {
                offered.push(mime);
                source.send_offer(mime);
            }
        }
        if let Some(device) = inner.device.borrow().as_ref() {
            device.send_set_selection(kind, Some(&source));
        }
        let old = inner.kinds.borrow_mut()[kind.index()].owned.replace(Owned {
            data,
            _source: source,
            generation,
        });
        // The replaced source is destroyed after the new one is set.
        drop(old);
        flush(&inner.conn)?;
        Ok(())
    }

    /// Empties a selection (`set_selection(null)`).
    pub fn clear_selection(&self, kind: SelectionKind) -> Result<(), Error> {
        let inner = &self.inner;
        self.check_usable(kind)?;
        if let Some(device) = inner.device.borrow().as_ref() {
            device.send_set_selection(kind, None);
        }
        let old = inner.kinds.borrow_mut()[kind.index()].owned.take();
        drop(old);
        flush(&inner.conn)?;
        Ok(())
    }

    /// Whether the device works for `kind`.
    fn check_usable(&self, kind: SelectionKind) -> Result<(), Error> {
        let inner = &self.inner;
        if inner.finished.get() || inner.conn.get_error().is_some() {
            return Err(Error::Gone);
        }
        if kind == SelectionKind::Primary && !inner.supports_primary {
            return Err(Error::Unsupported(
                "the primary selection (wlr-data-control version 2)".to_owned(),
            ));
        }
        Ok(())
    }

    /// Whether this client's source is the selection (not cancelled).
    pub fn owns_selection(&self, kind: SelectionKind) -> bool {
        self.inner.kinds.borrow()[kind.index()].owned.is_some()
    }

    /// Whether the compositor finished the device.
    pub fn is_finished(&self) -> bool {
        self.inner.finished.get()
    }

    /// Calls `callback` with each new current offer.
    pub fn subscribe(&self, callback: impl FnMut(&SelectionChange) + 'static) -> Subscription {
        let id = self.inner.subscribers.add(callback);
        let weak = Rc::downgrade(&self.inner);
        Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.subscribers.remove(id);
            }
        })
    }
}

/// Wraps an ext device proxy and installs its handlers.
fn ext_device(inner: &Rc<Inner>, proxy: Proxy) -> Sp<CcExtDataControlDeviceV1> {
    let device = CcExtDataControlDeviceV1::new(proxy);
    let weak = Rc::downgrade(inner);
    device.set_data_offer(move |_, proxy| {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let offer = CcExtDataControlOfferV1::new(proxy.clone());
        let mimes: Rc<RefCell<Vec<String>>> = Rc::default();
        let collected = mimes.clone();
        offer.set_offer(move |_, mime| collected.borrow_mut().push(mime.to_owned()));
        inner.on_data_offer(OfferProxy::Ext(offer), proxy.clone(), mimes);
    });
    let weak = Rc::downgrade(inner);
    device.set_selection(move |_, proxy| {
        if let Some(inner) = weak.upgrade() {
            inner.on_selection(SelectionKind::Clipboard, proxy);
        }
    });
    let weak = Rc::downgrade(inner);
    device.set_primary_selection(move |_, proxy| {
        if let Some(inner) = weak.upgrade() {
            inner.on_selection(SelectionKind::Primary, proxy);
        }
    });
    let weak = Rc::downgrade(inner);
    device.set_finished(move |_| {
        if let Some(inner) = weak.upgrade() {
            inner.on_finished();
        }
    });
    device
}

/// Wraps a wlr device proxy and installs its handlers.
fn wlr_device(inner: &Rc<Inner>, proxy: Proxy) -> Sp<CcZwlrDataControlDeviceV1> {
    let device = CcZwlrDataControlDeviceV1::new(proxy);
    let weak = Rc::downgrade(inner);
    device.set_data_offer(move |_, proxy| {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let offer = CcZwlrDataControlOfferV1::new(proxy.clone());
        let mimes: Rc<RefCell<Vec<String>>> = Rc::default();
        let collected = mimes.clone();
        offer.set_offer(move |_, mime| collected.borrow_mut().push(mime.to_owned()));
        inner.on_data_offer(OfferProxy::Wlr(offer), proxy.clone(), mimes);
    });
    let weak = Rc::downgrade(inner);
    device.set_selection(move |_, proxy| {
        if let Some(inner) = weak.upgrade() {
            inner.on_selection(SelectionKind::Clipboard, proxy);
        }
    });
    let weak = Rc::downgrade(inner);
    device.set_primary_selection(move |_, proxy| {
        if let Some(inner) = weak.upgrade() {
            inner.on_selection(SelectionKind::Primary, proxy);
        }
    });
    let weak = Rc::downgrade(inner);
    device.set_finished(move |_| {
        if let Some(inner) = weak.upgrade() {
            inner.on_finished();
        }
    });
    device
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_offers_the_toolkit_types() {
        let data = SelectionData::text("héllo");
        let types: Vec<&str> = data.entries.iter().map(|(mime, _)| mime.as_str()).collect();
        assert_eq!(
            types,
            [
                "text/plain;charset=utf-8",
                "text/plain",
                "UTF8_STRING",
                "STRING",
                "TEXT"
            ]
        );
        for (_, bytes) in &data.entries {
            assert_eq!(&**bytes, "héllo".as_bytes());
        }
    }

    #[test]
    fn with_replaces_a_type_and_keeps_the_order() {
        let data = SelectionData::new()
            .with("text/plain", b"one".to_vec())
            .with("image/png", b"png".to_vec())
            .with("text/plain", b"two".to_vec());
        assert_eq!(data.entries.len(), 2);
        assert_eq!(data.entries[0].0, "image/png");
        assert_eq!(data.entries[1].0, "text/plain");
        assert_eq!(&*data.get("text/plain").unwrap(), b"two");
        assert!(data.get("text/html").is_none());
    }

    #[test]
    fn the_empty_data_has_no_types() {
        assert!(SelectionData::new().entries.is_empty());
    }

    #[test]
    fn write_some_writes_everything_to_a_pipe_that_takes_it() {
        let (read, write) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).unwrap();
        let mut writer = Writer {
            fd: write,
            data: Rc::from(&b"hello"[..]),
            position: 0,
            _registration: None,
            _timeout: None,
        };
        assert!(write_some(&mut writer));
        drop(writer);
        let mut buffer = [0u8; 16];
        let count = rustix::io::read(&read, &mut buffer).unwrap();
        assert_eq!(&buffer[..count], b"hello");
        assert_eq!(rustix::io::read(&read, &mut buffer).unwrap(), 0, "EOF");
    }

    #[test]
    fn write_some_stops_when_the_pipe_is_full() {
        let (read, write) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).unwrap();
        rustix::fs::fcntl_setfl(&write, rustix::fs::OFlags::NONBLOCK).unwrap();
        let size = 4 << 20;
        let mut writer = Writer {
            fd: write,
            data: Rc::from(vec![7u8; size]),
            position: 0,
            _registration: None,
            _timeout: None,
        };
        assert!(!write_some(&mut writer), "a pipe holds less than 4 MiB");
        let first = writer.position;
        assert!(first > 0 && first < size);
        // Draining lets the rest through.
        let mut total = 0;
        let mut buffer = vec![0u8; 1 << 16];
        rustix::fs::fcntl_setfl(&read, rustix::fs::OFlags::NONBLOCK).unwrap();
        loop {
            match rustix::io::read(&read, &mut buffer) {
                Ok(count) => total += count,
                Err(rustix::io::Errno::AGAIN) => {
                    if write_some(&mut writer) {
                        break;
                    }
                }
                Err(error) => panic!("{error}"),
            }
        }
        while let Ok(count) = rustix::io::read(&read, &mut buffer) {
            if count == 0 {
                break;
            }
            total += count;
        }
        assert_eq!(total, size);
    }

    #[test]
    fn write_some_gives_up_when_the_reader_is_gone() {
        let (read, write) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).unwrap();
        drop(read);
        let mut writer = Writer {
            fd: write,
            data: Rc::from(&b"data"[..]),
            position: 0,
            _registration: None,
            _timeout: None,
        };
        // EPIPE (SIGPIPE is ignored by the test harness' runtime or the
        // write would end the process; rust's runtime sets it to ignore).
        assert!(write_some(&mut writer));
        assert_eq!(writer.position, 0);
    }
}
