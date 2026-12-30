//! HyperTK, no upstream counterpart: the main-thread HyperWM service,
//! written from the formats of HyperWM's IPC (see the crate docs).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::io::{self, Read};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::rc::{Rc, Weak};
use std::time::Duration;

use hypertk_core::{
    EventLoop, Interest, Readiness, Registration, Task, Timer, WatchEvent, WatchMask,
};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType};

use crate::event::{Address, Event};
use crate::ipc::{
    Ipc, IpcError, SocketPaths, parse_active_window, parse_devices, parse_json_reply, parse_layers,
    parse_locked, parse_option,
};
use crate::model::{
    Client, Devices, Layer, Monitor, OptionValue, Workspace, WorkspaceKind, WorkspaceRef,
    WorkspaceRule,
};
use crate::subscription::Subscription;

/// The first reconnect attempt comes this long after the connection broke.
const RECONNECT_INITIAL: Duration = Duration::from_millis(250);

/// The reconnect delay doubles up to this.
const RECONNECT_MAX: Duration = Duration::from_secs(5);

/// The event socket's file name in the instance directory.
const EVENT_SOCKET_NAME: &str = ".socket2.sock";

/// Models that a batch request can fetch (one bit each).
mod dirty {
    pub const MONITORS: u16 = 1 << 0;
    pub const WORKSPACES: u16 = 1 << 1;
    pub const CLIENTS: u16 = 1 << 2;
    pub const ACTIVE_WINDOW: u16 = 1 << 3;
    pub const LAYERS: u16 = 1 << 4;
    pub const DEVICES: u16 = 1 << 5;
    pub const RULES: u16 = 1 << 6;
    pub const OPTIONS: u16 = 1 << 7;
    pub const LOCKED: u16 = 1 << 8;
    pub const SUBMAP: u16 = 1 << 9;
    pub const ALL: u16 = (1 << 10) - 1;
}

/// Where the service stands with the compositor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConnectionState {
    /// Event socket connected and the models fetched at least once.
    Connected,
    /// Connected, first fetch pending.
    Connecting,
    /// No compositor answering; reconnecting.
    Disconnected,
}

/// What changed, delivered after the models were updated.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Connection(ConnectionState),
    Monitors,
    Workspaces,
    Clients,
    ActiveWindow,
    FocusedMonitor,
    Layers,
    Devices,
    WorkspaceRules,
    /// A watched option's value (its name).
    Option(String),
    Locked,
    Submap,
    /// `configreloaded`, after the dependent models were re-fetched.
    ConfigReloaded,
    /// `activelayout`.
    ActiveLayout {
        keyboard: String,
        layout: String,
    },
}

/// HyperWM's state for the toolkit: models kept current from the event
/// socket, plain getters, change subscriptions, and requests. `!Send`,
/// cheap to clone (an `Rc`).
#[derive(Clone)]
pub struct Hyperwm {
    inner: Rc<Inner>,
}

impl Hyperwm {
    /// Connects to the instance of the environment
    /// ([`SocketPaths::from_env`]); `NotFound` when
    /// `HYPERWM_INSTANCE_SIGNATURE` is unset or empty (not running under
    /// HyperWM) or `XDG_RUNTIME_DIR` is set but empty.
    /// The first fetch runs on the loop: the getters are empty until
    /// `Change::Connection(Connected)`.
    pub fn connect(event_loop: &EventLoop) -> io::Result<Hyperwm> {
        let paths = SocketPaths::from_env().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "HYPERWM_INSTANCE_SIGNATURE is not set (not running under HyperWM) \
                 or XDG_RUNTIME_DIR is set but empty",
            )
        })?;
        Hyperwm::connect_to(event_loop, paths)
    }

    /// Connects to explicit sockets (tests, HyperWM's own instance). Never
    /// fails because the compositor is not there yet: it starts
    /// `Disconnected` and reconnects.
    pub fn connect_to(event_loop: &EventLoop, paths: SocketPaths) -> io::Result<Hyperwm> {
        let inner = Inner::new(event_loop, paths)?;
        inner.start();
        Ok(Hyperwm { inner })
    }

    /// The request client (for requests the service does not wrap).
    pub fn ipc(&self) -> Ipc {
        self.inner.ipc.clone()
    }

    /// The connection state.
    pub fn state(&self) -> ConnectionState {
        self.inner.state.get()
    }

    /// Enabled monitors, in the compositor's order.
    pub fn monitors(&self) -> Vec<Monitor> {
        self.inner.models.borrow().monitors.clone()
    }

    /// A monitor by name.
    pub fn monitor(&self, name: &str) -> Option<Monitor> {
        let models = self.inner.models.borrow();
        models.monitors.iter().find(|m| m.name == name).cloned()
    }

    /// The focused monitor's name.
    pub fn focused_monitor(&self) -> Option<String> {
        self.inner.models.borrow().focused_monitor.clone()
    }

    /// Workspaces, in the compositor's order.
    pub fn workspaces(&self) -> Vec<Workspace> {
        self.inner.models.borrow().workspaces.clone()
    }

    /// A workspace by addressable name.
    pub fn workspace(&self, address: &str) -> Option<Workspace> {
        let models = self.inner.models.borrow();
        models
            .workspaces
            .iter()
            .find(|w| w.address == address)
            .cloned()
    }

    /// The focused monitor's active workspace.
    pub fn active_workspace(&self) -> Option<Workspace> {
        let models = self.inner.models.borrow();
        let focused = models.focused_monitor.as_deref()?;
        let monitor = models.monitors.iter().find(|m| m.name == focused)?;
        let reference = &monitor.active_workspace;
        if reference.address.is_empty() {
            return None;
        }
        if let Some(workspace) = models
            .workspaces
            .iter()
            .find(|w| w.address == reference.address)
        {
            return Some(workspace.clone());
        }
        // Between the event and the re-fetch: what the event told.
        Some(Workspace {
            address: reference.address.clone(),
            id: reference.id,
            kind: reference.kind,
            name: reference.name.clone(),
            monitor: monitor.name.clone(),
            monitor_id: Some(monitor.id),
            windows: 0,
            has_fullscreen: false,
            last_window: Address(0),
            last_window_title: String::new(),
            is_persistent: false,
            tiled_layout: String::new(),
        })
    }

    /// Mapped clients, in the compositor's order.
    pub fn clients(&self) -> Vec<Client> {
        self.inner.models.borrow().clients.clone()
    }

    /// A client by address.
    pub fn client(&self, address: Address) -> Option<Client> {
        let models = self.inner.models.borrow();
        models
            .clients
            .iter()
            .find(|c| c.address == address)
            .cloned()
    }

    /// The focused window.
    pub fn active_window(&self) -> Option<Address> {
        self.inner.models.borrow().active_window
    }

    /// Mapped layer surfaces.
    pub fn layers(&self) -> Vec<Layer> {
        self.inner.models.borrow().layers.clone()
    }

    /// Input devices.
    pub fn devices(&self) -> Devices {
        self.inner.models.borrow().devices.clone()
    }

    /// Workspace rules.
    pub fn workspace_rules(&self) -> Vec<WorkspaceRule> {
        self.inner.models.borrow().workspace_rules.clone()
    }

    /// Whether the session is locked (fetched on connect and by
    /// [`Hyperwm::refresh_locked`]; HyperWM has no event for it).
    pub fn locked(&self) -> bool {
        self.inner.models.borrow().locked
    }

    /// The current submap (`""` for the default one).
    pub fn submap(&self) -> String {
        self.inner.models.borrow().submap.clone()
    }

    /// Starts tracking an option: fetched now, on every connect and on
    /// every `configreloaded`; reported as `Change::Option(name)`.
    pub fn watch_option(&self, name: &str) {
        let added = self.inner.watched.borrow_mut().insert(name.to_owned());
        if added {
            self.inner.mark_dirty(dirty::OPTIONS);
        }
    }

    /// Stops tracking an option.
    pub fn unwatch_option(&self, name: &str) {
        self.inner.watched.borrow_mut().remove(name);
        self.inner.models.borrow_mut().options.remove(name);
    }

    /// The tracked options.
    pub fn watched_options(&self) -> BTreeSet<String> {
        self.inner.watched.borrow().clone()
    }

    /// A tracked option's last value.
    pub fn option(&self, name: &str) -> Option<OptionValue> {
        self.inner.models.borrow().options.get(name).cloned()
    }

    /// HyperWM's window corner radius in logical pixels
    /// ([`ROUNDING_OPTION`]), `None` until the compositor has answered or
    /// when it does not know the option. Call [`Hyperwm::follow_rounding`]
    /// (or [`Hyperwm::watch_option`]) first: only watched options are kept.
    pub fn rounding(&self) -> Option<f64> {
        self.option(ROUNDING_OPTION)
            .and_then(|value| value.as_f64())
            .filter(|rounding| rounding.is_finite() && *rounding >= 0.0)
    }

    /// Follows the window corner radius: tracks [`ROUNDING_OPTION`] and runs
    /// `callback` at once with the value known now (`None` before the first
    /// answer, or without a compositor), then after every change of it
    /// (a `configreloaded` that changed the option included) and when the
    /// connection comes or goes. Dropping the subscription stops it.
    pub fn follow_rounding(&self, mut callback: impl FnMut(Option<f64>) + 'static) -> Subscription {
        self.watch_option(ROUNDING_OPTION);
        let mut last = self.rounding();
        callback(last);
        let weak = Rc::downgrade(&self.inner);
        self.subscribe(move |change| {
            if !matches!(change, Change::Option(name) if name == ROUNDING_OPTION)
                && !matches!(change, Change::Connection(_))
            {
                return;
            }
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let now = Hyperwm { inner }.rounding();
            if now != last {
                last = now;
                callback(now);
            }
        })
    }

    /// Re-fetches every model in one batch request.
    pub fn refresh(&self) {
        self.inner.mark_dirty(dirty::ALL);
    }

    /// Re-fetches `locked`.
    pub fn refresh_locked(&self) {
        self.inner.mark_dirty(dirty::LOCKED);
    }

    /// Runs `callback` after each change of the models.
    pub fn subscribe(&self, callback: impl FnMut(&Change) + 'static) -> Subscription {
        let id = self.inner.next_id();
        self.inner.changes.add(id, callback);
        let weak = Rc::downgrade(&self.inner);
        Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.changes.remove(id);
            }
        })
    }

    /// Runs `callback` for every event line, parsed, before the models
    /// apply it (QML's `Hyprland.rawEvent`).
    pub fn subscribe_events(&self, callback: impl FnMut(&Event) + 'static) -> Subscription {
        let id = self.inner.next_id();
        self.inner.raw_events.add(id, callback);
        let weak = Rc::downgrade(&self.inner);
        Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.raw_events.remove(id);
            }
        })
    }

    /// [`Ipc::dispatch`] on the loop's executor: `args` is HyperWM's classic
    /// `NAME ARGUMENT` (`workspace 2`); `ok` is success, the dispatcher's
    /// error text comes back as `IpcError::Command`.
    pub async fn dispatch(&self, args: &str) -> Result<(), IpcError> {
        self.ipc().dispatch(args).await
    }

    /// Fire and forget: [`Hyperwm::dispatch`] on a detached task of the
    /// loop's executor, logging a failure (`log::warn!`) with the
    /// dispatcher's error text.
    pub fn dispatch_detached(&self, args: &str) {
        let ipc = self.inner.ipc.clone();
        let args = args.to_owned();
        self.inner
            .event_loop
            .spawn_local(async move {
                if let Err(error) = ipc.dispatch(&args).await {
                    log::warn!("dispatch {args:?} failed: {error}");
                }
            })
            .detach();
    }
}

/// A shared callback; the list and the call in progress both hold it.
type Callback<T> = Rc<RefCell<dyn FnMut(&T)>>;

/// A callback list: called in subscription order; an entry may be removed
/// (by its own callback too) while the list is being called.
struct Callbacks<T> {
    entries: RefCell<Vec<(u64, Callback<T>)>>,
}

impl<T> Callbacks<T> {
    fn new() -> Callbacks<T> {
        Callbacks {
            entries: RefCell::new(Vec::new()),
        }
    }

    fn add(&self, id: u64, callback: impl FnMut(&T) + 'static) {
        self.entries
            .borrow_mut()
            .push((id, Rc::new(RefCell::new(callback))));
    }

    fn remove(&self, id: u64) {
        self.entries.borrow_mut().retain(|(entry, _)| *entry != id);
    }

    fn emit(&self, value: &T) {
        // A snapshot, so that callbacks may add and remove entries.
        let snapshot: Vec<_> = self
            .entries
            .borrow()
            .iter()
            .map(|(id, callback)| (*id, callback.clone()))
            .collect();
        for (id, callback) in snapshot {
            if !self.entries.borrow().iter().any(|(entry, _)| *entry == id) {
                continue;
            }
            match callback.try_borrow_mut() {
                Ok(mut callback) => (*callback)(value),
                Err(_) => log::warn!("a subscriber was re-entered; skipped"),
            }
        }
    }
}

/// The models, as the last fetch and the events since left them.
#[derive(Default)]
struct Models {
    monitors: Vec<Monitor>,
    focused_monitor: Option<String>,
    workspaces: Vec<Workspace>,
    clients: Vec<Client>,
    active_window: Option<Address>,
    layers: Vec<Layer>,
    devices: Devices,
    workspace_rules: Vec<WorkspaceRule>,
    locked: bool,
    submap: String,
    options: BTreeMap<String, OptionValue>,
}

/// The connected event socket.
struct EventSocket {
    stream: UnixStream,
    /// Removes the socket from the loop when dropped.
    _registration: Registration,
    /// Bytes read, the last line possibly incomplete.
    buffer: Vec<u8>,
}

/// What one batch request asks for: the model bit and the command, in the
/// order of the batch.
struct FetchPlan {
    bits: u16,
    entries: Vec<(u16, String)>,
}

impl FetchPlan {
    fn new(bits: u16, watched: &BTreeSet<String>) -> FetchPlan {
        let mut entries = Vec::new();
        let simple = [
            (dirty::MONITORS, "j/monitors"),
            (dirty::WORKSPACES, "j/workspaces"),
            (dirty::CLIENTS, "j/clients"),
            (dirty::ACTIVE_WINDOW, "j/activewindow"),
            (dirty::LAYERS, "j/layers"),
            (dirty::DEVICES, "j/devices"),
            (dirty::RULES, "j/workspacerules"),
        ];
        for (bit, command) in simple {
            if bits & bit != 0 {
                entries.push((bit, command.to_owned()));
            }
        }
        if bits & dirty::OPTIONS != 0 {
            for name in watched {
                entries.push((dirty::OPTIONS, format!("{OPTION_COMMAND} {name}")));
            }
        }
        for (bit, command) in [(dirty::LOCKED, "j/locked"), (dirty::SUBMAP, "j/submap")] {
            if bits & bit != 0 {
                entries.push((bit, command.to_owned()));
            }
        }
        FetchPlan { bits, entries }
    }
}

/// The request that fetches an option (followed by its name).
/// The option holding the windows' corner radius (logical pixels).
pub const ROUNDING_OPTION: &str = "decoration:rounding";

const OPTION_COMMAND: &str = "j/getoption";

/// The service's shared state. Every callback of the loop holds it weakly.
struct Inner {
    event_loop: EventLoop,
    ipc: Ipc,
    weak: Weak<Inner>,
    state: Cell<ConnectionState>,
    models: RefCell<Models>,
    watched: RefCell<BTreeSet<String>>,
    socket: RefCell<Option<EventSocket>>,
    /// Events that arrived before the first fetch landed.
    pending: RefCell<Vec<Event>>,
    dirty: Cell<u16>,
    reload_pending: Cell<bool>,
    fetch_in_flight: Cell<bool>,
    /// The models the request in flight asks for.
    in_flight_bits: Cell<u16>,
    idle_queued: Cell<bool>,
    fetch_task: RefCell<Option<Task<()>>>,
    fetch_failures: Cell<u32>,
    reconnect_timer: RefCell<Option<Timer>>,
    reconnect_delay: Cell<Duration>,
    retry_timer: RefCell<Option<Timer>>,
    watch: RefCell<Option<Registration>>,
    /// The instance directory's watch no longer watches it (deleted, moved).
    watch_stale: Cell<bool>,
    changes: Callbacks<Change>,
    raw_events: Callbacks<Event>,
    ids: Cell<u64>,
}

impl Inner {
    fn new(event_loop: &EventLoop, paths: SocketPaths) -> io::Result<Rc<Inner>> {
        let inner = Rc::new_cyclic(|weak| Inner {
            event_loop: event_loop.clone(),
            ipc: Ipc::new(paths),
            weak: weak.clone(),
            state: Cell::new(ConnectionState::Disconnected),
            models: RefCell::new(Models::default()),
            watched: RefCell::new(BTreeSet::new()),
            socket: RefCell::new(None),
            pending: RefCell::new(Vec::new()),
            dirty: Cell::new(0),
            reload_pending: Cell::new(false),
            fetch_in_flight: Cell::new(false),
            in_flight_bits: Cell::new(0),
            idle_queued: Cell::new(false),
            fetch_task: RefCell::new(None),
            fetch_failures: Cell::new(0),
            reconnect_timer: RefCell::new(None),
            reconnect_delay: Cell::new(RECONNECT_INITIAL),
            retry_timer: RefCell::new(None),
            watch: RefCell::new(None),
            watch_stale: Cell::new(false),
            changes: Callbacks::new(),
            raw_events: Callbacks::new(),
            ids: Cell::new(0),
        });
        let weak = inner.weak.clone();
        let reconnect = Timer::new(event_loop, move || {
            if let Some(inner) = weak.upgrade() {
                inner.on_reconnect_timer();
            }
        })?;
        *inner.reconnect_timer.borrow_mut() = Some(reconnect);
        let weak = inner.weak.clone();
        let retry = Timer::new(event_loop, move || {
            if let Some(inner) = weak.upgrade() {
                inner.on_retry_timer();
            }
        })?;
        *inner.retry_timer.borrow_mut() = Some(retry);
        Ok(inner)
    }

    /// The first connection attempt, and the watch that notices the socket
    /// coming back.
    fn start(&self) {
        self.install_watch();
        if !self.try_connect() {
            self.arm_reconnect();
        }
    }

    fn next_id(&self) -> u64 {
        let id = self.ids.get();
        self.ids.set(id + 1);
        id
    }

    fn emit(&self, changes: Vec<Change>) {
        for change in &changes {
            self.changes.emit(change);
        }
    }

    // ---- connection ----------------------------------------------------

    /// Watches the instance directory for the event socket being created:
    /// a compositor that restarts under the same signature is noticed at
    /// once, not at the next timer tick.
    fn install_watch(&self) {
        if self.watch.borrow().is_some() && !self.watch_stale.get() {
            return;
        }
        // A stale watch (the directory was deleted or moved: hypertk-core
        // keeps its registration "active") is replaced.
        let stale = self.watch.borrow_mut().take();
        drop(stale);
        self.watch_stale.set(false);
        let Some(dir) = self.ipc.paths().instance_dir() else {
            return;
        };
        let weak = self.weak.clone();
        let result = self.event_loop.watch_path(
            dir,
            WatchMask::CREATE | WatchMask::MOVED_TO | WatchMask::DELETE_SELF | WatchMask::MOVE_SELF,
            move |event: &WatchEvent| {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                if event
                    .mask
                    .intersects(WatchMask::DELETE_SELF | WatchMask::MOVE_SELF | WatchMask::IGNORED)
                {
                    inner.watch_stale.set(true);
                    return;
                }
                if event.name.as_deref() == Some(OsStr::new(EVENT_SOCKET_NAME)) {
                    inner.on_socket_created();
                }
            },
        );
        match result {
            Ok(registration) => *self.watch.borrow_mut() = Some(registration),
            Err(error) => log::debug!("cannot watch {}: {error}", dir.display()),
        }
    }

    fn on_socket_created(&self) {
        if self.state.get() != ConnectionState::Disconnected {
            return;
        }
        self.reconnect_delay.set(RECONNECT_INITIAL);
        if !self.try_connect() {
            // The socket exists but may not listen yet.
            self.arm_reconnect();
        }
    }

    /// Starts the reconnect timer with the current delay; the next attempt
    /// waits twice as long, up to [`RECONNECT_MAX`].
    fn arm_reconnect(&self) {
        let delay = self.reconnect_delay.get();
        self.reconnect_delay.set((delay * 2).min(RECONNECT_MAX));
        if let Some(timer) = self.reconnect_timer.borrow().as_ref() {
            timer.start(delay);
        }
    }

    fn on_reconnect_timer(&self) {
        if self.state.get() != ConnectionState::Disconnected {
            return;
        }
        self.install_watch();
        if !self.try_connect() {
            self.arm_reconnect();
        }
    }

    /// Connects the event socket and starts the first fetch.
    fn try_connect(&self) -> bool {
        if self.socket.borrow().is_some() {
            return true;
        }
        let stream = match open_event_socket(&self.ipc.paths().events) {
            Ok(stream) => stream,
            Err(error) => {
                log::debug!("event socket not available: {error}");
                return false;
            }
        };
        let weak = self.weak.clone();
        let registration =
            self.event_loop
                .add_fd(stream.as_fd(), Interest::READABLE, move |readiness| {
                    if let Some(inner) = weak.upgrade() {
                        inner.on_event_socket(readiness);
                    }
                });
        let registration = match registration {
            Ok(registration) => registration,
            Err(error) => {
                log::warn!("cannot watch the event socket: {error}");
                return false;
            }
        };
        *self.socket.borrow_mut() = Some(EventSocket {
            stream,
            _registration: registration,
            buffer: Vec::new(),
        });
        if let Some(timer) = self.reconnect_timer.borrow().as_ref() {
            timer.stop();
        }
        self.fetch_failures.set(0);
        self.state.set(ConnectionState::Connecting);
        // On the next iteration, so that what the caller sets up right after
        // connecting (watched options) is in the first batch.
        self.dirty.set(dirty::ALL);
        self.schedule_fetch();
        true
    }

    /// The event socket broke: keep the stale models, start reconnecting.
    fn disconnect(&self) {
        let was_connected = self.state.get() == ConnectionState::Connected;
        // The registration may be removed from inside its own callback.
        let socket = self.socket.borrow_mut().take();
        drop(socket);
        self.pending.borrow_mut().clear();
        let task = self.fetch_task.borrow_mut().take();
        drop(task);
        self.fetch_in_flight.set(false);
        self.idle_queued.set(false);
        self.dirty.set(0);
        self.reload_pending.set(false);
        if let Some(timer) = self.retry_timer.borrow().as_ref() {
            timer.stop();
        }
        self.state.set(ConnectionState::Disconnected);
        if was_connected {
            // A session that worked: start over quickly.
            self.reconnect_delay.set(RECONNECT_INITIAL);
        }
        self.arm_reconnect();
        if was_connected {
            self.emit(vec![Change::Connection(ConnectionState::Disconnected)]);
        }
    }

    // ---- the event socket ----------------------------------------------

    fn on_event_socket(&self, readiness: Readiness) {
        let mut closed =
            readiness.contains(Readiness::HANGUP) || readiness.contains(Readiness::ERROR);
        let mut lines: Vec<Vec<u8>> = Vec::new();
        {
            let mut guard = self.socket.borrow_mut();
            let Some(socket) = guard.as_mut() else {
                return;
            };
            let mut chunk = [0u8; 8192];
            loop {
                match (&socket.stream).read(&mut chunk) {
                    Ok(0) => {
                        closed = true;
                        break;
                    }
                    Ok(count) => socket.buffer.extend_from_slice(&chunk[..count]),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(error) => {
                        log::debug!("event socket: {error}");
                        closed = true;
                        break;
                    }
                }
            }
            while let Some(end) = socket.buffer.iter().position(|&byte| byte == b'\n') {
                lines.push(socket.buffer.drain(..=end).collect());
            }
        }
        for line in lines {
            // Data is cut at 1024 bytes, possibly inside a character.
            let text = String::from_utf8_lossy(&line);
            match Event::parse(&text) {
                Some(event) => self.handle_event(event),
                None => log::debug!("event line without '>>': {:?}", text.trim_end()),
            }
        }
        if closed {
            self.disconnect();
        }
    }

    fn handle_event(&self, event: Event) {
        self.raw_events.emit(&event);
        if self.state.get() == ConnectionState::Connecting {
            self.pending.borrow_mut().push(event);
        } else {
            self.apply_event(&event);
        }
    }

    /// What the event carries goes into the models directly; what it only
    /// hints at marks models for a re-fetch.
    fn apply_event(&self, event: &Event) {
        let mut changes = Vec::new();
        self.models.borrow_mut().apply(event, &mut changes);
        match event {
            Event::ActiveLayout { keyboard, layout } => changes.push(Change::ActiveLayout {
                keyboard: keyboard.clone(),
                layout: layout.clone(),
            }),
            Event::ConfigReloaded => self.reload_pending.set(true),
            _ => {}
        }
        self.emit(changes);
        let mut stale = dirty_for(event);
        // Events nothing is fetched for: a request in flight that asks for
        // that model may have been answered before the event happened.
        let in_flight = if self.fetch_in_flight.get() {
            self.in_flight_bits.get()
        } else {
            0
        };
        match event {
            Event::ActiveWindowV2 { .. } => stale |= in_flight & dirty::ACTIVE_WINDOW,
            Event::Submap { .. } => stale |= in_flight & dirty::SUBMAP,
            _ => {}
        }
        self.mark_dirty(stale);
    }

    // ---- fetching --------------------------------------------------------

    fn mark_dirty(&self, bits: u16) {
        if bits == 0 {
            return;
        }
        self.dirty.set(self.dirty.get() | bits);
        if self.state.get() == ConnectionState::Connected {
            self.schedule_fetch();
        }
    }

    /// Queues the fetch for the next loop iteration, so that a burst of
    /// events makes one request.
    fn schedule_fetch(&self) {
        if self.idle_queued.get() || self.fetch_in_flight.get() {
            return;
        }
        self.idle_queued.set(true);
        let weak = self.weak.clone();
        self.event_loop
            .add_idle(move || {
                if let Some(inner) = weak.upgrade() {
                    inner.idle_queued.set(false);
                    inner.run_fetch();
                }
            })
            .detach();
    }

    /// Starts one batch request for the marked models, unless one is in
    /// flight (it schedules the next one when it lands).
    fn run_fetch(&self) {
        if self.fetch_in_flight.get() || self.socket.borrow().is_none() {
            return;
        }
        let bits = self.dirty.replace(0);
        if bits == 0 {
            return;
        }
        let plan = FetchPlan::new(bits, &self.watched.borrow());
        if plan.entries.is_empty() {
            // Only options were marked and none is watched any more (watched
            // and unwatched before the fetch ran): an empty batch would be
            // answered "unknown request", taken for a failure and retried
            // for ever.
            return;
        }
        let reload = self.reload_pending.replace(false);
        self.fetch_in_flight.set(true);
        self.in_flight_bits.set(bits);
        let ipc = self.ipc.clone();
        let weak = self.weak.clone();
        let task = self.event_loop.spawn_local(async move {
            let commands: Vec<&str> = plan.entries.iter().map(|(_, c)| c.as_str()).collect();
            let result = ipc.batch(&commands).await;
            if let Some(inner) = weak.upgrade() {
                inner.finish_fetch(&plan, reload, result);
            }
        });
        *self.fetch_task.borrow_mut() = Some(task);
    }

    fn finish_fetch(&self, plan: &FetchPlan, reload: bool, result: io::Result<Vec<String>>) {
        self.fetch_in_flight.set(false);
        if self.socket.borrow().is_none() {
            return;
        }
        let replies = match result {
            // The compositor closed the connection without answering.
            Ok(replies) if replies.len() == 1 && replies[0].is_empty() => {
                log::warn!("fetching the models: empty reply");
                self.fetch_failed(plan, reload);
                return;
            }
            Ok(replies) if replies.len() == plan.entries.len() => replies,
            Ok(replies) => {
                log::warn!(
                    "batch reply has {} parts for {} commands",
                    replies.len(),
                    plan.entries.len()
                );
                self.fetch_failed(plan, reload);
                return;
            }
            Err(error) => {
                log::warn!("fetching the models failed: {error}");
                self.fetch_failed(plan, reload);
                return;
            }
        };
        self.fetch_failures.set(0);
        if let Some(timer) = self.retry_timer.borrow().as_ref() {
            timer.stop();
        }
        let first = self.state.get() == ConnectionState::Connecting;
        let mut changes = Vec::new();
        if first {
            self.reconnect_delay.set(RECONNECT_INITIAL);
            self.state.set(ConnectionState::Connected);
            changes.push(Change::Connection(ConnectionState::Connected));
        }
        self.apply_replies(plan, &replies, &mut changes);
        self.emit(changes);
        if first {
            let pending = std::mem::take(&mut *self.pending.borrow_mut());
            for event in pending {
                if self.state.get() != ConnectionState::Connected {
                    break;
                }
                self.apply_event(&event);
            }
        }
        if reload {
            self.emit(vec![Change::ConfigReloaded]);
        }
        if self.dirty.get() != 0 && self.state.get() == ConnectionState::Connected {
            self.schedule_fetch();
        }
    }

    fn fetch_failed(&self, plan: &FetchPlan, reload: bool) {
        self.dirty.set(self.dirty.get() | plan.bits);
        if reload {
            self.reload_pending.set(true);
        }
        if self.state.get() == ConnectionState::Connecting {
            // No answer on the request socket: start over.
            self.disconnect();
            return;
        }
        let failures = self.fetch_failures.get().saturating_add(1);
        self.fetch_failures.set(failures);
        let delay = RECONNECT_INITIAL
            .saturating_mul(1 << failures.min(5))
            .min(RECONNECT_MAX);
        if let Some(timer) = self.retry_timer.borrow().as_ref() {
            timer.start(delay);
        }
    }

    fn on_retry_timer(&self) {
        if self.state.get() == ConnectionState::Connected {
            self.schedule_fetch();
        }
    }

    /// Replaces the fetched models; each that differs adds its change.
    fn apply_replies(&self, plan: &FetchPlan, replies: &[String], changes: &mut Vec<Change>) {
        let mut models = self.models.borrow_mut();
        let watched = self.watched.borrow();
        for ((bit, command), reply) in plan.entries.iter().zip(replies) {
            match *bit {
                dirty::MONITORS => {
                    match parse_json_reply::<Vec<Monitor>>(reply) {
                        Ok(monitors) => models.set_monitors(monitors, changes),
                        Err(error) => log::warn!("{command}: {error}"),
                    };
                }
                dirty::WORKSPACES => match parse_json_reply::<Vec<Workspace>>(reply) {
                    Ok(workspaces) => {
                        if models.workspaces != workspaces {
                            models.workspaces = workspaces;
                            changes.push(Change::Workspaces);
                        }
                    }
                    Err(error) => log::warn!("{command}: {error}"),
                },
                dirty::CLIENTS => match parse_json_reply::<Vec<Client>>(reply) {
                    Ok(clients) => {
                        if models.clients != clients {
                            models.clients = clients;
                            changes.push(Change::Clients);
                        }
                    }
                    Err(error) => log::warn!("{command}: {error}"),
                },
                dirty::ACTIVE_WINDOW => match parse_active_window(reply) {
                    Ok(window) => models.set_active_window(window.map(|c| c.address), changes),
                    Err(error) => log::warn!("{command}: {error}"),
                },
                dirty::LAYERS => match parse_layers(reply) {
                    Ok(layers) => {
                        if models.layers != layers {
                            models.layers = layers;
                            changes.push(Change::Layers);
                        }
                    }
                    Err(error) => log::warn!("{command}: {error}"),
                },
                dirty::DEVICES => match parse_devices(reply) {
                    Ok(devices) => {
                        if models.devices != devices {
                            models.devices = devices;
                            changes.push(Change::Devices);
                        }
                    }
                    Err(error) => log::warn!("{command}: {error}"),
                },
                dirty::RULES => match parse_json_reply::<Vec<WorkspaceRule>>(reply) {
                    Ok(rules) => {
                        if models.workspace_rules != rules {
                            models.workspace_rules = rules;
                            changes.push(Change::WorkspaceRules);
                        }
                    }
                    Err(error) => log::warn!("{command}: {error}"),
                },
                dirty::OPTIONS => {
                    let Some(name) = command
                        .strip_prefix(OPTION_COMMAND)
                        .map(|name| name.trim_start())
                    else {
                        continue;
                    };
                    if !watched.contains(name) {
                        continue;
                    }
                    match parse_option(reply) {
                        Ok(value) => {
                            if models.options.get(name) != Some(&value) {
                                models.options.insert(name.to_owned(), value);
                                changes.push(Change::Option(name.to_owned()));
                            }
                        }
                        Err(error) => {
                            log::debug!("{command}: {error}");
                            if models.options.remove(name).is_some() {
                                changes.push(Change::Option(name.to_owned()));
                            }
                        }
                    }
                }
                dirty::LOCKED => match parse_locked(reply) {
                    Ok(locked) => {
                        if models.locked != locked {
                            models.locked = locked;
                            changes.push(Change::Locked);
                        }
                    }
                    Err(error) => log::warn!("{command}: {error}"),
                },
                dirty::SUBMAP => match parse_json_reply::<String>(reply) {
                    Ok(name) => models.set_submap(&name, changes),
                    Err(error) => log::warn!("{command}: {error}"),
                },
                _ => {}
            }
        }
    }
}

/// The models an event makes stale (the table of the contract).
fn dirty_for(event: &Event) -> u16 {
    use dirty::*;
    match event {
        Event::OpenWindow { .. }
        | Event::CloseWindow { .. }
        | Event::MoveWindow { .. }
        | Event::MoveWindowV2 { .. }
        | Event::WindowTitle { .. }
        | Event::WindowTitleV2 { .. }
        | Event::ChangeFloatingMode { .. }
        | Event::Fullscreen { .. }
        | Event::Pin { .. }
        | Event::Minimized { .. }
        | Event::ToggleGroup { .. }
        | Event::MoveIntoGroup { .. }
        | Event::MoveOutOfGroup { .. }
        | Event::Urgent { .. } => CLIENTS | WORKSPACES,
        Event::Workspace { .. }
        | Event::WorkspaceV2 { .. }
        | Event::CreateWorkspace { .. }
        | Event::CreateWorkspaceV2 { .. }
        | Event::DestroyWorkspace { .. }
        | Event::DestroyWorkspaceV2 { .. }
        | Event::MoveWorkspace { .. }
        | Event::MoveWorkspaceV2 { .. }
        | Event::RenameWorkspace { .. }
        | Event::ChangeWorkspaceId { .. }
        | Event::ActiveSpecial { .. }
        | Event::ActiveSpecialV2 { .. }
        | Event::FocusedMon { .. }
        | Event::FocusedMonV2 { .. } => WORKSPACES | MONITORS,
        Event::MonitorAdded { .. }
        | Event::MonitorAddedV2 { .. }
        | Event::MonitorRemoved { .. }
        | Event::MonitorRemovedV2 { .. } => MONITORS | WORKSPACES | LAYERS | RULES,
        Event::OpenLayer { .. } | Event::CloseLayer { .. } => LAYERS,
        Event::ActiveLayout { .. } => DEVICES,
        Event::ConfigReloaded => {
            MONITORS | WORKSPACES | CLIENTS | LAYERS | DEVICES | RULES | OPTIONS
        }
        _ => 0,
    }
}

impl Models {
    fn set_monitors(&mut self, monitors: Vec<Monitor>, changes: &mut Vec<Change>) {
        if self.monitors != monitors {
            self.monitors = monitors;
            changes.push(Change::Monitors);
        }
        let focused = self
            .monitors
            .iter()
            .find(|monitor| monitor.focused)
            .map(|monitor| monitor.name.clone());
        let focused = focused.or_else(|| {
            let current = self.focused_monitor.as_ref()?;
            self.monitors
                .iter()
                .any(|monitor| &monitor.name == current)
                .then(|| current.clone())
        });
        self.set_focused_monitor(focused, changes);
    }

    fn set_focused_monitor(&mut self, name: Option<String>, changes: &mut Vec<Change>) {
        if self.focused_monitor != name {
            self.focused_monitor = name;
            changes.push(Change::FocusedMonitor);
        }
    }

    fn set_active_window(&mut self, address: Option<Address>, changes: &mut Vec<Change>) {
        if self.active_window != address {
            self.active_window = address;
            changes.push(Change::ActiveWindow);
        }
    }

    fn set_submap(&mut self, name: &str, changes: &mut Vec<Change>) {
        let name = if name == "default" { "" } else { name };
        if self.submap != name {
            self.submap = name.to_owned();
            changes.push(Change::Submap);
        }
    }

    /// A workspace reference for an event's address and name: the fetched
    /// workspace's id and type when it is known, else what the address says.
    fn workspace_ref(&self, address: &str, name: &str) -> WorkspaceRef {
        if let Some(workspace) = self.workspaces.iter().find(|w| w.address == address) {
            return WorkspaceRef {
                address: workspace.address.clone(),
                id: workspace.id,
                kind: workspace.kind,
                name: name.to_owned(),
            };
        }
        let special = address.starts_with("special:");
        WorkspaceRef {
            address: address.to_owned(),
            id: if special { None } else { address.parse().ok() },
            kind: if special {
                WorkspaceKind::Special
            } else {
                WorkspaceKind::Normal
            },
            name: name.to_owned(),
        }
    }

    fn set_active_workspace(
        &mut self,
        monitor: &str,
        reference: WorkspaceRef,
        changes: &mut Vec<Change>,
    ) {
        if let Some(entry) = self.monitors.iter_mut().find(|m| m.name == monitor)
            && entry.active_workspace != reference
        {
            entry.active_workspace = reference;
            changes.push(Change::Monitors);
        }
    }

    /// What the event carries (the part of the contract's list that needs
    /// no request).
    fn apply(&mut self, event: &Event, changes: &mut Vec<Change>) {
        match event {
            Event::ActiveWindowV2 { address } => self.set_active_window(*address, changes),
            Event::FocusedMonV2 { monitor, workspace } => {
                let mut monitors_changed = false;
                for entry in &mut self.monitors {
                    let focused = entry.name == *monitor;
                    if entry.focused != focused {
                        entry.focused = focused;
                        monitors_changed = true;
                    }
                }
                if monitors_changed {
                    changes.push(Change::Monitors);
                }
                self.set_focused_monitor(Some(monitor.clone()), changes);
                if !workspace.is_empty() && workspace != "?" {
                    let name = self.display_name(workspace);
                    let reference = self.workspace_ref(workspace, &name);
                    self.set_active_workspace(monitor, reference, changes);
                }
            }
            Event::WorkspaceV2 { address, name } => {
                let monitor = self.focused_monitor.clone().or_else(|| {
                    let workspace = self.workspaces.iter().find(|w| w.address == *address)?;
                    Some(workspace.monitor.clone())
                });
                if let Some(monitor) = monitor {
                    let reference = self.workspace_ref(address, name);
                    self.set_active_workspace(&monitor, reference, changes);
                }
            }
            Event::ActiveSpecialV2 {
                address,
                name,
                monitor,
            } => {
                let reference = if address.is_empty() {
                    WorkspaceRef {
                        address: String::new(),
                        id: None,
                        kind: WorkspaceKind::Unknown,
                        name: String::new(),
                    }
                } else {
                    self.workspace_ref(address, name)
                };
                if let Some(entry) = self.monitors.iter_mut().find(|m| m.name == *monitor)
                    && entry.special_workspace != reference
                {
                    entry.special_workspace = reference;
                    changes.push(Change::Monitors);
                }
            }
            Event::WindowTitleV2 { address, title } => {
                if let Some(client) = self.clients.iter_mut().find(|c| c.address == *address)
                    && client.title != *title
                {
                    client.title.clone_from(title);
                    changes.push(Change::Clients);
                }
            }
            Event::ChangeFloatingMode { address, floating } => {
                if let Some(client) = self.clients.iter_mut().find(|c| c.address == *address)
                    && client.floating != *floating
                {
                    client.floating = *floating;
                    changes.push(Change::Clients);
                }
            }
            Event::Pin { address, pinned } => {
                if let Some(client) = self.clients.iter_mut().find(|c| c.address == *address)
                    && client.pinned != *pinned
                {
                    client.pinned = *pinned;
                    changes.push(Change::Clients);
                }
            }
            Event::MoveWindowV2 {
                address,
                workspace,
                name,
            } => {
                let reference = self.workspace_ref(workspace, name);
                if let Some(client) = self.clients.iter_mut().find(|c| c.address == *address)
                    && client.workspace != reference
                {
                    client.workspace = reference;
                    changes.push(Change::Clients);
                }
            }
            Event::CloseWindow { address } => {
                let before = self.clients.len();
                self.clients.retain(|c| c.address != *address);
                if self.clients.len() != before {
                    changes.push(Change::Clients);
                }
                if self.active_window == Some(*address) {
                    self.set_active_window(None, changes);
                }
            }
            Event::DestroyWorkspace { address } | Event::DestroyWorkspaceV2 { address, .. } => {
                let before = self.workspaces.len();
                self.workspaces.retain(|w| w.address != *address);
                if self.workspaces.len() != before {
                    changes.push(Change::Workspaces);
                }
            }
            Event::MonitorRemoved { name } | Event::MonitorRemovedV2 { name, .. } => {
                let before = self.monitors.len();
                self.monitors.retain(|m| m.name != *name);
                if self.monitors.len() != before {
                    changes.push(Change::Monitors);
                }
                if self.focused_monitor.as_deref() == Some(name.as_str()) {
                    self.set_focused_monitor(None, changes);
                }
            }
            Event::Submap { name } => self.set_submap(name, changes),
            _ => {}
        }
    }

    /// The display name of a workspace by address (the address itself when
    /// the workspace is unknown).
    fn display_name(&self, address: &str) -> String {
        self.workspaces
            .iter()
            .find(|w| w.address == address)
            .map_or_else(|| address.to_owned(), |w| w.name.clone())
    }
}

/// Connects to the event socket without blocking (a full backlog is an
/// error, not a wait).
fn open_event_socket(path: &Path) -> io::Result<UnixStream> {
    let fd = rustix::net::socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
        None,
    )?;
    let address = SocketAddrUnix::new(path)?;
    rustix::net::connect(&fd, &address)?;
    Ok(UnixStream::from(fd))
}
