# `hypertk-dbus`: the binding contract (batch 3)

Version 0.0.1. Owner: the batch-3 services architect; **implemented and
tested in the contract phase**, frozen for the build phase (a change a
builder needs is a `contract_issues` entry, not an edit). `docs/API.md`
section 2 applies. The public items are exactly those of `crates/dbus/src`;
their doc comments are part of this contract.

## 1. What it is

The D-Bus layer every D-Bus service of HyperTK builds on: `zbus` 5 (the
workspace dependency: default features off, `async-io` and `blocking-api`)
driven by hypertk-core's local executor, plus the helpers the services
share. Written from the D-Bus Specification 0.43 (message bus messages,
match rules, `org.freedesktop.DBus.Properties`,
`org.freedesktop.DBus.ObjectManager`); no code of libdbus, GDBus or sd-bus
is read.

Dependencies: `hypertk-core`, `zbus`, `futures-lite`, `log`; feature
`testing` (no extra dependency) exposes `hypertk_dbus::testing`.
`#![deny(unsafe_code)]`. Re-exports: `zbus`, `zbus::zvariant` as
`zvariant`, `hypertk_core::Subscription`.

## 2. The executor model

- A `Bus` builds its `zbus::Connection` with `internal_executor(false)` and
  `method_timeout(DEFAULT_METHOD_TIMEOUT)` (25 s, libdbus's default), and
  spawns one task on the thread's local executor (`hypertk_core::spawn_local`)
  that ticks the connection's executor for as long as the `Bus` lives.
  Every zbus future (socket reader, signal routing, the object server's
  dispatch, interface method futures) is therefore polled on the loop's
  thread; the socket I/O is driven by `async-io`'s reactor thread, whose
  wakers schedule our tasks through the executor's eventfd.
- Consequences for users: create buses on a thread with an `EventLoop`;
  keep a `Bus` alive while its connection is used (a `zbus::Connection`
  cloned out of it stalls after the last `Bus` is dropped); never block the
  loop's thread waiting for a D-Bus reply (use the async API; the blocking
  API is for worker threads and fake services in tests).
- `Bus::session()` / `Bus::system()` share one connection per thread and
  bus kind; concurrent first calls wait for the same connection; the
  connection closes when the last handle is dropped (the next call connects
  again). Addresses as zbus resolves them (`$DBUS_SESSION_BUS_ADDRESS`, else
  `$XDG_RUNTIME_DIR/bus`; `$DBUS_SYSTEM_BUS_ADDRESS`, else
  `/var/run/dbus/system_bus_socket`). `Bus::connect(kind)` and
  `Bus::connect_address(addr)` give private connections. Services take a
  `&Bus` in their constructors, so tests pass private buses and never set
  environment variables.

## 3. Consistency rule (every helper)

A helper first adds its match rules (`AddMatch`, awaited), then asks
(`GetNameOwner`, `ListNames`, `GetAll`, `GetManagedObjects`). Signals that
arrived **before the answer** are older and skipped. "Before" is the
message's receive position on the connection (`zbus::Message::recv_position`),
not its serial: dbus-daemon numbers a broadcast signal such as
`NameOwnerChanged` from the counter of the connection that caused it, so
serials of the bus driver's signals and replies are not comparable (this was
measured: a `NameOwnerChanged` with serial 2 arrived after a
`GetNameOwner` reply with serial 4).

## 4. Public items

```rust
// bus.rs
pub const DEFAULT_METHOD_TIMEOUT: Duration;            // 25 s
pub enum BusKind { Session, System }
#[derive(Clone)] pub struct Bus;                        // !Send
impl Bus {
    pub async fn session() -> Result<Bus, Error>;
    pub async fn system() -> Result<Bus, Error>;
    pub async fn connect(kind: BusKind) -> Result<Bus, Error>;
    pub async fn connect_address(address: &str) -> Result<Bus, Error>;
    pub fn connection(&self) -> &zbus::Connection;
    pub fn kind(&self) -> Option<BusKind>;
    pub fn unique_name(&self) -> Option<String>;
    pub fn same(&self, other: &Bus) -> bool;
    pub async fn call<B: Serialize + DynamicType>(&self, destination: &str, path: &str,
        interface: &str, method: &str, body: &B) -> Result<zbus::Message, Error>;
}

// error.rs
#[derive(Clone, Debug)]
pub enum Error {
    Method { name: String, message: Option<String> }, // error replies keep their D-Bus name
    Timeout,                                          // no reply within the method timeout
    Type { what: String, expected: String, found: String },
    InvalidName(String),
    Gone(String),
    Bus(zbus::Error),                                 // everything else
}
impl Error {
    pub fn error_name(&self) -> Option<&str>;
    pub fn is_no_owner(&self) -> bool;  // ServiceUnknown | NameHasNoOwner
    pub fn is_unknown(&self) -> bool;   // UnknownMethod | UnknownObject | UnknownInterface | UnknownProperty
    pub fn wrong_type(what: &str, expected: &str, found: &str) -> Error;
}
// From<zbus::Error> (MethodError → Method, FDO → Method, I/O TimedOut → Timeout,
// Names → InvalidName), From<zbus::fdo::Error>, From<zvariant::Error>,
// From<zbus::names::Error>; From<Error> for zbus::fdo::Error (interface replies).

// names.rs
pub struct NameOwnerChange { pub name: String, pub old_owner: Option<String>, pub new_owner: Option<String> }
#[derive(Clone)] pub struct NameWatch;                  // one name
impl NameWatch {
    pub fn new(bus: &Bus, name: &str) -> Result<NameWatch, Error>;
    pub fn name(&self) -> &str;
    pub fn owner(&self) -> Option<String>;
    pub fn has_owner(&self) -> bool;
    pub fn is_known(&self) -> bool;     // first GetNameOwner answered (silently true without owner)
    pub fn subscribe(&self, callback: impl FnMut(&NameOwnerChange) + 'static) -> Subscription;
}
#[derive(Clone)] pub struct NamespaceWatch;             // arg0namespace: name and name.*
impl NamespaceWatch {
    pub fn new(bus: &Bus, namespace: &str) -> Result<NamespaceWatch, Error>;
    pub fn namespace(&self) -> &str;
    pub fn names(&self) -> Vec<(String, String)>;      // (name, owner), in order of appearance
    pub fn owner_of(&self, name: &str) -> Option<String>;
    pub fn is_known(&self) -> bool;
    pub fn subscribe(&self, callback: impl FnMut(&NameOwnerChange) + 'static) -> Subscription;
}
pub struct NameFlags { pub allow_replacement: bool, pub replace_existing: bool, pub do_not_queue: bool }
impl NameFlags { pub fn bits(self) -> u32; }            // 1, 2, 4
pub enum NameState { Owner, Queued, Unavailable, Released }
pub struct OwnedName;                                    // released on drop
impl OwnedName {
    pub async fn request(bus: &Bus, name: &str, flags: NameFlags) -> Result<OwnedName, Error>;
    pub fn name(&self) -> &str;
    pub fn state(&self) -> NameState;
    pub fn is_owner(&self) -> bool;
    pub fn subscribe(&self, callback: impl FnMut(&NameState) + 'static) -> Subscription;
    pub async fn release(self) -> Result<(), Error>;
}

// properties.rs
pub struct PropertiesChange { pub changed: Vec<String>, pub reset: bool }
#[derive(Clone)] pub struct PropertyCache;
impl PropertyCache {
    pub fn new(bus: &Bus, destination: &str, path: &str, interface: &str) -> Result<PropertyCache, Error>;
    pub fn destination(&self) -> &str;
    pub fn path(&self) -> &str;
    pub fn interface(&self) -> &str;
    pub fn is_loaded(&self) -> bool;
    pub fn get(&self, name: &str) -> Option<OwnedValue>;
    pub fn get_as<T: TryFrom<OwnedValue>>(&self, name: &str) -> Option<T>;
    pub fn names(&self) -> Vec<String>;
    pub fn subscribe(&self, callback: impl FnMut(&PropertiesChange) + 'static) -> Subscription;
    pub async fn set<'v>(&self, name: &str, value: impl Into<Value<'v>>) -> Result<(), Error>;
    pub async fn refresh(&self) -> Result<(), Error>;
}

// object_manager.rs
pub type InterfaceProperties = BTreeMap<String, OwnedValue>;
pub type ObjectInterfaces = BTreeMap<String, InterfaceProperties>;
pub enum ObjectManagerChange {
    Reset,
    Added { path: String, interfaces: Vec<String> },
    Removed { path: String, interfaces: Vec<String> },
    PropertiesChanged { path: String, interface: String, changed: Vec<String> },
}
#[derive(Clone)] pub struct ObjectManager;
impl ObjectManager {
    pub fn new(bus: &Bus, destination: &str, path: &str) -> Result<ObjectManager, Error>;
    pub fn is_loaded(&self) -> bool;
    pub fn paths(&self) -> Vec<String>;
    pub fn interfaces(&self, path: &str) -> Vec<String>;
    pub fn objects_with(&self, interface: &str) -> Vec<String>;
    pub fn property(&self, path: &str, interface: &str, name: &str) -> Option<OwnedValue>;
    pub fn property_as<T: TryFrom<OwnedValue>>(&self, path: &str, interface: &str, name: &str) -> Option<T>;
    pub fn properties(&self, path: &str, interface: &str) -> Option<InterfaceProperties>;
    pub fn subscribe(&self, callback: impl FnMut(&ObjectManagerChange) + 'static) -> Subscription;
    pub async fn refresh(&self) -> Result<(), Error>;
}

// signals.rs
#[must_use] pub struct SignalWatch;                      // drop removes the rule
impl SignalWatch {
    pub async fn new(bus: &Bus, rule: MatchRule<'static>,
        callback: impl FnMut(&zbus::Message) + 'static) -> Result<SignalWatch, Error>;
}
pub fn signal_rule(sender: Option<&str>, path: Option<&str>, interface: &str,
    member: Option<&str>) -> Result<MatchRule<'static>, Error>;

// serve.rs
pub struct Served<I: Interface>;                         // drop removes the interface
impl<I: Interface> Served<I> {
    pub async fn new(bus: &Bus, path: &str, interface: I) -> Result<Served<I>, Error>;
    pub fn path(&self) -> &str;
    pub fn bus(&self) -> &Bus;
    pub fn emitter(&self) -> &SignalEmitter<'static>;
    pub async fn get<R>(&self, f: impl FnOnce(&I) -> R) -> Result<R, Error>;
    pub async fn update<R>(&self, f: impl FnOnce(&mut I) -> R) -> Result<R, Error>;
    pub async fn remove(self) -> Result<(), Error>;
}
pub struct Reply<T>;                                     // Send; dropped unanswered → Canceled
impl<T> Reply<T> { pub fn send(self, value: T); }
pub struct Canceled;                                     // Error; Into<zbus::fdo::Error> (Failed)
pub struct Forwarder<Req>;                               // Clone + Send + Sync
pub fn forwarder<Req: Send + 'static>(event_loop: &EventLoop, handler: impl FnMut(Req) + 'static)
    -> io::Result<(Forwarder<Req>, Registration)>;
impl<Req: Send + 'static> Forwarder<Req> {
    pub fn send(&self, request: Req) -> Result<(), Req>;
    pub async fn call<T: Send + 'static>(&self, make: impl FnOnce(Reply<T>) -> Req) -> Result<T, Canceled>;
}

// testing.rs (feature "testing")
pub struct PrivateBus;                                   // killed on drop
impl PrivateBus {
    pub fn start(tag: &str) -> Option<PrivateBus>;       // None + "skipped: dbus-daemon not found"
    pub fn address(&self) -> &str;
    pub async fn connect(&self) -> Result<Bus, Error>;
    pub fn blocking_connection(&self) -> Result<zbus::blocking::Connection, Error>;
}
```

## 5. Semantics in addition to the doc comments

- **Names.** `NameWatch` emits a change only when the owner changes (the
  first answer with an owner is a change from `None`). `NamespaceWatch`
  filters `ListNames` with the same rule as `arg0namespace` (`a.b` covers
  `a.b` and `a.b.*`, not `a.bc`). Both watches read their
  `NameOwnerChanged` stream into a buffer of their own while their
  `ListNames` and `GetNameOwner` calls are in flight and apply it after the
  answers (zbus stops reading a connection once a stream holds 64
  messages, which would also hold back those replies), so any number of
  owner changes during the start cannot stall the connection.
  `OwnedName::request` maps
  `RequestName`'s reply 1 and 4 to `Owner`, 2 to `Queued`, 3 to
  `Unavailable`; `NameAcquired` → `Owner`; `NameLost` → `Queued`, or
  `Unavailable` with `do_not_queue`. Names are requested with raw
  `RequestName` calls (zbus's own name bookkeeping is not used); zbus's
  object server answers calls addressed to any of the connection's names.
- **Property cache.** `GetAll` loads (one `reset` change listing every
  property before and after); `PropertiesChanged` updates (a change lists
  the properties whose value differs; invalidated ones are fetched with
  `Get` first, a property that cannot be read any more is removed). With a
  well-known destination the owner is watched: a new owner reloads (reset),
  no owner clears (reset, `is_loaded` false), an owner appearing while not
  loaded and no load running loads.
- **Senders and order** (review of batch 3). A signal with a destination
  reaches that connection whatever its match rules say, and zbus compares a
  rule's sender with a message only for unique names (it parses
  `org.freedesktop.DBus` as one). `SignalWatch`, `PropertyCache` and
  `ObjectManager` therefore follow the owner of a well-known sender (or
  destination) in receive order and drop messages from anyone else. The
  cache and the manager read their streams without pause (zbus holds 64
  messages per rule and its socket reader stops when one is full) and
  work through signals, owner changes and loads in receive order; a signal
  received before a load's reply, or before the reply of an invalidated
  property's `Get`, does not overwrite what that reply brought.
- **Object manager.** As the cache, for `GetManagedObjects` and
  `InterfacesAdded`/`InterfacesRemoved`; `PropertiesChanged` of any object
  below the manager's path (`path_namespace`, none for `/`) updates the
  managed object's interface when it is known. `Removed` lists only the
  interfaces that were there; an object without interfaces is dropped.
- **Serving.** zbus's `Interface` objects must be `Send + Sync` and their
  method futures `Send`; they keep no `Rc` state. The pattern: the
  interface holds a `Forwarder<Request>`, its methods `call` the main-thread
  handler and await the `Reply`; its property getters read a snapshot the
  service writes with `Served::update`, followed by the generated
  `<property>_changed(emitter)` and signal emitters on `Served::emitter`.
  The handler runs one loop iteration after the request at the earliest, in
  order. `Served::new` returns once the object server dispatches method
  calls: `ObjectServer::at` returns when the interface is registered, but
  the dispatch task subscribes to the method calls only when it first runs
  on the connection's executor, and a call the connection read before that
  was lost (its caller waits for a reply that never comes; a polkit agent is
  called the moment polkitd answers its registration, and the dialog test
  lost the first call in about one run in twenty). `new` therefore sends
  `Peer.Ping` to the connection's own unique name, which the object server
  answers on any path, until it is answered (a probe that is read too early
  is lost too: it is sent again every 50 ms, at most 100 times, then
  `warn`). A self call right after `new` is answered in every round of
  `tests/dbus.rs`' `a_call_right_after_served_new_is_answered`; without the
  wait most rounds lose it.

## 6. Tests and where their expectations come from

All against a private `dbus-daemon` (`testing::PrivateBus`: a session-type
configuration written by the test, EXTERNAL auth, everything ownable, no
service directories so nothing is activated; `env_clear` with `PATH` only;
socket in a `ShortTempDir`; killed on drop). Fake services use zbus's
blocking API with its own executor thread. Every wait is bounded (20 s).
Expectations are the D-Bus Specification's rules and dbus-daemon's
behaviour:

- `tests/dbus.rs` (8 tests): unique names `:1.n`, `Peer.Ping` on the daemon,
  an error reply keeps its name (`ServiceUnknown`); `NameWatch` silent
  without an owner, changes on `RequestName`/`ReleaseName` by another
  connection, a late watch reports the owner; `NamespaceWatch` lists a name
  that existed before, ignores `org.hypertk.PlayersElsewhere`, follows
  appearance and a dropped connection, in order; `OwnedName` with
  `allow_replacement` → replaced by `ReplaceExisting` → `Queued` → owner
  again when the other releases; `do_not_queue` → `Unavailable`; queued
  behind an owner → `Queued`; drop and `release` free the name;
  `PropertyCache` loads (reset with both names), follows a changed value
  (`emits_changed_signal` true) and an invalidated one (`invalidates`),
  clears when the service releases its name and reloads when it takes it
  again; `ObjectManager` loads, follows an added object
  (`InterfacesAdded`), property changes of managed objects (changed and
  invalidated), a removed object (`InterfacesRemoved`); a served interface
  forwards a call to the main thread (the handler asserts the thread) and
  returns its reply, a property snapshot update reaches another
  connection's cache, a signal reaches a `SignalWatch` added before it was
  sent, a removed interface answers `UnknownObject`/`UnknownInterface`.
- `tests/shared_bus.rs` (`harness = false`, sets
  `DBUS_SESSION_BUS_ADDRESS` while single-threaded): two concurrent
  `Bus::session()` calls share one connection; a third call while one handle
  lives gets it too; after the last handle a new connection (a new unique
  name).
- Unit tests: `arg0namespace` matching, `RequestName` flag values, a
  forwarded call answered and a dropped `Reply` canceled, `Forwarder` and
  `Reply` are `Send + Sync`.

## 7. For the services of batch 3 and later

- Constructors take `&Bus` (system services the system bus, the shell
  passes `Bus::system().await?`); tests pass a second `PrivateBus` as the
  system bus.
- Use `PropertyCache` for any object whose service emits
  `PropertiesChanged`; for objects that do not (StatusNotifierItems), call
  `refresh` or `Get` on their own signals.
- Fakes of system services in tests: `zbus::blocking` connections with
  `serve_at` and `name`, on the test thread or a worker; for a fake that
  must react to the code under test, its interface methods run on zbus's
  executor thread of the blocking connection.
