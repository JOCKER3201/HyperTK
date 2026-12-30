//! HyperTK, no upstream counterpart: the dconf client (engine + bus worker).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use hypertk_gvariant::Variant;
use rustix::event::{EventfdFlags, eventfd};

use crate::changeset::Changeset;
use crate::engine::{Engine, is_dir, is_key, is_path};
use crate::paths::DconfPaths;
use crate::profile::Profile;
use crate::{WRITER_BUS_NAME, WRITER_INTERFACE, WRITER_PATH_PREFIX};

/// How long [`Client::sync`] waits for the service.
const SYNC_TIMEOUT: Duration = Duration::from_secs(60);
/// How long dropping a client waits for its receiver thread.
const JOIN_TIMEOUT: Duration = Duration::from_secs(2);

/// Which bus the worker talks to.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Bus {
    /// The session bus (`$DBUS_SESSION_BUS_ADDRESS`).
    #[default]
    Session,
    /// An explicit address (tests run a private bus).
    Address(String),
}

impl Bus {
    /// A blocking connection to this bus.
    pub(crate) fn connect(&self) -> io::Result<zbus::blocking::Connection> {
        let connection = match self {
            Bus::Session => zbus::blocking::Connection::session(),
            Bus::Address(address) => zbus::blocking::connection::Builder::address(address.as_str())
                .and_then(|builder| builder.build()),
        };
        connection.map_err(bus_error)
    }
}

/// A zbus error as an I/O error.
pub(crate) fn bus_error(e: zbus::Error) -> io::Error {
    match e {
        zbus::Error::InputOutput(e) => io::Error::new(e.kind(), e.to_string()),
        other => io::Error::other(other.to_string()),
    }
}

/// How to create a [`Client`].
#[derive(Clone, Debug, Default)]
pub struct ClientOptions {
    /// The profile; `None`: [`Profile::load`] with `$DCONF_PROFILE`.
    pub profile: Option<Profile>,
    /// The paths; `None`: [`DconfPaths::from_env`].
    pub paths: Option<DconfPaths>,
    /// The bus.
    pub bus: Bus,
}

/// A change notification (`Notify(s prefix, as paths, s tag)`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// The common prefix.
    pub prefix: String,
    /// Paths relative to the prefix (`[""]`: the prefix itself).
    pub paths: Vec<String>,
    /// The writer's tag; for this client's own writes, the tag `Change`
    /// returned.
    pub tag: String,
    /// Whether the change came from this client.
    pub own: bool,
}

impl Change {
    /// The changed full paths.
    pub fn full_paths(&self) -> Vec<String> {
        if self.paths.is_empty() {
            return vec![self.prefix.clone()];
        }
        self.paths
            .iter()
            .map(|path| format!("{}{}", self.prefix, path))
            .collect()
    }
}

/// A request to the writer thread.
enum Request {
    Change { seq: u64, bytes: Vec<u8> },
    Sync(mpsc::Sender<()>),
}

/// What the worker threads report.
enum Event {
    WriteDone { seq: u64, tag: String },
    WriteFailed { seq: u64, error: String },
    Notify(Notification),
}

#[derive(Clone)]
struct Notification {
    prefix: String,
    paths: Vec<String>,
    tag: String,
}

/// The queue and eventfd shared with the worker threads.
struct Shared {
    queue: Mutex<VecDeque<Event>>,
    eventfd: OwnedFd,
}

impl Shared {
    fn push(&self, event: Event) {
        self.queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(event);
        let _ = rustix::io::write(&self.eventfd, &1u64.to_ne_bytes());
    }
}

/// An own write not yet confirmed by the service's `Notify`.
struct Pending {
    seq: u64,
    tag: Option<String>,
    changeset: Changeset,
}

/// The owner thread's state.
struct State {
    engine: Engine,
    pending: Vec<Pending>,
    /// `Notify`s that may belong to own writes whose tag is not known yet.
    deferred: Vec<Notification>,
    watches: BTreeMap<String, usize>,
    error: Option<String>,
    next_seq: u64,
}

impl State {
    /// The overlay's answer for `key`: `Some(Some(v))` a pending write,
    /// `Some(None)` a pending reset, `None` nothing pending.
    fn overlay(&self, key: &str) -> Option<Option<Variant>> {
        for pending in self.pending.iter().rev() {
            let entries = pending.changeset.entries();
            if let Some(value) = entries.get(key) {
                return Some(value.clone());
            }
            if entries.iter().any(|(path, value)| {
                value.is_none() && is_dir(path) && key.starts_with(path.as_str())
            }) {
                return Some(None);
            }
        }
        None
    }

    fn watched(&self, change: &Change) -> bool {
        change.full_paths().iter().any(|path| {
            self.watches.keys().any(|watch| {
                (path.starts_with(watch.as_str()) && (watch.ends_with('/') || path == watch))
                    || (watch.starts_with(path.as_str()) && path.ends_with('/'))
            })
        })
    }
}

/// The dconf client of one thread: reads through an [`crate::Engine`];
/// writes and change notifications go through a worker thread with zbus's
/// blocking API, which reports to this thread through an eventfd
/// ([`Client::fd`], polled by any event loop) and a queue drained by
/// [`Client::dispatch`]. Writes are visible to [`Client::read`] at once (a
/// local overlay until the service's `Notify` arrives).
pub struct Client {
    state: RefCell<State>,
    shared: Arc<Shared>,
    worker: Option<Worker>,
}

/// The bus side: one connection, a writer and a receiver thread.
struct Worker {
    requests: Option<mpsc::Sender<Request>>,
    connection: Option<zbus::blocking::Connection>,
    writer: Option<JoinHandle<()>>,
    receiver: Option<JoinHandle<()>>,
}

impl Worker {
    fn start(bus: &Bus, user_db: &str, shared: Arc<Shared>) -> io::Result<Worker> {
        let connection = bus.connect()?;
        let object_path = format!("{WRITER_PATH_PREFIX}{user_db}");
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface(WRITER_INTERFACE)
            .and_then(|b| b.member("Notify"))
            .and_then(|b| b.path(object_path.clone()))
            .map(|b| b.build())
            .map_err(bus_error)?;
        let notifications =
            zbus::blocking::MessageIterator::for_match_rule(rule, &connection, Some(256))
                .map_err(bus_error)?;

        let receiver = {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("dconf-notify".into())
                .spawn(move || {
                    for message in notifications {
                        let Ok(message) = message else { break };
                        let body = message.body();
                        match body.deserialize::<(String, Vec<String>, String)>() {
                            Ok((prefix, paths, tag)) => {
                                shared.push(Event::Notify(Notification { prefix, paths, tag }));
                            }
                            Err(e) => log::warn!("dconf: malformed Notify signal: {e}"),
                        }
                    }
                })?
        };

        let (requests, inbox) = mpsc::channel::<Request>();
        let writer = {
            let connection = connection.clone();
            std::thread::Builder::new()
                .name("dconf-writer".into())
                .spawn(move || {
                    for request in inbox {
                        match request {
                            Request::Change { seq, bytes } => {
                                let result = connection
                                    .call_method(
                                        Some(WRITER_BUS_NAME),
                                        object_path.as_str(),
                                        Some(WRITER_INTERFACE),
                                        "Change",
                                        &bytes,
                                    )
                                    .and_then(|reply| reply.body().deserialize::<String>());
                                shared.push(match result {
                                    Ok(tag) => Event::WriteDone { seq, tag },
                                    Err(e) => Event::WriteFailed {
                                        seq,
                                        error: e.to_string(),
                                    },
                                });
                            }
                            Request::Sync(done) => {
                                let _ = done.send(());
                            }
                        }
                    }
                })?
        };
        Ok(Worker {
            requests: Some(requests),
            connection: Some(connection),
            writer: Some(writer),
            receiver: Some(receiver),
        })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Closing the channel ends the writer after its current call.
        self.requests.take();
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
        // Closing the connection ends the receiver's iterator.
        if let Some(connection) = self.connection.take() {
            let _ = connection.close();
        }
        if let Some(receiver) = self.receiver.take() {
            let deadline = Instant::now() + JOIN_TIMEOUT;
            while !receiver.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            if receiver.is_finished() {
                let _ = receiver.join();
            } else {
                log::warn!("dconf: the notification thread did not stop; detaching it");
            }
        }
    }
}

impl Client {
    /// Opens the engine and starts the worker (connects to the bus,
    /// subscribes to `Notify` of the writer's object).
    pub fn new(options: ClientOptions) -> io::Result<Client> {
        let paths = match options.paths {
            Some(paths) => paths,
            None => DconfPaths::from_env()?,
        };
        let profile = match options.profile {
            Some(profile) => profile,
            None => Profile::load(&paths, std::env::var_os("DCONF_PROFILE").as_deref())?,
        };
        let user_db = profile.user_db().map(str::to_owned);
        let engine = Engine::new(profile, paths)?;
        let eventfd = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?;
        let shared = Arc::new(Shared {
            queue: Mutex::new(VecDeque::new()),
            eventfd,
        });
        let worker = match &user_db {
            Some(name) => Some(Worker::start(&options.bus, name, shared.clone())?),
            None => None,
        };
        Ok(Client {
            state: RefCell::new(State {
                engine,
                pending: Vec::new(),
                deferred: Vec::new(),
                watches: BTreeMap::new(),
                error: None,
                next_seq: 0,
            }),
            shared,
            worker,
        })
    }

    /// Re-maps the databases another writer changed since the last read or
    /// [`Client::dispatch`], as libdconf checks the invalidation flag on
    /// every read. The change events stay queued for `dispatch`.
    fn refresh(&self) {
        self.state.borrow_mut().engine.refresh();
    }

    /// The value of a key (pending own writes first). A change another
    /// writer made is seen at once, before its event is dispatched.
    pub fn read(&self, key: &str) -> Option<Variant> {
        self.refresh();
        let state = self.state.borrow();
        if state.engine.is_locked(key) {
            return state.engine.read(key);
        }
        match state.overlay(key) {
            Some(Some(value)) => Some(value),
            Some(None) => state.engine.read_default(key),
            None => state.engine.read(key),
        }
    }

    /// The value in the writable database, pending own writes first.
    pub(crate) fn read_user(&self, key: &str) -> Option<Variant> {
        self.refresh();
        let state = self.state.borrow();
        match state.overlay(key) {
            Some(value) => value,
            None => state.engine.read_user(key),
        }
    }

    /// The system default of a key.
    pub fn read_default(&self, key: &str) -> Option<Variant> {
        self.refresh();
        self.state.borrow().engine.read_default(key)
    }

    /// Names under a directory.
    pub fn list(&self, dir: &str) -> Vec<String> {
        self.refresh();
        let state = self.state.borrow();
        let mut names: BTreeSet<String> = state.engine.list(dir).into_iter().collect();
        if is_dir(dir) {
            for pending in &state.pending {
                for (path, value) in pending.changeset.entries() {
                    if value.is_none() {
                        continue;
                    }
                    if let Some(rest) = path.strip_prefix(dir) {
                        let name = match rest.find('/') {
                            Some(i) => &rest[..=i],
                            None => rest,
                        };
                        names.insert(name.to_owned());
                    }
                }
            }
        }
        names.into_iter().collect()
    }

    /// Whether a key can be written.
    pub fn is_writable(&self, key: &str) -> bool {
        self.worker.is_some() && self.state.borrow().engine.is_writable(key)
    }

    /// Writes (`Some`) or resets (`None`) a key; queued to the worker.
    /// Fails at once for an invalid or locked key.
    pub fn write(&self, key: &str, value: Option<Variant>) -> io::Result<()> {
        let mut changeset = Changeset::new();
        match value {
            Some(value) => changeset.set(key, value),
            None => changeset.reset(key),
        }
        self.change(changeset)
    }

    /// Writes a change set atomically; queued to the worker.
    pub fn change(&self, changeset: Changeset) -> io::Result<()> {
        for (path, value) in changeset.entries() {
            let valid = if value.is_some() {
                is_key(path)
            } else {
                is_path(path)
            };
            if !valid {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "not a dconf {}: {path:?}",
                        if value.is_some() { "key" } else { "path" }
                    ),
                ));
            }
            if !self.is_writable(path) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("dconf key is not writable: {path}"),
                ));
            }
        }
        if changeset.is_empty() {
            return Ok(());
        }
        let requests = self
            .worker
            .as_ref()
            .and_then(|w| w.requests.as_ref())
            .ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "no user database"))?;
        let mut state = self.state.borrow_mut();
        let seq = state.next_seq;
        state.next_seq += 1;
        requests
            .send(Request::Change {
                seq,
                bytes: changeset.serialize(),
            })
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "the dconf worker stopped"))?;
        state.pending.push(Pending {
            seq,
            tag: None,
            changeset,
        });
        Ok(())
    }

    /// Waits until the service answered every queued write (blocks the
    /// calling thread; tests use it).
    pub fn sync(&self) -> io::Result<()> {
        let Some(requests) = self.worker.as_ref().and_then(|w| w.requests.as_ref()) else {
            return Ok(());
        };
        let (done, wait) = mpsc::channel();
        requests
            .send(Request::Sync(done))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "the dconf worker stopped"))?;
        wait.recv_timeout(SYNC_TIMEOUT).map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => {
                io::Error::new(io::ErrorKind::TimedOut, "the dconf service did not answer")
            }
            mpsc::RecvTimeoutError::Disconnected => {
                io::Error::new(io::ErrorKind::BrokenPipe, "the dconf worker stopped")
            }
        })
    }

    /// Reports changes under `path` (a key or directory) from
    /// [`Client::dispatch`]. Watches nest; `/` sees everything.
    pub fn watch(&self, path: &str) {
        if !is_path(path) {
            log::warn!("dconf: not watching invalid path {path:?}");
            return;
        }
        *self
            .state
            .borrow_mut()
            .watches
            .entry(path.to_owned())
            .or_default() += 1;
    }

    /// Undoes one [`Client::watch`].
    pub fn unwatch(&self, path: &str) {
        let mut state = self.state.borrow_mut();
        if let Some(count) = state.watches.get_mut(path) {
            *count -= 1;
            if *count == 0 {
                state.watches.remove(path);
            }
        }
    }

    /// The eventfd: readable when changes or write results wait.
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.shared.eventfd.as_fd()
    }

    /// Reads the eventfd, refreshes the engine and returns the changes
    /// under watched paths, in order.
    pub fn dispatch(&self) -> Vec<Change> {
        let mut counter = [0u8; 8];
        let _ = rustix::io::read(&self.shared.eventfd, &mut counter);
        let events: Vec<Event> = self
            .shared
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect();
        let mut state = self.state.borrow_mut();
        // The service writes the database before it answers or notifies.
        state.engine.refresh();
        let mut changes = Vec::new();
        for event in events {
            match event {
                Event::WriteDone { seq, tag } => {
                    if let Some(pending) = state.pending.iter_mut().find(|p| p.seq == seq) {
                        pending.tag = Some(tag);
                    }
                }
                Event::WriteFailed { seq, error } => {
                    if let Some(i) = state.pending.iter().position(|p| p.seq == seq) {
                        let pending = state.pending.remove(i);
                        let (prefix, paths) = pending.changeset.describe();
                        log::warn!("dconf: write failed: {error}");
                        state.error = Some(error);
                        changes.push(Change {
                            prefix,
                            paths,
                            tag: String::new(),
                            own: true,
                        });
                    }
                }
                Event::Notify(notification) => state.deferred.push(notification),
            }
            // Settle the notifications whose origin is known: own writes by
            // their tag; foreign ones once no own write waits for its tag.
            let untagged = state.pending.iter().any(|p| p.tag.is_none());
            let deferred = std::mem::take(&mut state.deferred);
            for notification in deferred {
                let own = state
                    .pending
                    .iter()
                    .position(|p| p.tag.as_deref() == Some(notification.tag.as_str()));
                if own.is_none() && untagged {
                    state.deferred.push(notification);
                    continue;
                }
                if let Some(i) = own {
                    state.pending.remove(i);
                }
                changes.push(Change {
                    prefix: notification.prefix,
                    paths: notification.paths,
                    tag: notification.tag,
                    own: own.is_some(),
                });
            }
        }
        changes.retain(|change| state.watched(change));
        changes
    }

    /// The error of the last failed background write (the overlay of that
    /// write was dropped and its keys reported as changed).
    pub fn take_error(&self) -> Option<String> {
        self.state.borrow_mut().error.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send<T: Send>() {}

    #[test]
    fn client_is_send() {
        assert_send::<Client>();
    }

    #[test]
    fn full_paths_join_prefix_and_paths() {
        let change = Change {
            prefix: "/a/".into(),
            paths: vec!["".into(), "b".into()],
            tag: "t".into(),
            own: false,
        };
        assert_eq!(change.full_paths(), ["/a/", "/a/b"]);
    }
}
