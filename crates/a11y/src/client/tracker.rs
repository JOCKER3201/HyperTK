//! HyperTK, no upstream counterpart: the state machine of the
//! [`FocusTracker`](super::FocusTracker) (connecting, registering, focus
//! resolution, retries). Owner: atspi-focus.
//!
//! Everything runs on the loop's thread. A *generation* number identifies
//! one connection attempt; every task and callback of an attempt carries it,
//! and what arrives for an older one is dropped. No `RefCell` borrow is held
//! across an `await` or a callback.

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use atspi::proxy::bus::{BusProxy, StatusProxy};
use atspi::proxy::registry::RegistryProxy;
use futures_lite::StreamExt;
use hypertk_core::{EventLoop, Subscription, Task, Timer, sleep};
use hypertk_dbus::{Bus, NameOwnerChange, NameWatch, SignalWatch};
use zbus::MessageStream;
use zbus::proxy::CacheProperties;

use super::callbacks::Callbacks;
use super::resolve::{PidCache, read_caret, resolve};
use super::signals::{self, Origin, REGISTERED_EVENTS};
use super::{
    FocusEvent, FocusOptions, FocusTracker, FocusedObject, TrackerStatus, UnavailableReason,
};

const BUS_NAME: &str = "org.a11y.Bus";
const REGISTRY_NAME: &str = "org.a11y.atspi.Registry";

/// How long the calls that describe one object may take before the object
/// is given up (a hung application must not hold the tracker).
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(5);

/// How long connecting to the accessibility bus (the socket, the
/// authentication and `Hello`) may take: zbus bounds method calls but not
/// the handshake, and a peer that accepts the socket but never answers
/// (a stopped bus daemon) must not hold the attempt for ever.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// The state of one tracker; [`FocusTracker`] is a handle to it.
pub(super) struct Inner {
    event_loop: EventLoop,
    session: Bus,
    options: FocusOptions,
    own_pid: u32,
    this: Weak<Inner>,
    callbacks: Rc<Callbacks>,
    state: RefCell<State>,
}

struct State {
    enabled: bool,
    status: TrackerStatus,
    focus: Option<FocusedObject>,
    /// The number of the current connection attempt.
    generation: u64,
    connect_task: Option<Task<()>>,
    link: Option<Link>,
    bus_watch: Option<(NameWatch, Subscription)>,
    /// Owner changes of `org.a11y.Bus` seen since enabling.
    owner_changes: u64,
    retry: Option<Timer>,
    /// When the last focus gain arrived.
    last_focus_event: Option<Instant>,
    /// Numbers resolutions and caret refreshes.
    sequence: u64,
}

/// A live connection to the accessibility bus.
struct Link {
    bus: Bus,
    pids: PidCache,
    pending: Option<Pending>,
    caret: Option<Task<()>>,
    // Dropped in this order: the rules first, then the events are
    // deregistered.
    _watches: Vec<SignalWatch>,
    monitor: Task<()>,
    registry: (NameWatch, Subscription),
    _registration: Registration,
}

impl Link {
    /// Whether the connection closed (its monitor ended) or the registry
    /// is known to have no owner.
    fn is_gone(&self) -> bool {
        let (watch, _) = &self.registry;
        self.monitor.is_finished() || (watch.is_known() && !watch.has_owner())
    }
}

/// A focus resolution in progress.
struct Pending {
    origin: Origin,
    sequence: u64,
    _task: Task<()>,
}

/// The events registered with the registry; deregistered when dropped.
struct Registration {
    bus: Bus,
    events: Vec<&'static str>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        if self.events.is_empty() {
            return;
        }
        let bus = self.bus.clone();
        let events = std::mem::take(&mut self.events);
        // Without a loop (the thread is shutting down) nothing is sent.
        let Some(event_loop) = EventLoop::current() else {
            return;
        };
        event_loop
            .spawn_local(async move {
                let Ok(registry) = RegistryProxy::builder(bus.connection())
                    .cache_properties(CacheProperties::No)
                    .build()
                    .await
                else {
                    return;
                };
                for event in events {
                    if let Err(error) = registry.deregister_event(event).await {
                        log::debug!("DeregisterEvent({event}) failed: {error}");
                    }
                }
            })
            .detach();
    }
}

/// What a signal of the accessibility bus is.
#[derive(Clone, Copy)]
enum SignalKind {
    Focus,
    Caret,
    Deactivate,
    Owner,
}

async fn with_timeout<T>(duration: Duration, future: impl Future<Output = T>) -> Option<T> {
    futures_lite::future::or(async { Some(future.await) }, async {
        sleep(duration).await;
        None
    })
    .await
}

impl Inner {
    pub(super) fn new(event_loop: &EventLoop, session: &Bus, options: FocusOptions) -> Rc<Inner> {
        Rc::new_cyclic(|weak: &Weak<Inner>| {
            let retry = {
                let weak = weak.clone();
                Timer::new(event_loop, move || {
                    if let Some(inner) = weak.upgrade() {
                        inner.retry();
                    }
                })
                .map_err(|error| log::warn!("the focus tracker has no retry timer: {error}"))
                .ok()
            };
            Inner {
                event_loop: event_loop.clone(),
                session: session.clone(),
                options,
                own_pid: std::process::id(),
                this: weak.clone(),
                callbacks: Callbacks::new(),
                state: RefCell::new(State {
                    enabled: false,
                    status: TrackerStatus::Disabled,
                    focus: None,
                    generation: 0,
                    connect_task: None,
                    link: None,
                    bus_watch: None,
                    owner_changes: 0,
                    retry,
                    last_focus_event: None,
                    sequence: 0,
                }),
            }
        })
    }

    pub(super) fn options(&self) -> FocusOptions {
        self.options
    }

    pub(super) fn is_enabled(&self) -> bool {
        self.state.borrow().enabled
    }

    pub(super) fn status(&self) -> TrackerStatus {
        self.state.borrow().status.clone()
    }

    pub(super) fn focus(&self) -> Option<FocusedObject> {
        self.state.borrow().focus.clone()
    }

    pub(super) fn subscribe(&self, callback: impl FnMut(&FocusEvent) + 'static) -> Subscription {
        self.callbacks.subscribe(callback)
    }

    fn emit(&self, event: FocusEvent) {
        self.callbacks.emit(&event);
    }

    /// Hands `value` to the next loop iteration to drop: it may own the task
    /// or callback that is running right now.
    fn discard<T: 'static>(&self, value: T) {
        self.event_loop.add_idle(move || drop(value)).detach();
    }

    fn set_status(&self, status: TrackerStatus) {
        {
            let mut state = self.state.borrow_mut();
            if state.status == status {
                return;
            }
            state.status = status.clone();
        }
        self.emit(FocusEvent::Status(status));
    }

    // -- enabling ---------------------------------------------------------

    pub(super) fn set_enabled(self: &Rc<Self>, enabled: bool) {
        if enabled {
            self.enable();
        } else {
            self.disable();
        }
    }

    fn enable(self: &Rc<Self>) {
        {
            let mut state = self.state.borrow_mut();
            if state.enabled {
                return;
            }
            state.enabled = true;
            state.owner_changes = 0;
            state.last_focus_event = None;
        }
        self.set_status(TrackerStatus::Connecting);
        if !self.is_enabled() {
            return;
        }
        let watch = match NameWatch::new(&self.session, BUS_NAME) {
            Ok(watch) => {
                let weak = self.this.clone();
                let subscription = watch.subscribe(move |change| {
                    if let Some(inner) = weak.upgrade() {
                        inner.bus_owner_changed(change);
                    }
                });
                Some((watch, subscription))
            }
            Err(error) => {
                log::warn!("watching {BUS_NAME} failed: {error}");
                None
            }
        };
        self.state.borrow_mut().bus_watch = watch;
        self.start_connect();
    }

    fn disable(self: &Rc<Self>) {
        let (link, task, watch, had_focus) = {
            let mut state = self.state.borrow_mut();
            if !state.enabled {
                return;
            }
            state.enabled = false;
            state.generation += 1;
            if let Some(timer) = &state.retry {
                timer.stop();
            }
            (
                state.link.take(),
                state.connect_task.take(),
                state.bus_watch.take(),
                state.focus.take().is_some(),
            )
        };
        self.discard((link, task, watch));
        if had_focus {
            self.emit(FocusEvent::FocusLost);
        }
        self.set_status(TrackerStatus::Disabled);
    }

    // -- connecting -------------------------------------------------------

    /// Starts a new connection attempt, dropping the old connection.
    fn start_connect(self: &Rc<Self>) {
        let (generation, link, task, had_focus) = {
            let mut state = self.state.borrow_mut();
            if !state.enabled {
                return;
            }
            state.generation += 1;
            (
                state.generation,
                state.link.take(),
                state.connect_task.take(),
                state.focus.take().is_some(),
            )
        };
        self.discard((link, task));
        if had_focus {
            self.emit(FocusEvent::FocusLost);
        }
        let task = self
            .event_loop
            .spawn_local(connect_task(self.this.clone(), generation));
        let mut state = self.state.borrow_mut();
        if state.generation == generation && state.enabled {
            state.connect_task = Some(task);
        }
    }

    fn retry(self: &Rc<Self>) {
        let wanted = {
            let state = self.state.borrow();
            state.enabled && matches!(state.status, TrackerStatus::Unavailable(_))
        };
        if wanted {
            self.start_connect();
        }
    }

    /// Starts or stops the retry timer: it runs only while the tracker is
    /// enabled and unavailable although `org.a11y.Bus` has an owner.
    fn update_retry_timer(&self) {
        let state = self.state.borrow();
        let Some(timer) = &state.retry else { return };
        let owned = state
            .bus_watch
            .as_ref()
            .is_some_and(|(watch, _)| watch.has_owner());
        let wanted =
            state.enabled && matches!(state.status, TrackerStatus::Unavailable(_)) && owned;
        if wanted {
            if !timer.is_active() {
                timer.start(FocusTracker::RETRY_INTERVAL);
            }
        } else {
            timer.stop();
        }
    }

    fn bus_owner_changed(self: &Rc<Self>, change: &NameOwnerChange) {
        let reconnect = {
            let mut state = self.state.borrow_mut();
            state.owner_changes += 1;
            change.new_owner.is_some()
                && state.enabled
                && matches!(state.status, TrackerStatus::Unavailable(_))
        };
        if reconnect {
            self.start_connect();
        } else {
            self.update_retry_timer();
        }
    }

    /// The attempt `generation` failed. Returns true when it should be made
    /// again at once: it found no accessibility bus, but `org.a11y.Bus`
    /// changed owner since it began.
    fn attempt_failed(
        self: &Rc<Self>,
        generation: u64,
        seen: u64,
        reason: UnavailableReason,
    ) -> bool {
        {
            let state = self.state.borrow();
            if state.generation != generation || !state.enabled {
                return false;
            }
            if reason == UnavailableReason::NoBus
                && state.owner_changes != seen
                && state
                    .bus_watch
                    .as_ref()
                    .is_some_and(|(watch, _)| watch.has_owner())
            {
                return true;
            }
        }
        let task = self.state.borrow_mut().connect_task.take();
        if let Some(task) = task {
            task.detach();
        }
        self.set_status(TrackerStatus::Unavailable(reason));
        self.update_retry_timer();
        false
    }

    fn attempt_succeeded(self: &Rc<Self>, generation: u64, link: Link) {
        {
            let mut state = self.state.borrow_mut();
            if state.generation != generation || !state.enabled {
                drop(state);
                // Dropping the link deregisters the events.
                self.discard(link);
                return;
            }
            if let Some(task) = state.connect_task.take() {
                task.detach();
            }
            // The connection closed or the registry left while the events
            // were being registered: `lost` found no link then, and nothing
            // would notice afterwards (the monitor has ended, the registry's
            // watch has reported its change already).
            if link.is_gone() {
                state.generation += 1;
                drop(state);
                self.discard(link);
                self.set_status(TrackerStatus::Unavailable(UnavailableReason::Lost));
                self.update_retry_timer();
                return;
            }
            state.link = Some(link);
            state.last_focus_event = None;
        }
        self.set_status(TrackerStatus::Available);
        self.update_retry_timer();
    }

    /// The connection of `generation` is gone (the bus closed or the
    /// registry left).
    fn lost(self: &Rc<Self>, generation: u64) {
        let (link, had_focus) = {
            let mut state = self.state.borrow_mut();
            if state.generation != generation || !state.enabled || state.link.is_none() {
                return;
            }
            state.generation += 1;
            (state.link.take(), state.focus.take().is_some())
        };
        self.discard(link);
        if had_focus {
            self.emit(FocusEvent::FocusLost);
        }
        self.set_status(TrackerStatus::Unavailable(UnavailableReason::Lost));
        self.update_retry_timer();
    }

    // -- signals ----------------------------------------------------------

    fn on_signal(self: &Rc<Self>, generation: u64, kind: SignalKind, message: &zbus::Message) {
        if self.state.borrow().generation != generation {
            return;
        }
        match kind {
            SignalKind::Owner => {
                if let Some((name, _old, new)) = signals::owner_change(message)
                    && new.is_empty()
                    && name.starts_with(':')
                {
                    self.sender_gone(&name);
                }
            }
            SignalKind::Focus => {
                let (Some(origin), Some((kind, gained, _))) =
                    (signals::origin(message), signals::event_details(message))
                else {
                    log::debug!("an unreadable focus event was dropped");
                    return;
                };
                if kind != "focused" {
                    return;
                }
                // The QML runtime's `onStateChanged`: every focus event, a
                // loss as well as a gain, starts the quiet time in which a
                // caret move cannot stand in for one.
                self.state.borrow_mut().last_focus_event = Some(Instant::now());
                if gained != 0 {
                    self.begin_resolve(generation, origin, false);
                } else {
                    self.object_lost(&origin);
                }
            }
            SignalKind::Caret => {
                if let Some(origin) = signals::origin(message) {
                    self.caret_moved(generation, origin);
                }
            }
            SignalKind::Deactivate => {
                if let Some(origin) = signals::origin(message) {
                    self.sender_deactivated(&origin.sender);
                }
            }
        }
    }

    /// Clears the focus when it is an object of `sender` (and `path`, when
    /// given; any when `None`), and cancels the caret refresh and a
    /// resolution in progress for the same objects.
    fn clear_focus(&self, sender: Option<&str>, path: Option<&str>) {
        let selects = |object_sender: &str, object_path: &str| {
            sender.is_none_or(|sender| object_sender == sender)
                && path.is_none_or(|path| object_path == path)
        };
        let (cleared, caret, pending) =
            {
                let mut state = self.state.borrow_mut();
                let cleared = if state
                    .focus
                    .as_ref()
                    .is_some_and(|focus| selects(&focus.sender, &focus.path))
                {
                    state.focus = None;
                    true
                } else {
                    false
                };
                let mut caret = None;
                let mut pending = None;
                if let Some(link) = state.link.as_mut() {
                    if cleared {
                        caret = link.caret.take();
                    }
                    if link.pending.as_ref().is_some_and(|pending| {
                        selects(&pending.origin.sender, &pending.origin.path)
                    }) {
                        pending = link.pending.take();
                    }
                }
                (cleared, caret, pending)
            };
        self.discard((caret, pending));
        if cleared {
            self.emit(FocusEvent::FocusLost);
        }
    }

    /// `StateChanged("focused", 0)`.
    fn object_lost(&self, origin: &Origin) {
        self.clear_focus(Some(&origin.sender), Some(&origin.path));
    }

    /// `Window.Deactivate` from `sender`.
    fn sender_deactivated(&self, sender: &str) {
        self.clear_focus(Some(sender), None);
    }

    /// `sender` left the accessibility bus.
    fn sender_gone(&self, sender: &str) {
        if let Some(link) = self.state.borrow().link.as_ref() {
            link.pids.borrow_mut().remove(sender);
        }
        self.clear_focus(Some(sender), None);
    }

    /// Resolves `origin` in a task; the newest resolution wins.
    fn begin_resolve(self: &Rc<Self>, generation: u64, origin: Origin, require_focused: bool) {
        let (bus, pids, sequence) = {
            let mut state = self.state.borrow_mut();
            state.sequence += 1;
            let sequence = state.sequence;
            let Some(link) = state.link.as_ref() else {
                return;
            };
            (link.bus.clone(), link.pids.clone(), sequence)
        };
        let weak = self.this.clone();
        let target = origin.clone();
        let task = self.event_loop.spawn_local(async move {
            let result = with_timeout(
                RESOLVE_TIMEOUT,
                resolve(&bus, &pids, &target.sender, &target.path, require_focused),
            )
            .await;
            let result = match result {
                Some(result) => result.map_err(|error| error.to_string()),
                None => Err("the application did not answer".to_owned()),
            };
            if let Some(inner) = weak.upgrade() {
                inner.resolved(generation, sequence, result);
            }
        });
        let replaced = {
            let mut guard = self.state.borrow_mut();
            let state = &mut *guard;
            match state.link.as_mut() {
                Some(link) if state.generation == generation => link.pending.replace(Pending {
                    origin,
                    sequence,
                    _task: task,
                }),
                _ => None,
            }
        };
        self.discard(replaced);
    }

    fn resolved(
        self: &Rc<Self>,
        generation: u64,
        sequence: u64,
        result: Result<Option<FocusedObject>, String>,
    ) {
        let pending = {
            let mut state = self.state.borrow_mut();
            if state.generation != generation || !state.enabled {
                return;
            }
            let Some(link) = state.link.as_mut() else {
                return;
            };
            match link.pending.take() {
                Some(pending) if pending.sequence == sequence => pending,
                other => {
                    link.pending = other;
                    return;
                }
            }
        };
        // This task is the one that is running: let it finish.
        pending._task.detach();
        match result {
            Ok(Some(object)) => {
                if self.options.ignore_own_process && object.pid == self.own_pid {
                    log::debug!("a focus event of this process was ignored");
                    return;
                }
                // The QML runtime's `applyFocus`: the object is always taken,
                // but only a different sender, path, role or editability is
                // a focus change (a repeated announcement of the same field
                // must not raise the keyboard the user dismissed).
                let changed = {
                    let mut state = self.state.borrow_mut();
                    let changed = state.focus.as_ref().is_none_or(|previous| {
                        previous.sender != object.sender
                            || previous.path != object.path
                            || previous.role != object.role
                            || previous.editable != object.editable
                    });
                    state.focus = Some(object);
                    changed
                };
                if changed {
                    self.emit(FocusEvent::FocusChanged);
                }
            }
            Ok(None) => {}
            Err(error) => {
                log::debug!("a focused object could not be read: {error}");
                self.clear_focus(None, None);
            }
        }
    }

    fn caret_moved(self: &Rc<Self>, generation: u64, origin: Origin) {
        enum Action {
            Refresh,
            StandIn,
            Nothing,
        }
        let action = {
            let state = self.state.borrow();
            match &state.focus {
                Some(focus) if focus.sender == origin.sender && focus.path == origin.path => {
                    Action::Refresh
                }
                Some(_) => Action::Nothing,
                None => {
                    let quiet = state
                        .last_focus_event
                        .is_none_or(|at| at.elapsed() >= FocusTracker::CARET_FOCUS_QUIET);
                    let busy = state
                        .link
                        .as_ref()
                        .is_none_or(|link| link.pending.is_some());
                    if quiet && !busy {
                        Action::StandIn
                    } else {
                        Action::Nothing
                    }
                }
            }
        };
        match action {
            Action::Refresh => self.begin_caret_refresh(generation, origin),
            Action::StandIn => self.begin_resolve(generation, origin, true),
            Action::Nothing => {}
        }
    }

    fn begin_caret_refresh(self: &Rc<Self>, generation: u64, origin: Origin) {
        let (bus, sequence) = {
            let mut state = self.state.borrow_mut();
            state.sequence += 1;
            let sequence = state.sequence;
            let Some(link) = state.link.as_ref() else {
                return;
            };
            (link.bus.clone(), sequence)
        };
        let weak = self.this.clone();
        let target = origin;
        let task = self.event_loop.spawn_local(async move {
            let caret = with_timeout(
                RESOLVE_TIMEOUT,
                read_caret(&bus, &target.sender, &target.path),
            )
            .await;
            if let Some(inner) = weak.upgrade() {
                inner.caret_read(generation, sequence, &target, caret.flatten());
            }
        });
        let replaced = {
            let mut guard = self.state.borrow_mut();
            let state = &mut *guard;
            match state.link.as_mut() {
                Some(link) if state.generation == generation => link.caret.replace(task),
                _ => None,
            }
        };
        self.discard(replaced);
    }

    fn caret_read(
        &self,
        generation: u64,
        sequence: u64,
        origin: &Origin,
        caret: Option<super::Caret>,
    ) {
        {
            let mut state = self.state.borrow_mut();
            if state.generation != generation || state.sequence != sequence {
                return;
            }
            match state.focus.as_mut() {
                Some(focus) if focus.sender == origin.sender && focus.path == origin.path => {
                    focus.caret = caret;
                }
                _ => return,
            }
        }
        self.emit(FocusEvent::CaretMoved);
    }
}

// -- the connection attempt -------------------------------------------------

/// Tries to connect for `generation`, again at once while `org.a11y.Bus`
/// changed owner during a failed try.
async fn connect_task(weak: Weak<Inner>, generation: u64) {
    loop {
        let Some(inner) = weak.upgrade() else { return };
        let session = inner.session.clone();
        let options = inner.options;
        let seen = inner.state.borrow().owner_changes;
        drop(inner);
        let result = connect_once(&weak, generation, &session, options).await;
        let Some(inner) = weak.upgrade() else { return };
        match result {
            Ok(link) => {
                inner.attempt_succeeded(generation, link);
                return;
            }
            Err(reason) => {
                if !inner.attempt_failed(generation, seen, reason) {
                    return;
                }
            }
        }
    }
}

/// Sets `IsEnabled` to true when it is false.
async fn turn_on_accessibility(session: &Bus) -> Result<(), zbus::Error> {
    let status = StatusProxy::builder(session.connection())
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    if !status.is_enabled().await? {
        status.set_is_enabled(true).await?;
    }
    Ok(())
}

async fn accessibility_address(session: &Bus) -> Result<String, zbus::Error> {
    let proxy = BusProxy::builder(session.connection())
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    proxy.get_address().await
}

async fn connect_once(
    weak: &Weak<Inner>,
    generation: u64,
    session: &Bus,
    options: FocusOptions,
) -> Result<Link, UnavailableReason> {
    if options.turn_on_accessibility
        && let Err(error) = turn_on_accessibility(session).await
    {
        log::debug!("turning accessibility on failed: {error}");
    }
    let address = accessibility_address(session).await.map_err(|error| {
        log::debug!("no accessibility bus: {error}");
        UnavailableReason::NoBus
    })?;
    let bus = match with_timeout(CONNECT_TIMEOUT, Bus::connect_address(&address)).await {
        Some(Ok(bus)) => bus,
        Some(Err(error)) => {
            log::debug!("the accessibility bus is unreachable: {error}");
            return Err(UnavailableReason::NoBus);
        }
        None => {
            log::debug!("the accessibility bus did not answer the connection");
            return Err(UnavailableReason::NoBus);
        }
    };
    let refused = |error: hypertk_dbus::Error| UnavailableReason::Refused(error.to_string());

    // Watch the connection itself, so that its closing is noticed.
    let mut messages = MessageStream::from(bus.connection());
    let monitor = {
        let weak = weak.clone();
        hypertk_core::spawn_local(async move {
            while let Some(message) = messages.next().await {
                if message.is_err() {
                    break;
                }
            }
            if let Some(inner) = weak.upgrade() {
                inner.lost(generation);
            }
        })
    };

    let rules = [
        (SignalKind::Focus, signals::focus_rule().map_err(refused)?),
        (SignalKind::Caret, signals::caret_rule().map_err(refused)?),
        (
            SignalKind::Deactivate,
            signals::deactivate_rule().map_err(refused)?,
        ),
        (SignalKind::Owner, signals::owner_rule().map_err(refused)?),
    ];
    let mut watches = Vec::new();
    for (kind, rule) in rules {
        let weak = weak.clone();
        let watch = SignalWatch::new(&bus, rule, move |message| {
            if let Some(inner) = weak.upgrade() {
                inner.on_signal(generation, kind, message);
            }
        })
        .await
        .map_err(refused)?;
        watches.push(watch);
    }

    let registry_watch = NameWatch::new(&bus, REGISTRY_NAME).map_err(refused)?;
    let registry_subscription = {
        let weak = weak.clone();
        registry_watch.subscribe(move |change| {
            if change.new_owner.is_none()
                && let Some(inner) = weak.upgrade()
            {
                inner.lost(generation);
            }
        })
    };

    // The events are registered last: the rules are in place before an
    // application is told to send.
    let mut registration = Registration {
        bus: bus.clone(),
        events: Vec::new(),
    };
    let registry = RegistryProxy::builder(bus.connection())
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(|error| UnavailableReason::Refused(error.to_string()))?;
    let mut first_error = None;
    for event in REGISTERED_EVENTS {
        match registry.register_event(event).await {
            Ok(()) => registration.events.push(event),
            Err(error) => {
                log::warn!("RegisterEvent({event}) failed: {error}");
                first_error.get_or_insert_with(|| error.to_string());
            }
        }
    }
    if registration.events.is_empty() {
        return Err(UnavailableReason::Refused(
            first_error.unwrap_or_else(|| "no events".to_owned()),
        ));
    }
    Ok(Link {
        bus,
        pids: Rc::new(RefCell::new(HashMap::new())),
        pending: None,
        caret: None,
        _watches: watches,
        monitor,
        registry: (registry_watch, registry_subscription),
        _registration: registration,
    })
}

// -- the status property ------------------------------------------------------

pub(super) async fn read_enabled(session: &Bus) -> Result<bool, hypertk_dbus::Error> {
    let status = StatusProxy::builder(session.connection())
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    Ok(status.is_enabled().await?)
}

pub(super) async fn write_enabled(session: &Bus, enabled: bool) -> Result<(), hypertk_dbus::Error> {
    let status = StatusProxy::builder(session.connection())
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    Ok(status.set_is_enabled(enabled).await?)
}
