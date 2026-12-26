//! HyperTK, no upstream counterpart: bus names, written from the D-Bus
//! Specification ("Message Bus Messages": `GetNameOwner`, `ListNames`,
//! `RequestName`, `ReleaseName`, `NameOwnerChanged`, `NameAcquired`,
//! `NameLost`).
//!
//! Consistency: a watch subscribes to the signals first, then asks the bus
//! (`GetNameOwner`, `ListNames`); signals that arrived before the answer
//! (by their receive position on the connection) describe an older state
//! and are skipped. zbus itself drops signals of these rules that the bus
//! driver did not send: it parses `org.freedesktop.DBus` as a unique name,
//! whose sender it compares (`crate::inbox`).
//!
//! While a watch waits for those answers it keeps reading its signal stream
//! into a buffer of its own: zbus queues at most 64 messages for a stream
//! and then stops reading the connection, so a stream left alone during the
//! calls would hold back their replies as well once more than 64 owner
//! changes arrived (a stalled connection). The buffered signals are applied
//! after the answers, by the same rules.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::rc::{Rc, Weak};

use futures_lite::StreamExt;
use hypertk_core::{EventLoop, Subscription, Task, spawn_local};
use zbus::message::Type as MessageType;
use zbus::{MatchRule, MessageStream};

use crate::bus::{Bus, position, reply_position};
use crate::callbacks::Callbacks;
use crate::error::Error;

const DBUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";

/// A change of a name's owner (`NameOwnerChanged`, or the first answer of
/// the bus when the name has an owner).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameOwnerChange {
    /// The name.
    pub name: String,
    /// The unique name that owned it; `None`: nobody.
    pub old_owner: Option<String>,
    /// The unique name that owns it now; `None`: nobody.
    pub new_owner: Option<String>,
}

fn owner_from(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

/// The `NameOwnerChanged` rule for one name (`arg0`) or one namespace
/// (`arg0namespace`).
fn owner_changed_rule(
    arg0: Option<&str>,
    namespace: Option<&str>,
) -> Result<MatchRule<'static>, Error> {
    let mut builder = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .sender(DBUS_NAME)?
        .path(DBUS_PATH)?
        .interface(DBUS_NAME)?
        .member("NameOwnerChanged")?;
    if let Some(name) = arg0 {
        builder = builder.arg(0, name.to_owned())?;
    }
    if let Some(namespace) = namespace {
        builder = builder.arg0ns(namespace.to_owned())?;
    }
    Ok(builder.build().to_owned())
}

/// `GetNameOwner(name)`: the owner and the reply's receive position.
async fn get_name_owner(bus: &Bus, name: &str) -> (Option<String>, zbus::message::Sequence) {
    let reply = bus
        .connection()
        .call_method(
            Some(DBUS_NAME),
            DBUS_PATH,
            Some(DBUS_NAME),
            "GetNameOwner",
            &(name,),
        )
        .await;
    let guard = reply_position(&reply).unwrap_or_default();
    let owner = match reply {
        Ok(message) => message
            .body()
            .deserialize::<String>()
            .ok()
            .and_then(owner_from),
        Err(_) => None,
    };
    (owner, guard)
}

/// Runs `startup` while reading `stream` into a buffer, so that the
/// stream's queue never fills while `startup` waits for replies (module
/// docs); returns `startup`'s output and what was read meanwhile.
async fn reading_meanwhile<T>(
    stream: &mut MessageStream,
    startup: impl std::future::Future<Output = T>,
) -> (T, Vec<zbus::Result<zbus::Message>>) {
    let mut buffered = Vec::new();
    let output = {
        let pump = async {
            while let Some(message) = stream.next().await {
                buffered.push(message);
            }
            std::future::pending::<T>().await
        };
        futures_lite::future::or(startup, pump).await
    };
    (output, buffered)
}

fn parse_owner_changed(message: &zbus::Message) -> Option<NameOwnerChange> {
    let (name, old, new): (String, String, String) = message.body().deserialize().ok()?;
    Some(NameOwnerChange {
        name,
        old_owner: owner_from(old),
        new_owner: owner_from(new),
    })
}

// ---------------------------------------------------------------------------

/// The owner of one bus name, kept current. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct NameWatch {
    inner: Rc<NameWatchInner>,
}

struct NameWatchInner {
    name: String,
    owner: RefCell<Option<String>>,
    known: Cell<bool>,
    callbacks: Rc<Callbacks<NameOwnerChange>>,
    task: RefCell<Option<Task<()>>>,
}

impl fmt::Debug for NameWatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NameWatch")
            .field("name", &self.inner.name)
            .field("owner", &self.inner.owner.borrow())
            .field("known", &self.inner.known.get())
            .finish()
    }
}

impl NameWatch {
    /// Watches `name` (well-known or unique). The first answer arrives on
    /// the loop's executor; until then [`is_known`](NameWatch::is_known) is
    /// false and the owner `None`.
    pub fn new(bus: &Bus, name: &str) -> Result<NameWatch, Error> {
        zbus::names::BusName::try_from(name)?;
        let rule = owner_changed_rule(Some(name), None)?;
        let inner = Rc::new(NameWatchInner {
            name: name.to_owned(),
            owner: RefCell::new(None),
            known: Cell::new(false),
            callbacks: Callbacks::new(),
            task: RefCell::new(None),
        });
        let weak = Rc::downgrade(&inner);
        let bus = bus.clone();
        let task = spawn_local(async move {
            let mut stream = match MessageStream::for_match_rule(rule, bus.connection(), None).await
            {
                Ok(stream) => stream,
                Err(error) => {
                    log::warn!("watching a D-Bus name failed: {error}");
                    return;
                }
            };
            let Some(name) = weak.upgrade().map(|inner| inner.name.clone()) else {
                return;
            };
            let ((owner, guard), buffered) =
                reading_meanwhile(&mut stream, get_name_owner(&bus, &name)).await;
            NameWatchInner::apply(&weak, owner, true);
            let handle = |message: zbus::Result<zbus::Message>| {
                let Ok(message) = message else { return };
                if position(&message) <= guard {
                    return;
                }
                if let Some(change) = parse_owner_changed(&message) {
                    NameWatchInner::apply(&weak, change.new_owner, false);
                }
            };
            buffered.into_iter().for_each(handle);
            while let Some(message) = stream.next().await {
                handle(message);
            }
        });
        *inner.task.borrow_mut() = Some(task);
        Ok(NameWatch { inner })
    }

    /// The watched name.
    pub fn name(&self) -> &str {
        &self.inner.name
    }

    /// The owner's unique name; `None` without an owner or before the first
    /// answer.
    pub fn owner(&self) -> Option<String> {
        self.inner.owner.borrow().clone()
    }

    /// Whether the name has an owner.
    pub fn has_owner(&self) -> bool {
        self.inner.owner.borrow().is_some()
    }

    /// Whether the bus answered the first `GetNameOwner` (it turns true
    /// silently when nobody owns the name; with an owner a change from
    /// `None` is emitted).
    pub fn is_known(&self) -> bool {
        self.inner.known.get()
    }

    /// Calls `callback` after each change of the owner.
    pub fn subscribe(&self, callback: impl FnMut(&NameOwnerChange) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }
}

impl NameWatchInner {
    fn apply(weak: &Weak<NameWatchInner>, owner: Option<String>, first: bool) {
        let Some(inner) = weak.upgrade() else { return };
        if first {
            inner.known.set(true);
        }
        let old = inner.owner.borrow().clone();
        if old == owner {
            return;
        }
        *inner.owner.borrow_mut() = owner.clone();
        let change = NameOwnerChange {
            name: inner.name.clone(),
            old_owner: old,
            new_owner: owner,
        };
        let callbacks = inner.callbacks.clone();
        drop(inner);
        callbacks.emit(&change);
    }
}

// ---------------------------------------------------------------------------

/// Every name under a namespace (`org.mpris.MediaPlayer2` covers the name
/// itself and `org.mpris.MediaPlayer2.*`) with its owner, kept current.
/// Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct NamespaceWatch {
    inner: Rc<NamespaceInner>,
}

struct NamespaceInner {
    namespace: String,
    /// Names with owners, in the order they appeared.
    names: RefCell<Vec<(String, String)>>,
    known: Cell<bool>,
    callbacks: Rc<Callbacks<NameOwnerChange>>,
    task: RefCell<Option<Task<()>>>,
}

impl fmt::Debug for NamespaceWatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NamespaceWatch")
            .field("namespace", &self.inner.namespace)
            .field("names", &self.inner.names.borrow())
            .finish()
    }
}

/// Whether `name` is `namespace` or below it (`arg0namespace`'s rule).
fn in_namespace(name: &str, namespace: &str) -> bool {
    name == namespace
        || name
            .strip_prefix(namespace)
            .is_some_and(|rest| rest.starts_with('.'))
}

impl NamespaceWatch {
    /// Watches the names under `namespace` (a well-known name).
    pub fn new(bus: &Bus, namespace: &str) -> Result<NamespaceWatch, Error> {
        zbus::names::WellKnownName::try_from(namespace)?;
        let rule = owner_changed_rule(None, Some(namespace))?;
        let inner = Rc::new(NamespaceInner {
            namespace: namespace.to_owned(),
            names: RefCell::new(Vec::new()),
            known: Cell::new(false),
            callbacks: Callbacks::new(),
            task: RefCell::new(None),
        });
        let weak = Rc::downgrade(&inner);
        let bus = bus.clone();
        let namespace = namespace.to_owned();
        let task = spawn_local(async move {
            let mut stream = match MessageStream::for_match_rule(rule, bus.connection(), None).await
            {
                Ok(stream) => stream,
                Err(error) => {
                    log::warn!("watching a D-Bus namespace failed: {error}");
                    return;
                }
            };
            // ListNames, then the owner of each name of the namespace (each
            // applied as it comes), reading the signals meanwhile.
            let startup = async {
                let listed = bus
                    .connection()
                    .call_method(
                        Some(DBUS_NAME),
                        DBUS_PATH,
                        Some(DBUS_NAME),
                        "ListNames",
                        &(),
                    )
                    .await;
                let list_guard = reply_position(&listed).unwrap_or_default();
                let names: Vec<String> = match listed {
                    Ok(message) => message.body().deserialize().unwrap_or_default(),
                    Err(error) => {
                        log::warn!("ListNames failed: {error}");
                        Vec::new()
                    }
                };
                let mut guards: HashMap<String, zbus::message::Sequence> = HashMap::new();
                for name in names
                    .into_iter()
                    .filter(|name| in_namespace(name, &namespace))
                {
                    let (owner, guard) = get_name_owner(&bus, &name).await;
                    guards.insert(name.clone(), guard);
                    NamespaceInner::apply(&weak, &name, owner);
                }
                (list_guard, guards)
            };
            let ((list_guard, guards), buffered) = reading_meanwhile(&mut stream, startup).await;
            match weak.upgrade() {
                Some(inner) => inner.known.set(true),
                None => return,
            }
            let handle = |message: zbus::Result<zbus::Message>| {
                let Ok(message) = message else { return };
                let number = position(&message);
                if number <= list_guard {
                    return;
                }
                let Some(change) = parse_owner_changed(&message) else {
                    return;
                };
                if !in_namespace(&change.name, &namespace) {
                    return;
                }
                if guards
                    .get(&change.name)
                    .is_some_and(|guard| number <= *guard)
                {
                    return;
                }
                NamespaceInner::apply(&weak, &change.name, change.new_owner);
            };
            buffered.into_iter().for_each(handle);
            while let Some(message) = stream.next().await {
                handle(message);
            }
        });
        *inner.task.borrow_mut() = Some(task);
        Ok(NamespaceWatch { inner })
    }

    /// The namespace.
    pub fn namespace(&self) -> &str {
        &self.inner.namespace
    }

    /// The names that have an owner, with the owner, in the order they
    /// appeared (the bus's `ListNames` order for those there at the start).
    pub fn names(&self) -> Vec<(String, String)> {
        self.inner.names.borrow().clone()
    }

    /// The owner of one name of the namespace.
    pub fn owner_of(&self, name: &str) -> Option<String> {
        self.inner
            .names
            .borrow()
            .iter()
            .find(|(other, _)| other == name)
            .map(|(_, owner)| owner.clone())
    }

    /// Whether the names present at the start are known.
    pub fn is_known(&self) -> bool {
        self.inner.known.get()
    }

    /// Calls `callback` when a name appears, changes its owner or vanishes.
    pub fn subscribe(&self, callback: impl FnMut(&NameOwnerChange) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }
}

impl NamespaceInner {
    fn apply(weak: &Weak<NamespaceInner>, name: &str, owner: Option<String>) {
        let Some(inner) = weak.upgrade() else { return };
        let old = {
            let mut names = inner.names.borrow_mut();
            let index = names.iter().position(|(other, _)| other == name);
            let old = index.map(|index| names[index].1.clone());
            if old == owner {
                return;
            }
            match (index, &owner) {
                (Some(index), Some(owner)) => names[index].1 = owner.clone(),
                (Some(index), None) => {
                    names.remove(index);
                }
                (None, Some(owner)) => names.push((name.to_owned(), owner.clone())),
                (None, None) => {}
            }
            old
        };
        let change = NameOwnerChange {
            name: name.to_owned(),
            old_owner: old,
            new_owner: owner,
        };
        let callbacks = inner.callbacks.clone();
        drop(inner);
        callbacks.emit(&change);
    }
}

// ---------------------------------------------------------------------------

/// The flags of `RequestName` (the specification's values 1, 2 and 4).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct NameFlags {
    /// `DBUS_NAME_FLAG_ALLOW_REPLACEMENT`: another connection that asks
    /// with `replace_existing` takes the name over.
    pub allow_replacement: bool,
    /// `DBUS_NAME_FLAG_REPLACE_EXISTING`: take the name from an owner that
    /// allowed replacement.
    pub replace_existing: bool,
    /// `DBUS_NAME_FLAG_DO_NOT_QUEUE`: do not wait in the queue when the name
    /// is taken (and leave it entirely when replaced).
    pub do_not_queue: bool,
}

impl NameFlags {
    /// The flags as the bus takes them.
    pub fn bits(self) -> u32 {
        u32::from(self.allow_replacement)
            | (u32::from(self.replace_existing) << 1)
            | (u32::from(self.do_not_queue) << 2)
    }
}

/// Where a requested name stands.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum NameState {
    /// This connection is the primary owner.
    Owner,
    /// This connection waits in the name's queue (it becomes the owner when
    /// the owners before it leave).
    Queued,
    /// Another connection owns the name and this one is not queued
    /// (`do_not_queue`).
    Unavailable,
    /// Released (by [`OwnedName::release`]) or the connection is gone.
    Released,
}

/// A well-known name this connection requested; released when dropped.
/// `!Send`.
pub struct OwnedName {
    inner: Rc<OwnedNameInner>,
}

struct OwnedNameInner {
    bus: Bus,
    name: String,
    state: Cell<NameState>,
    callbacks: Rc<Callbacks<NameState>>,
    task: RefCell<Option<Task<()>>>,
}

impl fmt::Debug for OwnedName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OwnedName")
            .field("name", &self.inner.name)
            .field("state", &self.inner.state.get())
            .finish()
    }
}

fn name_signal_rule(member: &str, name: &str) -> Result<MatchRule<'static>, Error> {
    Ok(MatchRule::builder()
        .msg_type(MessageType::Signal)
        .sender(DBUS_NAME)?
        .interface(DBUS_NAME)?
        .member(member.to_owned())?
        .arg(0, name.to_owned())?
        .build()
        .to_owned())
}

impl OwnedName {
    /// `RequestName(name, flags)`. The reply sets the first state (1 and 4:
    /// [`NameState::Owner`], 2: `Queued`, 3: `Unavailable`); `NameAcquired`
    /// and `NameLost` move it later (`NameLost` to `Queued`, or to
    /// `Unavailable` with `do_not_queue`).
    pub async fn request(bus: &Bus, name: &str, flags: NameFlags) -> Result<OwnedName, Error> {
        zbus::names::WellKnownName::try_from(name)?;
        let acquired = MessageStream::for_match_rule(
            name_signal_rule("NameAcquired", name)?,
            bus.connection(),
            None,
        )
        .await?;
        let lost = MessageStream::for_match_rule(
            name_signal_rule("NameLost", name)?,
            bus.connection(),
            None,
        )
        .await?;
        let reply = bus
            .connection()
            .call_method(
                Some(DBUS_NAME),
                DBUS_PATH,
                Some(DBUS_NAME),
                "RequestName",
                &(name, flags.bits()),
            )
            .await;
        let guard = reply_position(&reply).unwrap_or_default();
        let code: u32 = reply?.body().deserialize()?;
        let state = match code {
            1 | 4 => NameState::Owner,
            2 => NameState::Queued,
            3 => NameState::Unavailable,
            other => {
                return Err(Error::Method {
                    name: "org.freedesktop.DBus.Error.Failed".into(),
                    message: Some(format!("RequestName answered {other}")),
                });
            }
        };
        let inner = Rc::new(OwnedNameInner {
            bus: bus.clone(),
            name: name.to_owned(),
            state: Cell::new(state),
            callbacks: Callbacks::new(),
            task: RefCell::new(None),
        });
        let weak = Rc::downgrade(&inner);
        let mut signals = acquired.map(|m| (true, m)).or(lost.map(|m| (false, m)));
        let task = spawn_local(async move {
            while let Some((is_acquired, message)) = signals.next().await {
                let Ok(message) = message else { continue };
                if position(&message) <= guard {
                    continue;
                }
                let next = if is_acquired {
                    NameState::Owner
                } else if flags.do_not_queue {
                    NameState::Unavailable
                } else {
                    NameState::Queued
                };
                OwnedNameInner::set(&weak, next);
            }
        });
        *inner.task.borrow_mut() = Some(task);
        Ok(OwnedName { inner })
    }

    /// The name.
    pub fn name(&self) -> &str {
        &self.inner.name
    }

    /// The current state.
    pub fn state(&self) -> NameState {
        self.inner.state.get()
    }

    /// Whether this connection is the primary owner.
    pub fn is_owner(&self) -> bool {
        self.inner.state.get() == NameState::Owner
    }

    /// Calls `callback` with each new state.
    pub fn subscribe(&self, callback: impl FnMut(&NameState) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }

    /// `ReleaseName`; the state becomes [`NameState::Released`].
    pub async fn release(self) -> Result<(), Error> {
        let inner = self.inner.clone();
        // Not again from Drop.
        inner.task.borrow_mut().take();
        let result = inner
            .bus
            .connection()
            .call_method(
                Some(DBUS_NAME),
                DBUS_PATH,
                Some(DBUS_NAME),
                "ReleaseName",
                &(inner.name.as_str(),),
            )
            .await;
        OwnedNameInner::set(&Rc::downgrade(&inner), NameState::Released);
        result?;
        Ok(())
    }
}

impl OwnedNameInner {
    fn set(weak: &Weak<OwnedNameInner>, state: NameState) {
        let Some(inner) = weak.upgrade() else { return };
        if inner.state.replace(state) == state {
            return;
        }
        let callbacks = inner.callbacks.clone();
        drop(inner);
        callbacks.emit(&state);
    }
}

impl Drop for OwnedName {
    fn drop(&mut self) {
        // Released already when `release` took the task.
        if self.inner.task.borrow_mut().take().is_none() {
            return;
        }
        self.inner.state.set(NameState::Released);
        if EventLoop::current().is_none() {
            return;
        }
        let bus = self.inner.bus.clone();
        let name = self.inner.name.clone();
        spawn_local(async move {
            let result = bus
                .connection()
                .call_method(
                    Some(DBUS_NAME),
                    DBUS_PATH,
                    Some(DBUS_NAME),
                    "ReleaseName",
                    &(name.as_str(),),
                )
                .await;
            if let Err(error) = result {
                log::debug!("releasing {name} failed: {error}");
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespaces_follow_arg0namespace() {
        // D-Bus Specification, "Match Rules": arg0namespace matches the
        // name itself and names below it, but not other prefixes.
        assert!(in_namespace(
            "org.mpris.MediaPlayer2",
            "org.mpris.MediaPlayer2"
        ));
        assert!(in_namespace(
            "org.mpris.MediaPlayer2.vlc",
            "org.mpris.MediaPlayer2"
        ));
        assert!(in_namespace(
            "org.mpris.MediaPlayer2.vlc.instance7",
            "org.mpris.MediaPlayer2"
        ));
        assert!(!in_namespace(
            "org.mpris.MediaPlayer22",
            "org.mpris.MediaPlayer2"
        ));
        assert!(!in_namespace("org.mpris", "org.mpris.MediaPlayer2"));
    }

    #[test]
    fn request_name_flags_have_the_specification_values() {
        assert_eq!(NameFlags::default().bits(), 0);
        let all = NameFlags {
            allow_replacement: true,
            replace_existing: true,
            do_not_queue: true,
        };
        assert_eq!(all.bits(), 7);
        assert_eq!(
            NameFlags {
                replace_existing: true,
                ..NameFlags::default()
            }
            .bits(),
            2
        );
    }
}
