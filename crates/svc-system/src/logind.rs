//! HyperTK, no upstream counterpart: logind or elogind over D-Bus, written
//! from the interface's documentation (`org.freedesktop.login1(5)`; elogind
//! implements the same interface). Owner: svc-system-power.
//!
//! - **Session.** [`Logind::connect`] resolves the session: the id given
//!   (`Manager.GetSession(id)`), else `Manager.GetSessionByPID(own pid)`,
//!   else the path `/org/freedesktop/login1/session/auto` (resolved through
//!   its `Id` property); none: [`Error`] from the last attempt. A
//!   [`PropertyCache`] of
//!   `org.freedesktop.login1.Session` keeps `Id`, `Name`, `User`, `Seat`,
//!   `Class`, `Type`, `State`, `Active`, `LockedHint`, `IdleHint`,
//!   `IdleSinceHintMonotonic` current ([`LogindEvent::SessionChanged`]).
//! - **Signals** (rules added before the first query): the session's `Lock`
//!   and `Unlock` ([`LogindEvent::Lock`], [`LogindEvent::Unlock`]: the
//!   shell shows or hides its lock screen), the manager's
//!   `PrepareForSleep(b)` and `PrepareForShutdown(b)`.
//! - **Power.** `Can*` (`CanPowerOff`, `CanReboot`, `CanSuspend`,
//!   `CanHibernate`, `CanHybridSleep`, `CanSuspendThenHibernate`) are asked
//!   at connect, after `PrepareForSleep(false)` and on
//!   [`Logind::refresh_can`] ([`LogindEvent::CanChanged`] when an answer
//!   differs); an action the manager lacks answers [`CanAnswer::Na`].
//!   [`Logind::power`] calls `PowerOff(interactive)` and the others.
//! - **Inhibitors.** `Manager.Inhibit(what, who, why, mode)` returns an fd;
//!   the [`Inhibitor`] holds it and closing it releases the lock (a delay
//!   lock is released after the shell prepared for sleep, e.g. locked the
//!   screen).
//! - **Session methods**: `Lock`, `Unlock` (logind then sends the signals
//!   to every listener of the session, this one too), `SetLockedHint`,
//!   `SetIdleHint`, `SetBrightness(subsystem, name, value)` (backlight and
//!   LED writes without root; the session must be active).
//! - logind going away and coming back ([`LogindEvent::Connection`]): the
//!   cache and the answers are reloaded. `Connection(false)` comes when the
//!   name loses its owner ([`Logind::session`] then keeps the last values);
//!   `Connection(true)` comes after the session's properties and the `Can*`
//!   answers were loaded again. The session's object path is not resolved
//!   again.
//! - **Order.** Every signal of logind's name arrives through one match rule
//!   (sender only; the path, interface and member are checked on arrival),
//!   so `Lock`, `Unlock`, `PrepareForSleep` and `PrepareForShutdown` reach
//!   subscribers in the order logind sent them. `PrepareForSleep(true)` is
//!   delivered before anything else happens; after `PrepareForSleep(false)`
//!   the `Can*` answers are asked again.
//! - **Inhibitors** are `Send` and own the only descriptor kept on this
//!   side: the reply message is dropped before [`Logind::inhibit`] returns.

pub(crate) mod shared;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::os::fd::OwnedFd;
use std::rc::{Rc, Weak};
use std::time::Duration;

use hypertk_core::{Subscription, Task, spawn_local};
use hypertk_dbus::zvariant::{self, OwnedObjectPath, OwnedValue, Structure, Value};
use hypertk_dbus::{Bus, Error, NameWatch, PropertyCache, SignalWatch};
use zbus::MatchRule;
use zbus::message::Type as MessageType;

use self::shared::{Callbacks, wait_loaded};

const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// The path logind resolves to the caller's own session.
const AUTO_SESSION_PATH: &str = "/org/freedesktop/login1/session/auto";
/// How long loading a session's properties may take.
const LOAD_LIMIT: Duration = Duration::from_secs(5);
const ALL_ACTIONS: [PowerAction; 6] = [
    PowerAction::PowerOff,
    PowerAction::Reboot,
    PowerAction::Suspend,
    PowerAction::Hibernate,
    PowerAction::HybridSleep,
    PowerAction::SuspendThenHibernate,
];

/// The bus name.
pub const LOGIN1_NAME: &str = "org.freedesktop.login1";
/// The manager's object path.
pub const LOGIN1_PATH: &str = "/org/freedesktop/login1";

/// A power action of the manager.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PowerAction {
    /// `PowerOff`.
    PowerOff,
    /// `Reboot`.
    Reboot,
    /// `Suspend`.
    Suspend,
    /// `Hibernate`.
    Hibernate,
    /// `HybridSleep`.
    HybridSleep,
    /// `SuspendThenHibernate`.
    SuspendThenHibernate,
}

impl PowerAction {
    /// The method name (`PowerOff`, ...).
    pub fn method(self) -> &'static str {
        match self {
            PowerAction::PowerOff => "PowerOff",
            PowerAction::Reboot => "Reboot",
            PowerAction::Suspend => "Suspend",
            PowerAction::Hibernate => "Hibernate",
            PowerAction::HybridSleep => "HybridSleep",
            PowerAction::SuspendThenHibernate => "SuspendThenHibernate",
        }
    }

    /// The method that asks whether it is possible (`CanPowerOff`, ...).
    pub fn can_method(self) -> &'static str {
        match self {
            PowerAction::PowerOff => "CanPowerOff",
            PowerAction::Reboot => "CanReboot",
            PowerAction::Suspend => "CanSuspend",
            PowerAction::Hibernate => "CanHibernate",
            PowerAction::HybridSleep => "CanHybridSleep",
            PowerAction::SuspendThenHibernate => "CanSuspendThenHibernate",
        }
    }
}

/// An answer of a `Can*` method.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum CanAnswer {
    /// `yes`.
    Yes,
    /// `no`.
    No,
    /// `challenge`: possible after authentication.
    Challenge,
    /// `na`: not supported.
    Na,
    /// Anything else, as written.
    Other(String),
}

impl CanAnswer {
    /// From the string logind answers.
    pub fn parse(text: &str) -> CanAnswer {
        match text {
            "yes" => CanAnswer::Yes,
            "no" => CanAnswer::No,
            "challenge" => CanAnswer::Challenge,
            "na" => CanAnswer::Na,
            other => CanAnswer::Other(other.to_owned()),
        }
    }

    /// Whether the action can be offered (`yes` or `challenge`).
    pub fn is_possible(&self) -> bool {
        matches!(self, CanAnswer::Yes | CanAnswer::Challenge)
    }
}

/// What an inhibitor holds back (a set; logind's colon-separated words, the
/// seven the documentation lists).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct InhibitWhat(pub u32);

impl InhibitWhat {
    /// `shutdown`.
    pub const SHUTDOWN: InhibitWhat = InhibitWhat(1);
    /// `sleep`.
    pub const SLEEP: InhibitWhat = InhibitWhat(2);
    /// `idle`.
    pub const IDLE: InhibitWhat = InhibitWhat(4);
    /// `handle-power-key`.
    pub const HANDLE_POWER_KEY: InhibitWhat = InhibitWhat(8);
    /// `handle-suspend-key`.
    pub const HANDLE_SUSPEND_KEY: InhibitWhat = InhibitWhat(16);
    /// `handle-hibernate-key`.
    pub const HANDLE_HIBERNATE_KEY: InhibitWhat = InhibitWhat(32);
    /// `handle-lid-switch`.
    pub const HANDLE_LID_SWITCH: InhibitWhat = InhibitWhat(64);

    /// The words in the order of the constants above, joined by `:`.
    pub fn to_logind(self) -> String {
        let mut words: Vec<&str> = Vec::new();
        for (flag, word) in InhibitWhat::WORDS {
            if self.contains(flag) {
                words.push(word);
            }
        }
        words.join(":")
    }

    /// From logind's colon-separated words (unknown words ignored).
    pub fn parse(text: &str) -> InhibitWhat {
        let mut what = InhibitWhat(0);
        for part in text.split(':') {
            if let Some((flag, _)) = InhibitWhat::WORDS.iter().find(|(_, word)| *word == part) {
                what = what | *flag;
            }
        }
        what
    }

    const WORDS: [(InhibitWhat, &'static str); 7] = [
        (InhibitWhat::SHUTDOWN, "shutdown"),
        (InhibitWhat::SLEEP, "sleep"),
        (InhibitWhat::IDLE, "idle"),
        (InhibitWhat::HANDLE_POWER_KEY, "handle-power-key"),
        (InhibitWhat::HANDLE_SUSPEND_KEY, "handle-suspend-key"),
        (InhibitWhat::HANDLE_HIBERNATE_KEY, "handle-hibernate-key"),
        (InhibitWhat::HANDLE_LID_SWITCH, "handle-lid-switch"),
    ];

    /// Whether every bit of `other` is set.
    pub const fn contains(self, other: InhibitWhat) -> bool {
        self.0 & other.0 == other.0
    }
}

impl std::ops::BitOr for InhibitWhat {
    type Output = InhibitWhat;
    fn bitor(self, rhs: InhibitWhat) -> InhibitWhat {
        InhibitWhat(self.0 | rhs.0)
    }
}

/// How an inhibitor holds back.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum InhibitMode {
    /// `block`.
    Block,
    /// `delay`: the operation waits until the lock is released or logind's
    /// delay timeout passes.
    Delay,
}

impl InhibitMode {
    /// The word logind takes.
    pub fn as_str(self) -> &'static str {
        match self {
            InhibitMode::Block => "block",
            InhibitMode::Delay => "delay",
        }
    }
}

/// A held inhibitor lock; dropping it (closing the fd) releases it. `Send`.
#[derive(Debug)]
pub struct Inhibitor {
    _fd: OwnedFd,
    what: InhibitWhat,
    mode: InhibitMode,
}

impl Inhibitor {
    /// What it holds back.
    pub fn what(&self) -> InhibitWhat {
        self.what
    }

    /// Its mode.
    pub fn mode(&self) -> InhibitMode {
        self.mode
    }

    /// Releases it now.
    pub fn release(self) {
        drop(self)
    }
}

/// The session's properties.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct SessionInfo {
    /// `Id`.
    pub id: String,
    /// The object path.
    pub path: String,
    /// `Name` (the user name).
    pub user_name: String,
    /// `User`'s uid.
    pub uid: u32,
    /// `Seat`'s id; `None` for a session without a seat.
    pub seat: Option<String>,
    /// `Class` (`user`, `greeter`, ...).
    pub class: String,
    /// `Type` (`wayland`, `tty`, ...).
    pub kind: String,
    /// `State` (`online`, `active`, `closing`).
    pub state: String,
    /// `Active`.
    pub active: bool,
    /// `LockedHint`.
    pub locked_hint: bool,
    /// `IdleHint`.
    pub idle_hint: bool,
    /// `IdleSinceHintMonotonic` (CLOCK_MONOTONIC), when idle.
    pub idle_since: Option<Duration>,
}

/// What [`Logind`] reports.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum LogindEvent {
    /// The session's `Lock` signal: lock the screen.
    Lock,
    /// The session's `Unlock` signal.
    Unlock,
    /// `PrepareForSleep`: true before suspending, false after resuming.
    PrepareForSleep(bool),
    /// `PrepareForShutdown`: true before powering off or rebooting.
    PrepareForShutdown(bool),
    /// Session properties changed (`Active`, `LockedHint`, `IdleHint`, ...).
    SessionChanged,
    /// A `Can*` answer changed.
    CanChanged,
    /// logind appeared (true) or went away (false).
    Connection(bool),
}

/// logind for this process's session. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct Logind {
    inner: Rc<LogindInner>,
}

struct LogindInner {
    bus: Bus,
    session_path: String,
    cache: PropertyCache,
    snapshot: RefCell<SessionInfo>,
    can: RefCell<HashMap<PowerAction, CanAnswer>>,
    connected: Cell<bool>,
    /// Bumped at every change of logind's owner; a reload that finds a newer
    /// one stops.
    epoch: Cell<u64>,
    callbacks: Rc<Callbacks<LogindEvent>>,
    tasks: RefCell<Vec<Task<()>>>,
    keep: RefCell<Keep>,
}

/// Things that only have to stay alive.
#[derive(Default)]
struct Keep {
    _signals: Option<SignalWatch>,
    _owner: Option<(NameWatch, Subscription)>,
    _session: Option<Subscription>,
}

impl fmt::Debug for Logind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Logind")
            .field("session", &self.inner.session_path)
            .field("connected", &self.inner.connected.get())
            .finish_non_exhaustive()
    }
}

/// `GetSession` or `GetSessionByPID`: the session's object path.
async fn manager_path<B>(bus: &Bus, method: &str, body: &B) -> Result<String, Error>
where
    B: serde::Serialize + zvariant::DynamicType,
{
    let reply = bus
        .call(LOGIN1_NAME, LOGIN1_PATH, MANAGER, method, body)
        .await?;
    let path: OwnedObjectPath = reply.body().deserialize()?;
    Ok(path.to_string())
}

/// The session's object path (module docs).
async fn resolve_session(bus: &Bus, session: Option<&str>) -> Result<String, Error> {
    if let Some(id) = session {
        match manager_path(bus, "GetSession", &(id,)).await {
            Ok(path) => return Ok(path),
            Err(error) => log::debug!("GetSession({id}) failed: {error}"),
        }
    }
    match manager_path(bus, "GetSessionByPID", &(std::process::id(),)).await {
        Ok(path) => return Ok(path),
        Err(error) => log::debug!("GetSessionByPID failed: {error}"),
    }
    // The caller's session through the `auto` path: its `Id` names the real
    // object.
    let by_auto = async {
        let reply = bus
            .call(
                LOGIN1_NAME,
                AUTO_SESSION_PATH,
                PROPERTIES,
                "Get",
                &(SESSION, "Id"),
            )
            .await?;
        let value: OwnedValue = reply.body().deserialize()?;
        let id = String::try_from(value)?;
        manager_path(bus, "GetSession", &(id.as_str(),)).await
    };
    by_auto.await
}

fn string_property(cache: &PropertyCache, name: &str) -> String {
    cache.get_as::<String>(name).unwrap_or_default()
}

fn bool_property(cache: &PropertyCache, name: &str) -> bool {
    cache.get_as::<bool>(name).unwrap_or(false)
}

/// The session's properties from the cache.
fn read_session(cache: &PropertyCache, path: &str) -> SessionInfo {
    let uid = cache
        .get("User")
        .and_then(|value| Structure::try_from(value).ok())
        .and_then(|user| match user.fields().first() {
            Some(Value::U32(uid)) => Some(*uid),
            _ => None,
        })
        .unwrap_or(0);
    let seat = cache
        .get("Seat")
        .and_then(|value| Structure::try_from(value).ok())
        .and_then(|seat| match seat.fields().first() {
            Some(Value::Str(id)) if !id.is_empty() => Some(id.to_string()),
            _ => None,
        });
    let idle_since = cache
        .get_as::<u64>("IdleSinceHintMonotonic")
        .filter(|micros| *micros != 0)
        .map(Duration::from_micros);
    SessionInfo {
        id: string_property(cache, "Id"),
        path: path.to_owned(),
        user_name: string_property(cache, "Name"),
        uid,
        seat,
        class: string_property(cache, "Class"),
        kind: string_property(cache, "Type"),
        state: string_property(cache, "State"),
        active: bool_property(cache, "Active"),
        locked_hint: bool_property(cache, "LockedHint"),
        idle_hint: bool_property(cache, "IdleHint"),
        idle_since,
    }
}

impl Logind {
    /// Connects on `system` and resolves the session (module docs): `session`
    /// names its id (`$XDG_SESSION_ID`, read by the caller), `None` finds
    /// this process's session.
    pub async fn connect(system: &Bus, session: Option<&str>) -> Result<Logind, Error> {
        // One stream for every signal of logind keeps them in the order they
        // arrived (separate rules would be separate streams); the rule is
        // added before the first question.
        let hook: Rc<OnceCell<(Weak<LogindInner>, String)>> = Rc::new(OnceCell::new());
        let rule = MatchRule::builder()
            .msg_type(MessageType::Signal)
            .sender(LOGIN1_NAME)?
            .build()
            .to_owned();
        let signals = {
            let hook = hook.clone();
            SignalWatch::new(system, rule, move |message| {
                if let Some((weak, session_path)) = hook.get() {
                    LogindInner::on_signal(weak, session_path, message);
                }
            })
            .await?
        };
        let owner_watch = NameWatch::new(system, LOGIN1_NAME)?;

        let session_path = resolve_session(system, session).await?;
        let cache = PropertyCache::new(system, LOGIN1_NAME, &session_path, SESSION)?;
        cache.refresh().await?;
        if !wait_loaded(&cache, LOAD_LIMIT).await {
            return Err(Error::Timeout);
        }
        let inner = Rc::new(LogindInner {
            bus: system.clone(),
            session_path: session_path.clone(),
            snapshot: RefCell::new(read_session(&cache, &session_path)),
            cache,
            can: RefCell::new(HashMap::new()),
            connected: Cell::new(true),
            epoch: Cell::new(0),
            callbacks: Callbacks::new(),
            tasks: RefCell::new(Vec::new()),
            keep: RefCell::new(Keep::default()),
        });
        let _ = hook.set((Rc::downgrade(&inner), session_path));
        // The first answers; a failure other than "unknown" leaves `Na`.
        let _ = LogindInner::ask_can(&inner, false).await;

        let weak = Rc::downgrade(&inner);
        let session_subscription = inner.cache.subscribe({
            let weak = weak.clone();
            move |_| {
                let Some(inner) = weak.upgrade() else { return };
                if !inner.cache.is_loaded() {
                    return;
                }
                *inner.snapshot.borrow_mut() = read_session(&inner.cache, &inner.session_path);
                let callbacks = inner.callbacks.clone();
                drop(inner);
                callbacks.emit(&LogindEvent::SessionChanged);
            }
        });
        let owner_subscription = owner_watch.subscribe({
            let weak = weak.clone();
            move |change| {
                let Some(inner) = weak.upgrade() else { return };
                LogindInner::on_owner_change(
                    &inner,
                    change.old_owner.is_some(),
                    change.new_owner.is_some(),
                );
            }
        });
        *inner.keep.borrow_mut() = Keep {
            _signals: Some(signals),
            _owner: Some((owner_watch, owner_subscription)),
            _session: Some(session_subscription),
        };
        Ok(Logind { inner })
    }

    /// The session's properties.
    pub fn session(&self) -> SessionInfo {
        self.inner.snapshot.borrow().clone()
    }

    /// Whether logind is on the bus.
    pub fn is_connected(&self) -> bool {
        self.inner.connected.get()
    }

    /// The last answer of the action's `Can*` method.
    pub fn can(&self, action: PowerAction) -> CanAnswer {
        self.inner
            .can
            .borrow()
            .get(&action)
            .cloned()
            .unwrap_or(CanAnswer::Na)
    }

    /// Asks every `Can*` again.
    pub async fn refresh_can(&self) -> Result<(), Error> {
        LogindInner::ask_can(&self.inner, true).await
    }

    /// Runs a power action (`interactive`: polkit may ask the user).
    pub async fn power(&self, action: PowerAction, interactive: bool) -> Result<(), Error> {
        self.inner
            .bus
            .call(
                LOGIN1_NAME,
                LOGIN1_PATH,
                MANAGER,
                action.method(),
                &(interactive,),
            )
            .await?;
        Ok(())
    }

    /// Takes an inhibitor lock.
    pub async fn inhibit(
        &self,
        what: InhibitWhat,
        who: &str,
        why: &str,
        mode: InhibitMode,
    ) -> Result<Inhibitor, Error> {
        let reply = self
            .inner
            .bus
            .call(
                LOGIN1_NAME,
                LOGIN1_PATH,
                MANAGER,
                "Inhibit",
                &(what.to_logind(), who, why, mode.as_str()),
            )
            .await?;
        // Deserializing duplicates the descriptor; the reply (which holds
        // the received one) is dropped here, so the inhibitor's is the only
        // one left on this side.
        let fd: zvariant::OwnedFd = reply.body().deserialize()?;
        drop(reply);
        Ok(Inhibitor {
            _fd: OwnedFd::from(fd),
            what,
            mode,
        })
    }

    /// `Session.Lock`.
    pub async fn lock_session(&self) -> Result<(), Error> {
        self.session_call("Lock", &()).await
    }

    /// `Session.Unlock`.
    pub async fn unlock_session(&self) -> Result<(), Error> {
        self.session_call("Unlock", &()).await
    }

    /// `Session.SetLockedHint`.
    pub async fn set_locked_hint(&self, locked: bool) -> Result<(), Error> {
        self.session_call("SetLockedHint", &(locked,)).await
    }

    /// `Session.SetIdleHint`.
    pub async fn set_idle_hint(&self, idle: bool) -> Result<(), Error> {
        self.session_call("SetIdleHint", &(idle,)).await
    }

    /// `Session.SetBrightness(subsystem, name, value)` (`backlight` or
    /// `leds`, the device's sysfs name).
    pub async fn set_brightness(
        &self,
        subsystem: &str,
        name: &str,
        value: u32,
    ) -> Result<(), Error> {
        self.session_call("SetBrightness", &(subsystem, name, value))
            .await
    }

    /// Calls `callback` for each event.
    pub fn subscribe(&self, callback: impl FnMut(&LogindEvent) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }

    async fn session_call<B>(&self, method: &str, body: &B) -> Result<(), Error>
    where
        B: serde::Serialize + zvariant::DynamicType,
    {
        self.inner
            .bus
            .call(LOGIN1_NAME, &self.inner.session_path, SESSION, method, body)
            .await?;
        Ok(())
    }
}

impl LogindInner {
    /// A signal of logind, in arrival order.
    fn on_signal(weak: &Weak<LogindInner>, session_path: &str, message: &zbus::Message) {
        let Some(inner) = weak.upgrade() else { return };
        let header = message.header();
        let (Some(interface), Some(member), Some(path)) =
            (header.interface(), header.member(), header.path())
        else {
            return;
        };
        let event = match (interface.as_str(), member.as_str()) {
            (SESSION, "Lock") if path.as_str() == session_path => LogindEvent::Lock,
            (SESSION, "Unlock") if path.as_str() == session_path => LogindEvent::Unlock,
            (MANAGER, "PrepareForSleep") if path.as_str() == LOGIN1_PATH => {
                match message.body().deserialize::<(bool,)>() {
                    Ok((start,)) => LogindEvent::PrepareForSleep(start),
                    Err(_) => return,
                }
            }
            (MANAGER, "PrepareForShutdown") if path.as_str() == LOGIN1_PATH => {
                match message.body().deserialize::<(bool,)>() {
                    Ok((start,)) => LogindEvent::PrepareForShutdown(start),
                    Err(_) => return,
                }
            }
            _ => return,
        };
        let callbacks = inner.callbacks.clone();
        // Subscribers first, before anything else happens.
        callbacks.emit(&event);
        if event == LogindEvent::PrepareForSleep(false) {
            // What is possible may differ after resuming.
            let weak = Rc::downgrade(&inner);
            LogindInner::spawn(&inner, async move {
                let Some(inner) = weak.upgrade() else { return };
                if let Err(error) = LogindInner::ask_can(&inner, true).await {
                    log::debug!("asking logind again failed: {error}");
                }
            });
        }
    }

    fn spawn(inner: &Rc<LogindInner>, future: impl Future<Output = ()> + 'static) {
        let task = spawn_local(future);
        let mut tasks = inner.tasks.borrow_mut();
        tasks.retain(|task| !task.is_finished());
        tasks.push(task);
    }

    /// Asks the six `Can*` methods; emits `CanChanged` when an answer differs
    /// (and `emit`).
    async fn ask_can(inner: &Rc<LogindInner>, emit: bool) -> Result<(), Error> {
        let mut failure = None;
        let mut changed = false;
        for action in ALL_ACTIONS {
            let answer = match inner
                .bus
                .call(LOGIN1_NAME, LOGIN1_PATH, MANAGER, action.can_method(), &())
                .await
            {
                Ok(reply) => match reply.body().deserialize::<String>() {
                    Ok(text) => CanAnswer::parse(&text),
                    Err(error) => {
                        failure.get_or_insert(Error::from(error));
                        continue;
                    }
                },
                Err(error) if error.is_unknown() => CanAnswer::Na,
                Err(error) => {
                    failure.get_or_insert(error);
                    continue;
                }
            };
            let old = inner.can.borrow_mut().insert(action, answer.clone());
            changed |= old.unwrap_or(CanAnswer::Na) != answer;
        }
        if changed && emit {
            let callbacks = inner.callbacks.clone();
            callbacks.emit(&LogindEvent::CanChanged);
        }
        failure.map_or(Ok(()), Err)
    }

    /// `NameOwnerChanged` of logind's name (the first answer arrives here
    /// too, as a change from nobody while this is already connected).
    fn on_owner_change(inner: &Rc<LogindInner>, had_owner: bool, has_owner: bool) {
        if !has_owner {
            inner.epoch.set(inner.epoch.get() + 1);
            if inner.connected.replace(false) {
                let callbacks = inner.callbacks.clone();
                callbacks.emit(&LogindEvent::Connection(false));
            }
            return;
        }
        if inner.connected.get() && !had_owner {
            return;
        }
        inner.epoch.set(inner.epoch.get() + 1);
        let epoch = inner.epoch.get();
        if inner.connected.replace(false) {
            let callbacks = inner.callbacks.clone();
            callbacks.emit(&LogindEvent::Connection(false));
        }
        let weak = Rc::downgrade(inner);
        LogindInner::spawn(inner, async move {
            let Some(inner) = weak.upgrade() else { return };
            if let Err(error) = inner.cache.refresh().await {
                log::debug!("reloading the session failed: {error}");
            }
            wait_loaded(&inner.cache, LOAD_LIMIT).await;
            let _ = LogindInner::ask_can(&inner, true).await;
            if inner.epoch.get() != epoch {
                return;
            }
            *inner.snapshot.borrow_mut() = read_session(&inner.cache, &inner.session_path);
            inner.connected.set(true);
            let callbacks = inner.callbacks.clone();
            drop(inner);
            callbacks.emit(&LogindEvent::Connection(true));
        });
    }
}
