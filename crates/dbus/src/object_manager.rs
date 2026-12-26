//! HyperTK, no upstream counterpart: an `org.freedesktop.DBus.ObjectManager`
//! client written from the D-Bus Specification (`GetManagedObjects`,
//! `InterfacesAdded`, `InterfacesRemoved`; the managed objects' properties
//! through `org.freedesktop.DBus.Properties.PropertiesChanged`).

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fmt;
use std::rc::{Rc, Weak};

use hypertk_core::{Subscription, Task, spawn_local};
use zbus::message::Type as MessageType;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};
use zbus::{MatchRule, MessageStream};

use crate::bus::{Bus, position, reply_position};
use crate::callbacks::Callbacks;
use crate::error::Error;
use crate::inbox::{Done, InOrder, Inbox, OwnerTrack, owner_changed_rule};
use crate::properties::PROPERTIES;

const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";

/// The properties of one interface, by name.
pub type InterfaceProperties = BTreeMap<String, OwnedValue>;

/// The interfaces of one object with their properties, by interface name.
pub type ObjectInterfaces = BTreeMap<String, InterfaceProperties>;

/// What changed in an [`ObjectManager`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ObjectManagerChange {
    /// Everything was replaced: the first load, a reload after the service
    /// restarted, or the service went away (no objects then).
    Reset,
    /// Interfaces were added to an object (a new object, or new interfaces
    /// of a known one; the properties were replaced).
    Added {
        /// The object.
        path: String,
        /// The interfaces added, sorted.
        interfaces: Vec<String>,
    },
    /// Interfaces were removed from an object (the object is gone when it
    /// has none left).
    Removed {
        /// The object.
        path: String,
        /// The interfaces removed, sorted.
        interfaces: Vec<String>,
    },
    /// Properties of a managed object changed (invalidated ones were
    /// fetched again first).
    PropertiesChanged {
        /// The object.
        path: String,
        /// The interface.
        interface: String,
        /// The properties whose value changed, sorted.
        changed: Vec<String>,
    },
}

/// The objects below an `ObjectManager`, kept current. Cheap to clone;
/// `!Send`. Loading follows [`PropertyCache`](crate::PropertyCache): rules
/// first, then `GetManagedObjects`, signals received before its reply
/// skipped; a
/// well-known destination is watched (new owner: reload, none: cleared).
/// The signals of both rules are worked through in the order they were
/// received, with the loads and owner changes, and only those of the
/// destination's owner count.
#[derive(Clone)]
pub struct ObjectManager {
    inner: Rc<ManagerInner>,
}

struct ManagerInner {
    bus: Bus,
    destination: String,
    path: String,
    objects: RefCell<BTreeMap<String, ObjectInterfaces>>,
    loaded: Cell<bool>,
    callbacks: Rc<Callbacks<ObjectManagerChange>>,
    /// The work of the manager's task, in order.
    inbox: Rc<Inbox<Work>>,
    _task: RefCell<Option<Task<()>>>,
}

/// What the manager's task works through, one after the other.
enum Work {
    /// A received message: of the `ObjectManager` rule (stream 0), the
    /// `PropertiesChanged` rule (stream 1) or the destination's
    /// `NameOwnerChanged` (stream 2).
    Message(usize, zbus::Result<zbus::Message>),
    /// Load with `GetManagedObjects`; `done` hears the result.
    Load(Option<Rc<Done<Result<(), Error>>>>),
}

/// The stream of the destination's owner changes.
const OWNER_STREAM: usize = 2;

impl fmt::Debug for ObjectManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ObjectManager")
            .field("destination", &self.inner.destination)
            .field("path", &self.inner.path)
            .field("objects", &self.inner.objects.borrow().len())
            .finish()
    }
}

type ManagedObjects = std::collections::HashMap<OwnedObjectPath, ObjectInterfaces>;

/// One signal the manager follows.
enum Signal {
    Added(String, ObjectInterfaces),
    Removed(String, Vec<String>),
    Properties(String, String, InterfaceProperties, Vec<String>),
}

fn parse_signal(message: &zbus::Message) -> Option<Signal> {
    let header = message.header();
    let member = header.member()?.as_str().to_owned();
    let interface = header.interface()?.as_str().to_owned();
    match (interface.as_str(), member.as_str()) {
        (OBJECT_MANAGER, "InterfacesAdded") => {
            let (path, interfaces): (OwnedObjectPath, ObjectInterfaces) =
                message.body().deserialize().ok()?;
            Some(Signal::Added(path.to_string(), interfaces))
        }
        (OBJECT_MANAGER, "InterfacesRemoved") => {
            let (path, interfaces): (OwnedObjectPath, Vec<String>) =
                message.body().deserialize().ok()?;
            Some(Signal::Removed(path.to_string(), interfaces))
        }
        (PROPERTIES, "PropertiesChanged") => {
            let path = header.path()?.to_string();
            let (interface, changed, invalidated): (String, InterfaceProperties, Vec<String>) =
                message.body().deserialize().ok()?;
            Some(Signal::Properties(path, interface, changed, invalidated))
        }
        _ => None,
    }
}

impl ObjectManager {
    /// Follows the `ObjectManager` at `path` of `destination`.
    pub fn new(bus: &Bus, destination: &str, path: &str) -> Result<ObjectManager, Error> {
        let bus_name = zbus::names::BusName::try_from(destination)?;
        zbus::zvariant::ObjectPath::try_from(path)?;
        let manager_rule = MatchRule::builder()
            .msg_type(MessageType::Signal)
            .sender(destination.to_owned())?
            .path(path.to_owned())?
            .interface(OBJECT_MANAGER)?
            .build()
            .to_owned();
        let mut properties_rule = MatchRule::builder()
            .msg_type(MessageType::Signal)
            .sender(destination.to_owned())?
            .interface(PROPERTIES)?
            .member("PropertiesChanged")?;
        if path != "/" {
            properties_rule = properties_rule.path_namespace(path.to_owned())?;
        }
        let properties_rule = properties_rule.build().to_owned();
        let owner_name =
            matches!(bus_name, zbus::names::BusName::WellKnown(_)).then(|| destination.to_owned());
        let inbox = Inbox::new();
        inbox.push(Work::Load(None));
        let inner = Rc::new(ManagerInner {
            bus: bus.clone(),
            destination: destination.to_owned(),
            path: path.to_owned(),
            objects: RefCell::new(BTreeMap::new()),
            loaded: Cell::new(false),
            callbacks: Callbacks::new(),
            inbox: inbox.clone(),
            _task: RefCell::new(None),
        });
        let task = spawn_local(ManagerInner::run(
            Rc::downgrade(&inner),
            bus.clone(),
            [manager_rule, properties_rule],
            owner_name,
            inbox,
        ));
        *inner._task.borrow_mut() = Some(task);
        Ok(ObjectManager { inner })
    }

    /// Whether `GetManagedObjects` answered (and the service is still there).
    pub fn is_loaded(&self) -> bool {
        self.inner.loaded.get()
    }

    /// The managed objects' paths, sorted.
    pub fn paths(&self) -> Vec<String> {
        self.inner.objects.borrow().keys().cloned().collect()
    }

    /// The interfaces of an object, sorted.
    pub fn interfaces(&self, path: &str) -> Vec<String> {
        self.inner
            .objects
            .borrow()
            .get(path)
            .map(|interfaces| interfaces.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// The objects that have `interface`, sorted.
    pub fn objects_with(&self, interface: &str) -> Vec<String> {
        self.inner
            .objects
            .borrow()
            .iter()
            .filter(|(_, interfaces)| interfaces.contains_key(interface))
            .map(|(path, _)| path.clone())
            .collect()
    }

    /// One property of an object's interface (a copy).
    pub fn property(&self, path: &str, interface: &str, name: &str) -> Option<OwnedValue> {
        self.inner
            .objects
            .borrow()
            .get(path)?
            .get(interface)?
            .get(name)
            .and_then(|value| value.try_clone().ok())
    }

    /// One property converted to `T`.
    pub fn property_as<T>(&self, path: &str, interface: &str, name: &str) -> Option<T>
    where
        T: TryFrom<OwnedValue>,
    {
        self.property(path, interface, name)
            .and_then(|value| T::try_from(value).ok())
    }

    /// Every property of an object's interface (copies).
    pub fn properties(&self, path: &str, interface: &str) -> Option<InterfaceProperties> {
        let objects = self.inner.objects.borrow();
        let properties = objects.get(path)?.get(interface)?;
        Some(
            properties
                .iter()
                .filter_map(|(name, value)| {
                    value.try_clone().ok().map(|value| (name.clone(), value))
                })
                .collect(),
        )
    }

    /// Calls `callback` after each change.
    pub fn subscribe(&self, callback: impl FnMut(&ObjectManagerChange) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }

    /// Loads everything again (one [`ObjectManagerChange::Reset`]).
    pub async fn refresh(&self) -> Result<(), Error> {
        let done = Done::new();
        self.inner.inbox.push(Work::Load(Some(done.clone())));
        done.wait().await
    }
}

impl ManagerInner {
    /// Adds the rules, then reads them (never waiting for anything else)
    /// while the work is done in order.
    async fn run(
        weak: Weak<ManagerInner>,
        bus: Bus,
        rules: [MatchRule<'static>; 2],
        owner_name: Option<String>,
        inbox: Rc<Inbox<Work>>,
    ) {
        let streams = async {
            let mut streams = Vec::new();
            for rule in rules {
                streams.push(MessageStream::for_match_rule(rule, bus.connection(), None).await?);
            }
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
                log::warn!("watching a D-Bus object manager failed: {error}");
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
        let work = ManagerInner::work(weak, bus.clone(), owner_name, inbox.clone());
        futures_lite::future::or(pump, work).await;
    }

    /// Works through the inbox.
    async fn work(
        weak: Weak<ManagerInner>,
        bus: Bus,
        owner_name: Option<String>,
        inbox: Rc<Inbox<Work>>,
    ) {
        let mut owner = match &owner_name {
            Some(name) => Some(OwnerTrack::seed(&bus, name).await),
            None => None,
        };
        let mut guard = zbus::message::Sequence::default();
        // Where the reply of each property (path, interface, name) fetched
        // with `Get` was received: a signal received before it is older.
        let mut fetched: BTreeMap<(String, String, String), zbus::message::Sequence> =
            BTreeMap::new();
        loop {
            match inbox.pop().await {
                Work::Load(done) => {
                    let result = ManagerInner::load(&weak, &bus).await;
                    match &result {
                        Ok(position) => {
                            guard = guard.max(*position);
                            fetched.clear();
                        }
                        Err(error) if done.is_none() => {
                            log::debug!("GetManagedObjects failed: {error}")
                        }
                        Err(_) => {}
                    }
                    if let Some(done) = done {
                        done.send(result.map(|_| ()));
                    }
                }
                Work::Message(OWNER_STREAM, Ok(message)) => {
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
                        (None, Some(_)) => !inner.loaded.get(),
                    };
                    drop(inner);
                    if reload {
                        match ManagerInner::load(&weak, &bus).await {
                            Ok(position) => {
                                guard = guard.max(position);
                                fetched.clear();
                            }
                            Err(error) => log::debug!("reloading D-Bus objects failed: {error}"),
                        }
                    }
                }
                Work::Message(_, Ok(message)) => {
                    if position(&message) <= guard {
                        continue;
                    }
                    if owner.as_ref().is_some_and(|owner| !owner.sent(&message)) {
                        log::debug!("an object manager signal from a peer that is not the owner");
                        continue;
                    }
                    if let Some(signal) = parse_signal(&message) {
                        ManagerInner::apply(&weak, signal, position(&message), &mut fetched).await;
                    }
                }
                Work::Message(_, Err(error)) => {
                    log::debug!("a D-Bus signal could not be read: {error}");
                }
            }
        }
    }

    async fn load(weak: &Weak<ManagerInner>, bus: &Bus) -> Result<zbus::message::Sequence, Error> {
        let Some(inner) = weak.upgrade() else {
            return Ok(zbus::message::Sequence::default());
        };
        let (destination, path) = (inner.destination.clone(), inner.path.clone());
        drop(inner);
        let reply = bus
            .connection()
            .call_method(
                Some(destination.as_str()),
                path.as_str(),
                Some(OBJECT_MANAGER),
                "GetManagedObjects",
                &(),
            )
            .await;
        let guard = reply_position(&reply).unwrap_or_default();
        let objects: ManagedObjects = reply?.body().deserialize()?;
        let Some(inner) = weak.upgrade() else {
            return Ok(guard);
        };
        *inner.objects.borrow_mut() = objects
            .into_iter()
            .map(|(path, interfaces)| (path.to_string(), interfaces))
            .collect();
        inner.loaded.set(true);
        let callbacks = inner.callbacks.clone();
        drop(inner);
        callbacks.emit(&ObjectManagerChange::Reset);
        Ok(guard)
    }

    fn clear(self: &Rc<ManagerInner>) {
        let old = std::mem::take(&mut *self.objects.borrow_mut());
        let was_loaded = self.loaded.replace(false);
        if old.is_empty() && !was_loaded {
            return;
        }
        let callbacks = self.callbacks.clone();
        callbacks.emit(&ObjectManagerChange::Reset);
    }

    async fn apply(
        weak: &Weak<ManagerInner>,
        signal: Signal,
        received: zbus::message::Sequence,
        fetched_at: &mut BTreeMap<(String, String, String), zbus::message::Sequence>,
    ) {
        let Some(inner) = weak.upgrade() else { return };
        let change = match signal {
            Signal::Added(path, interfaces) => {
                let mut names: Vec<String> = interfaces.keys().cloned().collect();
                names.sort();
                inner
                    .objects
                    .borrow_mut()
                    .entry(path.clone())
                    .or_default()
                    .extend(interfaces);
                ObjectManagerChange::Added {
                    path,
                    interfaces: names,
                }
            }
            Signal::Removed(path, interfaces) => {
                let mut removed = Vec::new();
                {
                    let mut objects = inner.objects.borrow_mut();
                    if let Some(object) = objects.get_mut(&path) {
                        for interface in interfaces {
                            if object.remove(&interface).is_some() {
                                removed.push(interface);
                            }
                        }
                        if object.is_empty() {
                            objects.remove(&path);
                        }
                    }
                }
                if removed.is_empty() {
                    return;
                }
                removed.sort();
                ObjectManagerChange::Removed {
                    path,
                    interfaces: removed,
                }
            }
            Signal::Properties(path, interface, changed, invalidated) => {
                let known = inner
                    .objects
                    .borrow()
                    .get(&path)
                    .is_some_and(|object| object.contains_key(&interface));
                if !known {
                    return;
                }
                let bus = inner.bus.clone();
                let destination = inner.destination.clone();
                drop(inner);
                let mut updates: Vec<(String, Option<OwnedValue>)> = changed
                    .into_iter()
                    .filter(|(name, _)| {
                        fetched_at
                            .get(&(path.clone(), interface.clone(), name.clone()))
                            .is_none_or(|at| *at < received)
                    })
                    .map(|(name, value)| (name, Some(value)))
                    .collect();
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
                        fetched_at.insert((path.clone(), interface.clone(), name.clone()), at);
                    }
                    let value = reply
                        .ok()
                        .and_then(|message| message.body().deserialize::<OwnedValue>().ok());
                    updates.push((name, value));
                }
                let Some(inner) = weak.upgrade() else { return };
                let mut names = Vec::new();
                {
                    let mut objects = inner.objects.borrow_mut();
                    let Some(properties) = objects
                        .get_mut(&path)
                        .and_then(|object| object.get_mut(&interface))
                    else {
                        return;
                    };
                    for (name, value) in updates {
                        let differs = match (&value, properties.get(&name)) {
                            (Some(new), Some(old)) => new != old,
                            (None, None) => false,
                            _ => true,
                        };
                        if !differs {
                            continue;
                        }
                        match value {
                            Some(value) => {
                                properties.insert(name.clone(), value);
                            }
                            None => {
                                properties.remove(&name);
                            }
                        }
                        names.push(name);
                    }
                }
                if names.is_empty() {
                    return;
                }
                names.sort();
                names.dedup();
                let callbacks = inner.callbacks.clone();
                drop(inner);
                callbacks.emit(&ObjectManagerChange::PropertiesChanged {
                    path,
                    interface,
                    changed: names,
                });
                return;
            }
        };
        let callbacks = inner.callbacks.clone();
        drop(inner);
        callbacks.emit(&change);
    }
}
