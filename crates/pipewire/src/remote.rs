// Ported from PipeWire 1.6.12 (MIT):
//   src/pipewire/core.h, src/pipewire/core.c, src/pipewire/proxy.c,
//   src/pipewire/context.c (pw_context_connect: hello, client properties),
//   src/modules/module-protocol-native.c (process_remote, on_remote_data:
//   dispatching received messages, footers, closing fds of unknown
//   objects)
// See LICENSES/MIT-pipewire.txt.
//
// PORT: one Rust handle per connection instead of pw_context + pw_core;
// PORT: listeners are Subscriptions; the loop is hypertk-core's EventLoop
// PORT: (the socket is a Source whose interest follows the output queue).
// PORT: the registry is part of the core's state and lives as long as the
// PORT: connection (one get_registry per Core).
// PORT: pw_map is a Vec of slots; a slot is free again after remove_id.
// PORT: client properties: only the given ones plus application.process.id
// PORT: and application.process.binary (libpipewire adds more defaults).
// PORT: an error on the core with -EPIPE closes the connection (what
// PORT: on_remote_data reports for a hangup); a failed write marks the
// PORT: connection broken and the next dispatch closes it.
// PORT: one bounded Connection::receive per readiness instead of reading
// PORT: until the socket is empty (on_remote_data): a daemon that floods
// PORT: the socket cannot starve the thread's loop.
//
// Owner: pipewire-protocol.

//! The connection to a PipeWire daemon: the core object (id 0), the
//! client object (id 1) and the registry.
//!
//! **Connecting** ([`Core::connect`]): the socket from
//! [`socket_candidates`](crate::socket_candidates); then, as libpipewire
//! does, `core.hello(PW_VERSION_CORE = 4)` and
//! `client.update_properties(properties)` on the client object (id 1); the
//! socket is registered with the current thread's `EventLoop`
//! (`EventLoop::current()`; none: `Error::Io` with `ErrorKind::Other`).
//! Proxy ids are allocated by the client: 0 core, 1 client, then the lowest
//! free id (an id becomes free when the daemon's `core.remove_id(id)`
//! arrives for it, as `pw_map` reuses them).
//!
//! **Core events**: `info` (merged into [`CoreInfo`] and delivered as
//! [`CoreEvent::Info`]), `done(id, seq)` (completes [`Core::sync`]),
//! `ping(id, seq)` (answered with `core.pong(id, seq)` at once, before
//! anything else is read), `error(id, seq, res, message)` (delivered as
//! [`CoreEvent::Error`]; an error on the core (id 0) with `res` `-EPIPE`,
//! or the socket closing, ends the connection: [`CoreEvent::Disconnected`]
//! once),
//! `remove_id(id)` (frees the id; the proxy, if any, is dead),
//! `bound_id(id, global_id)` (a proxy learns its global id),
//! `add_mem`/`remove_mem` (their fds are closed: this client maps no
//! memory), `bound_props(id, global_id, props)`.
//!
//! **Registry**: one `core.get_registry(PW_VERSION_REGISTRY = 3, new_id)`
//! per [`Core`], made on first use of [`Core::registry`]; `global` and
//! `global_remove` keep the list of globals; [`Registry::is_synced`] turns
//! true after the `done` of a `sync` sent right after `get_registry` (every
//! global that existed then has been announced).
//!
//! **Input that does not parse** is logged at warning level and the message
//! is skipped; broken framing closes the connection (the module docs of
//! [`connection`](crate::connection)). After [`CoreEvent::Disconnected`]
//! every pending [`Core::sync`] resolves with `Err(Disconnected)`, every
//! proxy delivers its `Removed` (`Gone` for metadata), and the registry's
//! list of globals is empty.

pub(crate) mod subscribers;

use std::cell::RefCell;
use std::future::Future;
use std::os::fd::{AsFd, OwnedFd};
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::task::{Context, Poll, Waker};

use hypertk_core::{EventLoop, Interest, Readiness, Registration, Source, Subscription};

use crate::connection::{ConnectOptions, Connection, Message};
use crate::error::Error;
use crate::properties::Properties;
use crate::protocol::{self, core_method};
use crate::proxy::{Client, Device, Kind, Link, Metadata, Node, Port, ProxyInner};
use crate::spa::interface;
use subscribers::Subscribers;

/// `SPA_ASYNC_BIT`.
const ASYNC_BIT: u32 = 1 << 30;
/// `SPA_ASYNC_SEQ_MASK`.
const ASYNC_SEQ_MASK: u32 = ASYNC_BIT - 1;
/// `EPIPE` (Linux's value; the daemon sends negative errnos).
const EPIPE: i32 = 32;

/// `pw_core_info`, merged over the `info` events.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CoreInfo {
    /// The core's global id.
    pub id: u32,
    /// `cookie`.
    pub cookie: u32,
    /// `user-name`.
    pub user_name: String,
    /// `host-name`.
    pub host_name: String,
    /// `version`.
    pub version: String,
    /// The core's name (`core.name`, e.g. `pipewire-0`).
    pub name: String,
    /// The core's properties.
    pub props: Properties,
}

/// What the core reports.
#[derive(Clone, Debug, PartialEq)]
pub enum CoreEvent {
    /// The info changed (`change_mask` of the event).
    Info(u64),
    /// `core.error`.
    Error {
        /// The id of the object the error is about.
        id: u32,
        /// The sequence number of the request that failed.
        seq: i32,
        /// The negative errno.
        res: i32,
        /// The daemon's message.
        message: String,
    },
    /// The connection ended (once; every proxy is dead after it).
    Disconnected,
}

/// The kind of a global, from its interface type name.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ObjectType {
    /// `PipeWire:Interface:Core`.
    Core,
    /// `PipeWire:Interface:Client`.
    Client,
    /// `PipeWire:Interface:Node`.
    Node,
    /// `PipeWire:Interface:Device`.
    Device,
    /// `PipeWire:Interface:Port`.
    Port,
    /// `PipeWire:Interface:Link`.
    Link,
    /// `PipeWire:Interface:Factory`.
    Factory,
    /// `PipeWire:Interface:Module`.
    Module,
    /// `PipeWire:Interface:Metadata`.
    Metadata,
    /// `PipeWire:Interface:Profiler`.
    Profiler,
    /// Any other `PipeWire:Interface:*` (the full type name).
    Other(String),
}

impl ObjectType {
    /// From `PipeWire:Interface:<Name>`.
    pub fn from_type_name(name: &str) -> ObjectType {
        match name {
            interface::CORE => ObjectType::Core,
            interface::CLIENT => ObjectType::Client,
            interface::NODE => ObjectType::Node,
            interface::DEVICE => ObjectType::Device,
            interface::PORT => ObjectType::Port,
            interface::LINK => ObjectType::Link,
            interface::FACTORY => ObjectType::Factory,
            interface::MODULE => ObjectType::Module,
            interface::METADATA => ObjectType::Metadata,
            interface::PROFILER => ObjectType::Profiler,
            other => ObjectType::Other(other.to_string()),
        }
    }
}

/// A global announced by the registry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Global {
    /// The global id.
    pub id: u32,
    /// The client's permissions on it (`PW_PERM_*`: R 0400, W 0200, X 0100,
    /// M 0010).
    pub permissions: u32,
    /// The interface type name.
    pub type_name: String,
    /// Its kind.
    pub object_type: ObjectType,
    /// The interface version the daemon offers.
    pub version: u32,
    /// Its properties (`object.serial`, `node.name`, `media.class`,
    /// `metadata.name`, ...).
    pub props: Properties,
}

/// What the registry reports.
#[derive(Clone, Debug, PartialEq)]
pub enum RegistryEvent {
    /// `global`.
    Added(Global),
    /// `global_remove(id)`.
    Removed(u32),
    /// The initial sync completed ([`Registry::is_synced`]).
    Synced,
}

/// A connection to a daemon. Cheap to clone (all clones are the same
/// connection); `!Send`. The connection closes when the last clone and
/// every proxy are dropped, or at [`Core::disconnect`].
#[derive(Clone)]
pub struct Core {
    inner: Rc<CoreInner>,
}

impl Core {
    /// Connects as the module docs say.
    pub fn connect(options: &ConnectOptions) -> Result<Core, Error> {
        let event_loop = current_loop()?;
        let connection = Connection::connect(options)?;
        Core::start(event_loop, connection, options.properties.clone())
    }

    /// Uses an already connected stream socket (tests: one end of a
    /// `socketpair` whose other end plays the daemon), then the same as
    /// `connect`.
    pub fn from_fd(fd: OwnedFd, properties: Properties) -> Result<Core, Error> {
        let event_loop = current_loop()?;
        let connection = Connection::new(fd)?;
        Core::start(event_loop, connection, properties)
    }

    /// The core's info (`None` before the first `info` event).
    pub fn info(&self) -> Option<CoreInfo> {
        self.inner.state.borrow().info.clone()
    }

    /// Whether the connection is open.
    pub fn is_connected(&self) -> bool {
        self.inner.is_connected()
    }

    /// `core.sync(0, seq)`; resolves with the `seq` when the matching
    /// `done` arrives (everything sent before it has been processed by the
    /// daemon and every event it caused has been delivered), or with
    /// `Disconnected`.
    pub fn sync(&self) -> impl Future<Output = Result<i32, Error>> + 'static + use<> {
        let slot = Rc::new(SyncSlot::default());
        let sent = {
            let mut state = self.inner.state.borrow_mut();
            state.send_sync().map(|seq| {
                state.syncs.push((seq, slot.clone()));
            })
        };
        if let Err(error) = sent {
            slot.complete(Err(error));
        }
        SyncFuture { slot }
    }

    /// The registry (bound on the first call).
    pub fn registry(&self) -> Registry {
        {
            let mut state = self.inner.state.borrow_mut();
            if state.registry.is_none()
                && state.connected
                && let Err(error) = state.bind_registry()
            {
                log::warn!("cannot get the PipeWire registry: {error}");
            }
        }
        Registry {
            core: self.inner.clone(),
        }
    }

    /// Closes the connection now (`CoreEvent::Disconnected` follows).
    pub fn disconnect(&self) {
        self.inner.close();
    }

    /// Calls `callback` for every core event, in order.
    pub fn subscribe(&self, callback: impl FnMut(&CoreEvent) + 'static) -> Subscription {
        self.inner.core_events.subscribe(callback)
    }

    /// Registers the connection with the loop and says hello.
    fn start(
        event_loop: EventLoop,
        connection: Connection,
        properties: Properties,
    ) -> Result<Core, Error> {
        let inner = Rc::new(CoreInner {
            event_loop: event_loop.clone(),
            state: RefCell::new(CoreState {
                conn: None,
                registration: None,
                connected: true,
                broken: false,
                send_seq: 0,
                recv_generation: 0,
                sent_generation: 0,
                objects: vec![Slot::Core, Slot::Client],
                info: None,
                syncs: Vec::new(),
                registry: None,
            }),
            core_events: Subscribers::new(),
            registry_events: Subscribers::new(),
        });
        let registration = event_loop.add_source(
            connection.fd().as_fd(),
            Interest::READABLE,
            CoreSource {
                core: Rc::downgrade(&inner),
            },
        )?;
        {
            let mut state = inner.state.borrow_mut();
            state.conn = Some(connection);
            state.registration = Some(registration);
            // pw_core_connect: hello, then the client's properties.
            state.send(
                protocol::ID_CORE,
                core_method::HELLO,
                protocol::core_hello(interface::CORE_VERSION),
            )?;
            state.send(
                protocol::ID_CLIENT,
                protocol::CLIENT_METHOD_UPDATE_PROPERTIES,
                protocol::client_update_properties(&client_properties(properties)),
            )?;
        }
        Ok(Core { inner })
    }
}

/// The current thread's loop.
fn current_loop() -> Result<EventLoop, Error> {
    EventLoop::current().ok_or_else(|| {
        Error::from(std::io::Error::other(
            "no hypertk_core::EventLoop on this thread",
        ))
    })
}

/// The client's properties with the process id and binary added when
/// missing.
fn client_properties(mut properties: Properties) -> Properties {
    if properties.get("application.process.id").is_none() {
        properties.insert("application.process.id", std::process::id().to_string());
    }
    if properties.get("application.process.binary").is_none()
        && let Some(binary) = std::env::current_exe().ok().and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
    {
        properties.insert("application.process.binary", binary);
    }
    properties
}

/// The registry of a [`Core`]. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct Registry {
    core: Rc<CoreInner>,
}

impl Registry {
    /// Every global known now, in announcement order.
    pub fn globals(&self) -> Vec<Global> {
        let state = self.core.state.borrow();
        state
            .registry
            .as_ref()
            .map(|registry| registry.globals.clone())
            .unwrap_or_default()
    }

    /// One global.
    pub fn global(&self, id: u32) -> Option<Global> {
        let state = self.core.state.borrow();
        state
            .registry
            .as_ref()?
            .globals
            .iter()
            .find(|global| global.id == id)
            .cloned()
    }

    /// The initial globals have all been announced.
    pub fn is_synced(&self) -> bool {
        let state = self.core.state.borrow();
        state
            .registry
            .as_ref()
            .is_some_and(|registry| registry.synced)
    }

    /// `registry.bind(id, type, version, new_id)` for a node global (at
    /// most [`interface::NODE_VERSION`](crate::spa::interface::NODE_VERSION)
    /// or the global's version, whichever is lower). Errors: `NotFound`
    /// (unknown id or another type), `Disconnected`.
    pub fn bind_node(&self, id: u32) -> Result<Node, Error> {
        CoreInner::bind(&self.core, id, Kind::Node).map(Node::from_inner)
    }

    /// The same for a device.
    pub fn bind_device(&self, id: u32) -> Result<Device, Error> {
        CoreInner::bind(&self.core, id, Kind::Device).map(Device::from_inner)
    }

    /// The same for a port.
    pub fn bind_port(&self, id: u32) -> Result<Port, Error> {
        CoreInner::bind(&self.core, id, Kind::Port).map(Port::from_inner)
    }

    /// The same for a link.
    pub fn bind_link(&self, id: u32) -> Result<Link, Error> {
        CoreInner::bind(&self.core, id, Kind::Link).map(Link::from_inner)
    }

    /// The same for a client.
    pub fn bind_client(&self, id: u32) -> Result<Client, Error> {
        CoreInner::bind(&self.core, id, Kind::Client).map(Client::from_inner)
    }

    /// The same for a metadata object.
    pub fn bind_metadata(&self, id: u32) -> Result<Metadata, Error> {
        CoreInner::bind(&self.core, id, Kind::Metadata).map(Metadata::from_inner)
    }

    /// Calls `callback` for every registry event, in order. Globals that
    /// exist already are not replayed: read [`Registry::globals`] first.
    pub fn subscribe(&self, callback: impl FnMut(&RegistryEvent) + 'static) -> Subscription {
        self.core.registry_events.subscribe(callback)
    }
}

/// A pending [`Core::sync`].
#[derive(Default)]
struct SyncSlot {
    result: RefCell<Option<Result<i32, Error>>>,
    waker: RefCell<Option<Waker>>,
}

impl SyncSlot {
    fn complete(&self, result: Result<i32, Error>) {
        *self.result.borrow_mut() = Some(result);
        if let Some(waker) = self.waker.borrow_mut().take() {
            waker.wake();
        }
    }
}

/// The future of [`Core::sync`].
struct SyncFuture {
    slot: Rc<SyncSlot>,
}

impl Future for SyncFuture {
    type Output = Result<i32, Error>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if let Some(result) = self.slot.result.borrow_mut().take() {
            return Poll::Ready(result);
        }
        *self.slot.waker.borrow_mut() = Some(cx.waker().clone());
        Poll::Pending
    }
}

/// What an id of the client's object map holds.
enum Slot {
    /// Unused.
    Free,
    /// The core (id 0).
    Core,
    /// The client (id 1).
    Client,
    /// The registry.
    Registry,
    /// A proxy.
    Live(Weak<ProxyInner>),
    /// A proxy that was dropped: `core.destroy` is sent, `remove_id` not
    /// yet received.
    Zombie,
}

/// The registry's part of the core's state.
struct RegistryState {
    id: u32,
    globals: Vec<Global>,
    synced: bool,
    /// The `seq` of the sync sent after `get_registry`.
    sync_seq: i32,
}

/// The mutable state of a connection.
struct CoreState {
    conn: Option<Connection>,
    registration: Option<Registration>,
    connected: bool,
    /// A write failed; the next dispatch closes the connection.
    broken: bool,
    /// The `seq` of the next message sent.
    send_seq: u32,
    /// `pw_core.recv_generation`.
    recv_generation: u64,
    /// `footer_core_global_state.last_recv_generation`.
    sent_generation: u64,
    objects: Vec<Slot>,
    info: Option<CoreInfo>,
    syncs: Vec<(i32, Rc<SyncSlot>)>,
    registry: Option<RegistryState>,
}

impl CoreState {
    /// Sends one message (with the generation footer when it changed);
    /// returns its `seq`.
    fn send(&mut self, id: u32, opcode: u8, mut body: Vec<u8>) -> Result<u32, Error> {
        if !self.connected {
            return Err(Error::Disconnected);
        }
        let Some(conn) = self.conn.as_mut() else {
            return Err(Error::Disconnected);
        };
        if self.recv_generation != self.sent_generation {
            self.sent_generation = self.recv_generation;
            protocol::append_generation_footer(&mut body, self.recv_generation);
        }
        let seq = self.send_seq;
        self.send_seq = (seq + 1) & ASYNC_SEQ_MASK;
        let message = Message {
            id,
            opcode,
            seq,
            body,
            fds: Vec::new(),
        };
        match conn.send(message) {
            Ok(()) => Ok(seq),
            Err(error) => {
                log::warn!("writing to PipeWire failed: {error}");
                self.broken = true;
                Err(Error::from(error))
            }
        }
    }

    /// `core_method_marshal_sync(0, SPA_RESULT_RETURN_ASYNC(msg seq))`;
    /// returns that value.
    fn send_sync(&mut self) -> Result<i32, Error> {
        let seq = (ASYNC_BIT | (self.send_seq & ASYNC_SEQ_MASK)) as i32;
        self.send(
            protocol::ID_CORE,
            core_method::SYNC,
            protocol::core_sync(protocol::ID_CORE, seq),
        )?;
        Ok(seq)
    }

    /// The lowest free id (from 2 on).
    fn alloc_id(&mut self) -> u32 {
        if let Some(index) = self
            .objects
            .iter()
            .position(|slot| matches!(slot, Slot::Free))
        {
            return index as u32;
        }
        self.objects.push(Slot::Free);
        (self.objects.len() - 1) as u32
    }

    /// `get_registry` and the sync that ends the initial globals.
    fn bind_registry(&mut self) -> Result<(), Error> {
        let id = self.alloc_id();
        self.objects[id as usize] = Slot::Registry;
        self.send(
            protocol::ID_CORE,
            core_method::GET_REGISTRY,
            protocol::core_get_registry(interface::REGISTRY_VERSION, id),
        )?;
        let sync_seq = self.send_sync()?;
        self.registry = Some(RegistryState {
            id,
            globals: Vec::new(),
            synced: false,
            sync_seq,
        });
        Ok(())
    }
}

/// The shared part of a connection.
pub(crate) struct CoreInner {
    event_loop: EventLoop,
    state: RefCell<CoreState>,
    core_events: Subscribers<CoreEvent>,
    registry_events: Subscribers<RegistryEvent>,
}

impl CoreInner {
    pub(crate) fn is_connected(&self) -> bool {
        self.state.borrow().connected
    }

    /// Sends a method of object `id`.
    pub(crate) fn send(&self, id: u32, opcode: u8, body: Vec<u8>) -> Result<(), Error> {
        self.state.borrow_mut().send(id, opcode, body).map(|_| ())
    }

    /// A proxy's last handle was dropped: `core.destroy(id)` (when the
    /// daemon has not removed it), and the id stays taken until
    /// `remove_id`.
    pub(crate) fn proxy_dropped(self: &Rc<Self>, id: u32) {
        let Ok(mut state) = self.state.try_borrow_mut() else {
            // Dropped while the state is in use: finish it on the loop.
            let core = self.clone();
            self.event_loop
                .add_idle(move || core.proxy_dropped(id))
                .detach();
            return;
        };
        if !state.connected {
            return;
        }
        let index = id as usize;
        if !matches!(state.objects.get(index), Some(Slot::Live(_))) {
            return;
        }
        state.objects[index] = Slot::Zombie;
        if let Err(error) = state.send(
            protocol::ID_CORE,
            core_method::DESTROY,
            protocol::core_destroy(id),
        ) {
            log::debug!("cannot destroy PipeWire proxy {id}: {error}");
        }
    }

    /// `pw_registry_bind`.
    fn bind(core: &Rc<CoreInner>, global_id: u32, kind: Kind) -> Result<Rc<ProxyInner>, Error> {
        let mut state = core.state.borrow_mut();
        if !state.connected {
            return Err(Error::Disconnected);
        }
        let registry = state.registry.as_ref().ok_or(Error::NotFound(global_id))?;
        let registry_id = registry.id;
        let global = registry
            .globals
            .iter()
            .find(|global| global.id == global_id && global.object_type == kind.object_type())
            .cloned()
            .ok_or(Error::NotFound(global_id))?;
        let version = kind.version().min(global.version);
        let new_id = state.alloc_id();
        state.objects[new_id as usize] = Slot::Zombie;
        if let Err(error) = state.send(
            registry_id,
            protocol::REGISTRY_METHOD_BIND,
            protocol::registry_bind(global_id, &global.type_name, version, new_id),
        ) {
            state.objects[new_id as usize] = Slot::Free;
            return Err(error);
        }
        let proxy = Rc::new(ProxyInner::new(core.clone(), new_id, kind, &global));
        state.objects[new_id as usize] = Slot::Live(Rc::downgrade(&proxy));
        Ok(proxy)
    }

    /// Writes what is queued.
    fn flush(&self) {
        let mut state = self.state.borrow_mut();
        let result = match state.conn.as_mut() {
            Some(conn) if conn.wants_write() => conn.flush(),
            _ => return,
        };
        if let Err(error) = result {
            log::warn!("writing to PipeWire failed: {error}");
            state.broken = true;
        }
    }

    /// What the socket should wait for.
    fn interest(&self) -> Option<Interest> {
        let Ok(state) = self.state.try_borrow() else {
            return Some(Interest::READABLE);
        };
        match state.conn.as_ref() {
            Some(conn) if conn.wants_write() => Some(Interest::READABLE | Interest::WRITABLE),
            Some(_) => Some(Interest::READABLE),
            None => None,
        }
    }

    /// The socket is ready.
    fn dispatch(self: &Rc<Self>, readiness: Readiness) {
        if readiness.contains(Readiness::WRITABLE) {
            self.flush();
        }
        if readiness.contains(Readiness::READABLE)
            || readiness.contains(Readiness::HANGUP)
            || readiness.contains(Readiness::ERROR)
        {
            // One bounded receive per readiness: a daemon that never stops
            // sending cannot hold the loop (the socket is level-triggered,
            // so a backlog is read on the next turn; `receive` frames every
            // complete message it buffered, so nothing complete waits in
            // the buffer for data that will not come).
            let received = {
                let mut state = self.state.borrow_mut();
                match state.conn.as_mut() {
                    Some(conn) => conn.receive(),
                    None => return,
                }
            };
            match received {
                Ok(messages) => {
                    for message in messages {
                        if !self.is_connected() {
                            return;
                        }
                        self.process(message);
                    }
                }
                Err(error) => {
                    if error.kind() == std::io::ErrorKind::UnexpectedEof {
                        log::info!("the PipeWire daemon closed the connection");
                    } else {
                        log::warn!("PipeWire connection failed: {error}");
                    }
                    self.close();
                    return;
                }
            }
        }
        if self.state.borrow().broken {
            self.close();
        }
    }

    /// Handles one received message (`process_remote`).
    fn process(self: &Rc<Self>, message: Message) {
        if let Some(generation) = protocol::footer_generation(&message.body) {
            let mut state = self.state.borrow_mut();
            state.recv_generation = state.recv_generation.max(generation);
        }
        if message.id == protocol::ID_CORE {
            self.core_message(message.opcode, &message.body);
            return;
        }
        enum Target {
            Registry,
            Client,
            Proxy(Weak<ProxyInner>),
            Nothing,
        }
        let target = match self.state.borrow().objects.get(message.id as usize) {
            Some(Slot::Registry) => Target::Registry,
            Some(Slot::Client) => Target::Client,
            Some(Slot::Live(proxy)) => Target::Proxy(proxy.clone()),
            _ => Target::Nothing,
        };
        match target {
            Target::Registry => self.registry_message(message.opcode, &message.body),
            Target::Client => {
                // Events of our own client object: nothing to keep.
                log::trace!("PipeWire client event {}", message.opcode);
            }
            Target::Proxy(proxy) => {
                if let Some(proxy) = proxy.upgrade() {
                    proxy.dispatch(message.opcode, &message.body);
                }
            }
            Target::Nothing => {
                // Unknown or zombie object: its fds are closed with the
                // message.
                log::debug!(
                    "PipeWire message {} for object {} without proxy",
                    message.opcode,
                    message.id
                );
            }
        }
    }

    /// A core event.
    fn core_message(self: &Rc<Self>, opcode: u8, body: &[u8]) {
        let event = match protocol::core_event(opcode, body) {
            Ok(Some(event)) => event,
            Ok(None) => {
                log::warn!("unknown PipeWire core event {opcode}");
                return;
            }
            Err(error) => {
                log::warn!("invalid PipeWire core event {opcode}: {error}");
                return;
            }
        };
        match event {
            protocol::CoreEventMessage::Info { change_mask, info } => {
                {
                    let mut state = self.state.borrow_mut();
                    // pw_core_info_merge: names on the first info, props
                    // when their bit is set.
                    let merged = match state.info.take() {
                        Some(mut old) => {
                            if change_mask & protocol::CORE_CHANGE_MASK_PROPS != 0 {
                                old.props = info.props;
                            }
                            old
                        }
                        None => {
                            let mut first = info;
                            if change_mask & protocol::CORE_CHANGE_MASK_PROPS == 0 {
                                first.props = Properties::new();
                            }
                            first
                        }
                    };
                    state.info = Some(merged);
                }
                self.core_events.emit(CoreEvent::Info(change_mask));
            }
            protocol::CoreEventMessage::Done { id, seq } => self.done(id, seq),
            protocol::CoreEventMessage::Ping { id, seq } => {
                let result = self.state.borrow_mut().send(
                    protocol::ID_CORE,
                    core_method::PONG,
                    protocol::core_pong(id, seq),
                );
                if let Err(error) = result {
                    log::debug!("cannot answer a PipeWire ping: {error}");
                }
            }
            protocol::CoreEventMessage::Error {
                id,
                seq,
                res,
                message,
            } => {
                log::debug!("PipeWire error on {id} (seq {seq}): {res} {message}");
                self.core_events.emit(CoreEvent::Error {
                    id,
                    seq,
                    res,
                    message,
                });
                if id == protocol::ID_CORE && res == -EPIPE {
                    self.close();
                }
            }
            protocol::CoreEventMessage::RemoveId(id) => self.remove_id(id),
            protocol::CoreEventMessage::BoundId { id, global_id }
            | protocol::CoreEventMessage::BoundProps { id, global_id } => {
                log::trace!("PipeWire proxy {id} bound to global {global_id}");
            }
            protocol::CoreEventMessage::AddMem | protocol::CoreEventMessage::RemoveMem => {}
        }
    }

    /// `done(id, seq)`.
    fn done(&self, id: u32, seq: i32) {
        if id != protocol::ID_CORE {
            return;
        }
        let (slots, synced) = {
            let mut state = self.state.borrow_mut();
            let mut slots = Vec::new();
            state.syncs.retain(|(pending, slot)| {
                if *pending == seq {
                    slots.push(slot.clone());
                    false
                } else {
                    true
                }
            });
            let synced = match state.registry.as_mut() {
                Some(registry) if !registry.synced && registry.sync_seq == seq => {
                    registry.synced = true;
                    true
                }
                _ => false,
            };
            (slots, synced)
        };
        if synced {
            self.registry_events.emit(RegistryEvent::Synced);
        }
        for slot in slots {
            slot.complete(Ok(seq));
        }
    }

    /// `remove_id(id)`: the id is free again; a live proxy is dead.
    fn remove_id(&self, id: u32) {
        let proxy = {
            let mut state = self.state.borrow_mut();
            let index = id as usize;
            match state.objects.get(index) {
                Some(Slot::Live(_)) | Some(Slot::Zombie) => {
                    match std::mem::replace(&mut state.objects[index], Slot::Free) {
                        Slot::Live(proxy) => Some(proxy),
                        _ => None,
                    }
                }
                _ => None,
            }
        };
        if let Some(proxy) = proxy.and_then(|proxy| proxy.upgrade()) {
            proxy.removed();
        }
    }

    /// A registry event.
    fn registry_message(&self, opcode: u8, body: &[u8]) {
        match opcode {
            protocol::REGISTRY_EVENT_GLOBAL => {
                let (id, permissions, type_name, version, props) =
                    match protocol::registry_global(body) {
                        Ok(global) => global,
                        Err(error) => {
                            log::warn!("invalid PipeWire global: {error}");
                            return;
                        }
                    };
                let global = Global {
                    id,
                    permissions,
                    object_type: ObjectType::from_type_name(&type_name),
                    type_name,
                    version,
                    props,
                };
                {
                    let mut state = self.state.borrow_mut();
                    let Some(registry) = state.registry.as_mut() else {
                        return;
                    };
                    match registry.globals.iter_mut().find(|known| known.id == id) {
                        Some(known) => *known = global.clone(),
                        None => registry.globals.push(global.clone()),
                    }
                }
                self.registry_events.emit(RegistryEvent::Added(global));
            }
            protocol::REGISTRY_EVENT_GLOBAL_REMOVE => {
                let id = match protocol::registry_global_remove(body) {
                    Ok(id) => id,
                    Err(error) => {
                        log::warn!("invalid PipeWire global_remove: {error}");
                        return;
                    }
                };
                let proxies: Vec<Weak<ProxyInner>> = {
                    let mut state = self.state.borrow_mut();
                    if let Some(registry) = state.registry.as_mut() {
                        registry.globals.retain(|global| global.id != id);
                    }
                    state
                        .objects
                        .iter()
                        .filter_map(|slot| match slot {
                            Slot::Live(proxy) => Some(proxy.clone()),
                            _ => None,
                        })
                        .collect()
                };
                for proxy in proxies.iter().filter_map(Weak::upgrade) {
                    if proxy.global_id() == id {
                        proxy.global_removed();
                    }
                }
                self.registry_events.emit(RegistryEvent::Removed(id));
            }
            other => log::warn!("unknown PipeWire registry event {other}"),
        }
    }

    /// Ends the connection: pending syncs fail, `Disconnected`, then every
    /// proxy is dead.
    fn close(&self) {
        let (registration, connection, syncs, proxies) = {
            let mut state = self.state.borrow_mut();
            if !state.connected {
                return;
            }
            state.connected = false;
            let proxies: Vec<Weak<ProxyInner>> = state
                .objects
                .drain(..)
                .filter_map(|slot| match slot {
                    Slot::Live(proxy) => Some(proxy),
                    _ => None,
                })
                .collect();
            if let Some(registry) = state.registry.as_mut() {
                registry.globals.clear();
            }
            (
                state.registration.take(),
                state.conn.take(),
                std::mem::take(&mut state.syncs),
                proxies,
            )
        };
        drop(registration);
        drop(connection);
        for (_, slot) in syncs {
            slot.complete(Err(Error::Disconnected));
        }
        self.core_events.emit(CoreEvent::Disconnected);
        for proxy in proxies.iter().filter_map(Weak::upgrade) {
            proxy.disconnected();
        }
    }
}

impl Drop for CoreInner {
    fn drop(&mut self) {
        // The registration and the socket go with the state; nothing is
        // emitted (no handle is left to receive it).
        let state = self.state.get_mut();
        state.registration.take();
        state.conn.take();
    }
}

/// The connection's socket in the loop.
struct CoreSource {
    core: Weak<CoreInner>,
}

impl Source for CoreSource {
    fn prepare(&mut self) -> bool {
        if let Some(core) = self.core.upgrade() {
            core.flush();
        }
        false
    }

    fn interest(&self) -> Option<Interest> {
        self.core.upgrade().and_then(|core| core.interest())
    }

    fn dispatch(&mut self, readiness: Readiness) {
        if readiness.is_empty() {
            return;
        }
        if let Some(core) = self.core.upgrade() {
            core.dispatch(readiness);
        }
    }
}
