//! HyperTK, no upstream counterpart: a property cache written from the
//! D-Bus Specification (`org.freedesktop.DBus.Properties`: `Get`, `GetAll`,
//! `Set`, `PropertiesChanged` with changed and invalidated properties).

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fmt;
use std::rc::{Rc, Weak};

use hypertk_core::{Subscription, Task, spawn_local};
use zbus::message::Type as MessageType;
use zbus::zvariant::{OwnedValue, Value};
use zbus::{MatchRule, MessageStream};

use crate::bus::{Bus, position, reply_position};
use crate::callbacks::Callbacks;
use crate::error::Error;
use crate::inbox::{Done, InOrder, Inbox, OwnerTrack, owner_changed_rule};

pub(crate) const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// What a [`PropertyCache`] update changed.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct PropertiesChange {
    /// The properties whose value changed, appeared or disappeared, sorted.
    pub changed: Vec<String>,
    /// The whole cache was replaced: loaded for the first time, reloaded
    /// after the service restarted, or cleared because it went away
    /// (`changed` then lists every property before and after).
    pub reset: bool,
}

/// The properties of one interface of one object, kept current from
/// `PropertiesChanged`. Cheap to clone; `!Send`.
///
/// Loading: the signal rule is added first, then `GetAll`; signals that
/// arrived before `GetAll`'s reply are older and skipped. Invalidated
/// properties are fetched again with `Get` (all of one signal, then one
/// change for them). When the destination is a well-known name, its owner
/// is watched: a new owner reloads everything (a reset), no owner clears the
/// cache (a reset, [`is_loaded`](PropertyCache::is_loaded) false).
///
/// One task works through the signals, the owner changes and the loads in
/// the order they were received or asked for (a reload's reply orders the
/// signals around it like the first `GetAll`'s); the signals keep being
/// read while it waits for a reply. Only signals of the destination's owner
/// at the time count (`crate::inbox`).
#[derive(Clone)]
pub struct PropertyCache {
    inner: Rc<CacheInner>,
}

struct CacheInner {
    bus: Bus,
    destination: String,
    path: String,
    interface: String,
    values: RefCell<BTreeMap<String, OwnedValue>>,
    loaded: Cell<bool>,
    callbacks: Rc<Callbacks<PropertiesChange>>,
    /// The work of the cache's task, in order.
    inbox: Rc<Inbox<Work>>,
    _task: RefCell<Option<Task<()>>>,
}

/// What the cache's task works through, one after the other.
enum Work {
    /// A received message: of the `PropertiesChanged` rule (stream 0) or
    /// the destination's `NameOwnerChanged` (stream 1).
    Message(usize, zbus::Result<zbus::Message>),
    /// Load with `GetAll`; `done` hears the result.
    Load(Option<Rc<Done<Result<(), Error>>>>),
}

impl fmt::Debug for PropertyCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PropertyCache")
            .field("destination", &self.inner.destination)
            .field("path", &self.inner.path)
            .field("interface", &self.inner.interface)
            .field("loaded", &self.inner.loaded.get())
            .field("properties", &self.inner.values.borrow().len())
            .finish()
    }
}

fn changed_rule(
    destination: &str,
    path: &str,
    interface: &str,
) -> Result<MatchRule<'static>, Error> {
    Ok(MatchRule::builder()
        .msg_type(MessageType::Signal)
        .sender(destination.to_owned())?
        .path(path.to_owned())?
        .interface(PROPERTIES)?
        .member("PropertiesChanged")?
        .arg(0, interface.to_owned())?
        .build()
        .to_owned())
}

type ChangedBody = (String, BTreeMap<String, OwnedValue>, Vec<String>);

impl PropertyCache {
    /// Starts caching `interface` of `path` at `destination` (a well-known
    /// or unique bus name). Validates the names; the first load runs on the
    /// loop's executor.
    pub fn new(
        bus: &Bus,
        destination: &str,
        path: &str,
        interface: &str,
    ) -> Result<PropertyCache, Error> {
        let bus_name = zbus::names::BusName::try_from(destination)?;
        zbus::zvariant::ObjectPath::try_from(path)?;
        zbus::names::InterfaceName::try_from(interface)?;
        let rule = changed_rule(destination, path, interface)?;
        let owner_name =
            matches!(bus_name, zbus::names::BusName::WellKnown(_)).then(|| destination.to_owned());
        let inbox = Inbox::new();
        // The first load, before anything the caller asks for.
        inbox.push(Work::Load(None));
        let inner = Rc::new(CacheInner {
            bus: bus.clone(),
            destination: destination.to_owned(),
            path: path.to_owned(),
            interface: interface.to_owned(),
            values: RefCell::new(BTreeMap::new()),
            loaded: Cell::new(false),
            callbacks: Callbacks::new(),
            inbox: inbox.clone(),
            _task: RefCell::new(None),
        });
        let task = spawn_local(CacheInner::run(
            Rc::downgrade(&inner),
            bus.clone(),
            rule,
            owner_name,
            inbox,
        ));
        *inner._task.borrow_mut() = Some(task);
        Ok(PropertyCache { inner })
    }

    /// The destination bus name.
    pub fn destination(&self) -> &str {
        &self.inner.destination
    }

    /// The object path.
    pub fn path(&self) -> &str {
        &self.inner.path
    }

    /// The interface.
    pub fn interface(&self) -> &str {
        &self.inner.interface
    }

    /// Whether `GetAll` answered (and the service did not go away since).
    pub fn is_loaded(&self) -> bool {
        self.inner.loaded.get()
    }

    /// A property's value (a copy; `None` when unknown).
    pub fn get(&self, name: &str) -> Option<OwnedValue> {
        self.inner
            .values
            .borrow()
            .get(name)
            .and_then(|value| value.try_clone().ok())
    }

    /// A property converted to `T` (`None` when unknown or of another type).
    pub fn get_as<T>(&self, name: &str) -> Option<T>
    where
        T: TryFrom<OwnedValue>,
    {
        self.get(name).and_then(|value| T::try_from(value).ok())
    }

    /// The names of the cached properties, sorted.
    pub fn names(&self) -> Vec<String> {
        self.inner.values.borrow().keys().cloned().collect()
    }

    /// Calls `callback` after each update.
    pub fn subscribe(&self, callback: impl FnMut(&PropertiesChange) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }

    /// `Properties.Set`. The cache changes when the service announces it.
    pub async fn set<'v>(&self, name: &str, value: impl Into<Value<'v>>) -> Result<(), Error> {
        let value = value.into();
        self.inner
            .bus
            .connection()
            .call_method(
                Some(self.inner.destination.as_str()),
                self.inner.path.as_str(),
                Some(PROPERTIES),
                "Set",
                &(self.inner.interface.as_str(), name, value),
            )
            .await?;
        Ok(())
    }

    /// Loads every property again (`GetAll`); one reset change follows.
    pub async fn refresh(&self) -> Result<(), Error> {
        let done = Done::new();
        self.inner.inbox.push(Work::Load(Some(done.clone())));
        done.wait().await
    }
}

impl CacheInner {
    /// Adds the rules, then reads them (never waiting for anything else)
    /// while the work is done in order.
    async fn run(
        weak: Weak<CacheInner>,
        bus: Bus,
        rule: MatchRule<'static>,
        owner_name: Option<String>,
        inbox: Rc<Inbox<Work>>,
    ) {
        let streams = async {
            let mut streams =
                vec![MessageStream::for_match_rule(rule, bus.connection(), None).await?];
            if let Some(name) = &owner_name {
                streams.push(
                    MessageStream::for_match_rule(
                        owner_changed_rule(name)?,
                        bus.connection(),
                        None,
                    )
                    .await?,
                );
            }
            Ok::<_, Error>(streams)
        };
        let streams = match streams.await {
            Ok(streams) => streams,
            Err(error) => {
                // Loads still work; changes are not followed.
                log::warn!("watching D-Bus properties failed: {error}");
                Vec::new()
            }
        };
        let mut messages = InOrder::new(streams);
        let pump = async {
            while let Some((index, message)) = messages.next().await {
                inbox.push(Work::Message(index, message));
            }
            std::future::pending::<()>().await;
        };
        let work = CacheInner::work(weak, bus.clone(), owner_name, inbox.clone());
        futures_lite::future::or(pump, work).await;
    }

    /// Works through the inbox.
    async fn work(
        weak: Weak<CacheInner>,
        bus: Bus,
        owner_name: Option<String>,
        inbox: Rc<Inbox<Work>>,
    ) {
        let mut owner = match &owner_name {
            Some(name) => Some(OwnerTrack::seed(&bus, name).await),
            None => None,
        };
        // The receive position of the last load's reply.
        let mut guard = zbus::message::Sequence::default();
        // Where the reply of each property fetched with `Get` was received:
        // a signal received before it carries an older value.
        let mut fetched: BTreeMap<String, zbus::message::Sequence> = BTreeMap::new();
        loop {
            match inbox.pop().await {
                Work::Load(done) => {
                    let result = CacheInner::load(&weak, &bus).await;
                    match &result {
                        Ok(position) => {
                            guard = guard.max(*position);
                            fetched.clear();
                        }
                        Err(error) if done.is_none() => log::debug!("GetAll failed: {error}"),
                        Err(_) => {}
                    }
                    if let Some(done) = done {
                        done.send(result.map(|_| ()));
                    }
                }
                Work::Message(1, Ok(message)) => {
                    let Some(change) = owner.as_mut().and_then(|owner| owner.apply(&message))
                    else {
                        continue;
                    };
                    let Some(inner) = weak.upgrade() else { return };
                    let reload = match change {
                        (_, None) => {
                            inner.clear();
                            false
                        }
                        (Some(_), Some(_)) => true,
                        // The service appeared: load unless loaded.
                        (None, Some(_)) => !inner.loaded.get(),
                    };
                    drop(inner);
                    if reload {
                        match CacheInner::load(&weak, &bus).await {
                            Ok(position) => {
                                guard = guard.max(position);
                                fetched.clear();
                            }
                            Err(error) => {
                                log::debug!("reloading D-Bus properties failed: {error}")
                            }
                        }
                    }
                }
                Work::Message(_, Ok(message)) => {
                    if position(&message) <= guard {
                        continue;
                    }
                    if owner.as_ref().is_some_and(|owner| !owner.sent(&message)) {
                        log::debug!("PropertiesChanged from a peer that is not the owner; dropped");
                        continue;
                    }
                    let Ok((_, mut changed, invalidated)) =
                        message.body().deserialize::<ChangedBody>()
                    else {
                        continue;
                    };
                    let received = position(&message);
                    changed.retain(|name, _| fetched.get(name).is_none_or(|at| *at < received));
                    CacheInner::apply_signal(&weak, changed, invalidated, &mut fetched).await;
                }
                Work::Message(_, Err(error)) => {
                    log::debug!("a D-Bus signal could not be read: {error}");
                }
            }
        }
    }

    /// `GetAll` into the cache; returns the reply's receive position.
    async fn load(weak: &Weak<CacheInner>, bus: &Bus) -> Result<zbus::message::Sequence, Error> {
        let Some(inner) = weak.upgrade() else {
            return Ok(zbus::message::Sequence::default());
        };
        let (destination, path, interface) = (
            inner.destination.clone(),
            inner.path.clone(),
            inner.interface.clone(),
        );
        drop(inner);
        let reply = bus
            .connection()
            .call_method(
                Some(destination.as_str()),
                path.as_str(),
                Some(PROPERTIES),
                "GetAll",
                &(interface.as_str(),),
            )
            .await;
        let guard = reply_position(&reply).unwrap_or_default();
        let values: BTreeMap<String, OwnedValue> = reply?.body().deserialize()?;
        let Some(inner) = weak.upgrade() else {
            return Ok(guard);
        };
        let old = std::mem::replace(&mut *inner.values.borrow_mut(), values);
        inner.loaded.set(true);
        let mut changed: Vec<String> = old.keys().cloned().collect();
        changed.extend(inner.values.borrow().keys().cloned());
        changed.sort();
        changed.dedup();
        let callbacks = inner.callbacks.clone();
        drop(inner);
        callbacks.emit(&PropertiesChange {
            changed,
            reset: true,
        });
        Ok(guard)
    }

    fn clear(self: &Rc<CacheInner>) {
        let old = std::mem::take(&mut *self.values.borrow_mut());
        let was_loaded = self.loaded.replace(false);
        if old.is_empty() && !was_loaded {
            return;
        }
        let change = PropertiesChange {
            changed: old.into_keys().collect(),
            reset: true,
        };
        let callbacks = self.callbacks.clone();
        callbacks.emit(&change);
    }

    async fn apply_signal(
        weak: &Weak<CacheInner>,
        changed: BTreeMap<String, OwnedValue>,
        invalidated: Vec<String>,
        fetched_at: &mut BTreeMap<String, zbus::message::Sequence>,
    ) {
        let Some(inner) = weak.upgrade() else { return };
        let mut names: Vec<String> = Vec::new();
        {
            let mut values = inner.values.borrow_mut();
            for (name, value) in changed {
                let same = values.get(&name).is_some_and(|old| old == &value);
                if !same {
                    values.insert(name.clone(), value);
                    names.push(name);
                }
            }
        }
        let bus = inner.bus.clone();
        let (destination, path, interface) = (
            inner.destination.clone(),
            inner.path.clone(),
            inner.interface.clone(),
        );
        drop(inner);
        // Invalidated properties are fetched again; one that cannot be read
        // any more is removed.
        let mut fetched: Vec<(String, Option<OwnedValue>)> = Vec::new();
        for name in invalidated {
            let reply = bus
                .connection()
                .call_method(
                    Some(destination.as_str()),
                    path.as_str(),
                    Some(PROPERTIES),
                    "Get",
                    &(interface.as_str(), name.as_str()),
                )
                .await;
            if let Some(at) = reply_position(&reply) {
                fetched_at.insert(name.clone(), at);
            }
            let value = reply
                .ok()
                .and_then(|message| message.body().deserialize::<OwnedValue>().ok());
            fetched.push((name, value));
        }
        let Some(inner) = weak.upgrade() else { return };
        {
            let mut values = inner.values.borrow_mut();
            for (name, value) in fetched {
                let differs = match (&value, values.get(&name)) {
                    (Some(new), Some(old)) => new != old,
                    (None, None) => false,
                    _ => true,
                };
                if !differs {
                    continue;
                }
                match value {
                    Some(value) => {
                        values.insert(name.clone(), value);
                    }
                    None => {
                        values.remove(&name);
                    }
                }
                names.push(name);
            }
        }
        if names.is_empty() || !inner.loaded.get() {
            return;
        }
        names.sort();
        names.dedup();
        let callbacks = inner.callbacks.clone();
        drop(inner);
        callbacks.emit(&PropertiesChange {
            changed: names,
            reset: false,
        });
    }
}
