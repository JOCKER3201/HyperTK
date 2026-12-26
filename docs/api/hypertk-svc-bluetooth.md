# `hypertk-svc-bluetooth`: the binding contract (batch 4)

Version 0.0.1. Binding as `docs/API.md` section 2 says: implement exactly
the public items of `crates/svc-bluetooth/src` (listed in section 4);
their doc comments, each module's documentation included, are part of
this contract. Where something cannot work as written, implement the
closest working form, keep every dependant compiling (hyper-shell-rust
too), and report it under `contract_issues`.

## 1. What it is

BlueZ over D-Bus for the shell: adapters and devices with everything the
QML shell reads from Quickshell's `Bluetooth` (`BluetoothTile.qml`,
`QuickSettingsModel.qml`, `TileDetails.qml`: `Bluetooth.defaultAdapter`,
`adapter.enabled` read and written, `adapter.discovering` written,
`adapter.devices`; a device's `name`, `connected`, `paired`, `bonded`,
`pairing`, `state` (`Connecting`), `batteryAvailable`, `battery`, `icon`,
`connect()`, `disconnect()`, `pair()`), the rest of BlueZ's adapter and
device properties and methods a settings page needs, and a pairing agent
whose questions go to a prompt callback.

| QML (Quickshell) | here |
|---|---|
| `Bluetooth.defaultAdapter` | `Bluetooth::default_adapter()` |
| `adapter.enabled` (= `Powered`), `adapter.enabled = x` | `Adapter::powered`, `set_powered` |
| `adapter.discovering = true/false` | `start_discovery`, `stop_discovery`; `Adapter::discovering` |
| `adapter.devices` | `adapter_devices(adapter)` |
| `device.name` (= `Alias`), `deviceName` (= `Name`), `icon`, `address` | `BluetoothDevice::{alias, name, icon, address}` |
| `connected`, `paired`, `bonded`, `trusted`, `blocked` | the same fields |
| `state` (`Connecting`, `Disconnecting`), `pairing` | `BluetoothDevice::{state, pairing}` (local, see `bluez.rs`) |
| `batteryAvailable`, `battery` (0 to 1) | `battery_percentage.is_some()`, `battery()` |
| `connect()`, `disconnect()`, `pair()`, `cancelPair()`, `forget()`, `trusted = x` | `connect`, `disconnect`, `pair`, `cancel_pairing`, `remove_device`, `set_trusted` |

Dependencies (as the contract phase wrote them; the build agent of the crate owns its manifest from here on (one write of the complete file per change; only dependencies already in `[workspace.dependencies]`, a missing one is reported under `missing_crates`; the root manifest stays the architect's)): `hypertk-core`, `hypertk-dbus`, `zbus`,
`futures-lite`, `log`; dev: `hypertk-dbus` (feature `testing`),
`async-io`. `#![deny(unsafe_code)]`. No dependency on the `hypertk` crate.
Threading and pattern as batch 3 (`docs/api/hypertk-svc-system.md`
section 1) and `docs/api/hypertk-svc-network.md` section 1: `!Send`
objects on a `&Bus`, getters, `subscribe`, the local executor;
`hypertk_dbus::ObjectManager` for BlueZ's objects, `Served` + `Forwarder` +
`SenderGate` for the agent, `Secret` for PIN codes.

## 2. Ownership for the build phase

One agent, slug `svc-bluetooth-polkit`, owns this crate (and
`hypertk-svc-polkit`), every file but `lib.rs` (final), the manifest included.
Private submodules go into a module's own directory. Stubs start with
`#![allow(unused_variables, dead_code)]`; the owner removes it.

| files | contents |
|---|---|
| `src/error.rs` | `Error` (final) |
| `src/bluez.rs` | `Bluetooth`, `Adapter`, `BluetoothDevice`, the states, `BluetoothChange` |
| `src/agent.rs` | `PairingAgent`, `PairingRequest`, `PairingKind`, `AgentOptions`, `AgentEvent` |
| `tests/*.rs`, `tests/support/` | the tests of section 6 and the fake BlueZ |

## 3. Interfaces and their sources

| what | bus, name, path | written from |
|---|---|---|
| objects | system, `org.bluez`, `org.freedesktop.DBus.ObjectManager` at `/` | D-Bus Specification; BlueZ's documentation of its object tree |
| adapters | `/org/bluez/hciN`: `org.bluez.Adapter1` | BlueZ 5.88 `doc/org.bluez.Adapter.rst` |
| devices | `/org/bluez/hciN/dev_XX_XX_XX_XX_XX_XX`: `org.bluez.Device1`, `org.bluez.Battery1` | `doc/org.bluez.Device.rst`, `doc/org.bluez.Battery.rst` |
| agent manager | `/org/bluez`: `org.bluez.AgentManager1` | `doc/org.bluez.AgentManager.rst` |
| agent | served by us: `org.bluez.Agent1` at `AgentOptions::path` | `doc/org.bluez.Agent.rst` |
| Quickshell's `Bluetooth` | | Quickshell 0.3.2's documentation and observed behaviour (LGPL, not translated): default adapter = the first, local connecting/pairing states |

BlueZ is GPL/LGPL: only its `doc/org.bluez.*.rst` D-Bus API descriptions
are read; no BlueZ code.

## 4. Public items

Generated from the stubs; the stubs and their doc comments are
authoritative. `Secret` and `SenderGate` come from `hypertk-dbus`
(`docs/api/hypertk-svc-network.md` section 4 lists them).

```rust
// crates/svc-bluetooth/src/lib.rs
pub mod agent;
pub mod bluez;
pub mod error;
pub use hypertk_core::Subscription;
pub use hypertk_dbus::{Bus, Secret};
pub use agent::{ AgentCapability, AgentEvent, AgentOptions, PairingAgent, PairingKind, PairingRequest, };
pub use bluez::{ Adapter, AdapterPowerState, Bluetooth, BluetoothChange, BluetoothDevice, DeviceState, };
pub use error::Error;

// crates/svc-bluetooth/src/error.rs
#[derive(Clone, Debug)]
pub enum Error {
    Dbus(hypertk_dbus::Error),
    Unavailable,
    NotFound(String),
    InvalidArgument(String),
}

// crates/svc-bluetooth/src/bluez.rs
pub const BLUEZ_BUS_NAME: &str = "org.bluez";
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum AdapterPowerState {
    On,
    Off,
    TurningOn,
    TurningOff,
    Blocked,
}
impl AdapterPowerState {
    pub fn parse(text: &str, powered: bool) -> AdapterPowerState;
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adapter {
    pub path: String,
    pub id: String,
    pub address: String,
    pub address_type: String,
    pub name: String,
    pub alias: String,
    pub class: u32,
    pub powered: bool,
    pub power_state: AdapterPowerState,
    pub discoverable: bool,
    pub discoverable_timeout: u32,
    pub pairable: bool,
    pub pairable_timeout: u32,
    pub discovering: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum DeviceState {
    Disconnected,
    Connecting,
    Connected,
    Disconnecting,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BluetoothDevice {
    pub path: String,
    pub adapter: String,
    pub address: String,
    pub address_type: String,
    pub name: Option<String>,
    pub alias: String,
    pub icon: Option<String>,
    pub class: Option<u32>,
    pub appearance: Option<u16>,
    pub uuids: Vec<String>,
    pub paired: bool,
    pub bonded: bool,
    pub trusted: bool,
    pub blocked: bool,
    pub connected: bool,
    pub legacy_pairing: bool,
    pub rssi: Option<i16>,
    pub battery_percentage: Option<u8>,
    pub state: DeviceState,
    pub pairing: bool,
}
impl BluetoothDevice {
    pub fn battery(&self) -> Option<f64>;
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BluetoothChange {
    Available(bool),
    AdapterAdded(String),
    AdapterRemoved(String),
    Adapter(String),
    DefaultAdapter(Option<String>),
    DeviceAdded(String),
    DeviceRemoved(String),
    Device(String),
}
#[derive(Clone)]
pub struct Bluetooth { /* private */ }
impl Bluetooth {
    pub fn new(system: &Bus) -> Result<Bluetooth, Error>;
    pub fn is_available(&self) -> bool;
    pub fn adapters(&self) -> Vec<Adapter>;
    pub fn default_adapter(&self) -> Option<Adapter>;
    pub fn adapter(&self, path: &str) -> Option<Adapter>;
    pub fn devices(&self) -> Vec<BluetoothDevice>;
    pub fn adapter_devices(&self, adapter: &str) -> Vec<BluetoothDevice>;
    pub fn device(&self, path: &str) -> Option<BluetoothDevice>;
    pub async fn set_powered(&self, adapter: &str, powered: bool) -> Result<(), Error>;
    pub async fn set_discoverable(&self, adapter: &str, discoverable: bool) -> Result<(), Error>;
    pub async fn set_discoverable_timeout(&self, adapter: &str, seconds: u32) -> Result<(), Error>;
    pub async fn set_pairable(&self, adapter: &str, pairable: bool) -> Result<(), Error>;
    pub async fn set_pairable_timeout(&self, adapter: &str, seconds: u32) -> Result<(), Error>;
    pub async fn set_adapter_alias(&self, adapter: &str, alias: &str) -> Result<(), Error>;
    pub async fn start_discovery(&self, adapter: &str) -> Result<(), Error>;
    pub async fn stop_discovery(&self, adapter: &str) -> Result<(), Error>;
    pub async fn connect(&self, device: &str) -> Result<(), Error>;
    pub async fn disconnect(&self, device: &str) -> Result<(), Error>;
    pub async fn pair(&self, device: &str) -> Result<(), Error>;
    pub async fn cancel_pairing(&self, device: &str) -> Result<(), Error>;
    pub async fn remove_device(&self, device: &str) -> Result<(), Error>;
    pub async fn set_trusted(&self, device: &str, trusted: bool) -> Result<(), Error>;
    pub async fn set_blocked(&self, device: &str, blocked: bool) -> Result<(), Error>;
    pub async fn set_device_alias(&self, device: &str, alias: &str) -> Result<(), Error>;
    pub fn subscribe(&self, callback: impl FnMut(&BluetoothChange) + 'static) -> Subscription;
}

// crates/svc-bluetooth/src/agent.rs
pub const DEFAULT_AGENT_PATH: &str = "/org/hypertk/bluetooth/agent";
pub const ERROR_REJECTED: &str = "org.bluez.Error.Rejected";
pub const ERROR_CANCELED: &str = "org.bluez.Error.Canceled";
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum AgentCapability {
    DisplayOnly,
    DisplayYesNo,
    KeyboardOnly,
    NoInputNoOutput,
    KeyboardDisplay,
}
impl AgentCapability {
    pub fn as_str(self) -> &'static str;
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentOptions {
    pub path: String,
    pub capability: AgentCapability,
    pub request_default: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairingKind {
    RequestPinCode,
    DisplayPinCode { pincode: String },
    RequestPasskey,
    DisplayPasskey { passkey: u32, entered: u16 },
    RequestConfirmation { passkey: u32 },
    RequestAuthorization,
    AuthorizeService { uuid: String },
}
impl PairingKind {
    pub fn passkey_text(&self) -> Option<String>;
}
pub struct PairingRequest { /* private */ }
impl PairingRequest {
    pub fn device(&self) -> &str;
    pub fn kind(&self) -> &PairingKind;
    pub fn accept(self);
    pub fn reject(self);
    pub fn cancel(self);
    pub fn reply_pin_code(self, pin: Secret) -> Result<(), (PairingRequest, Error)>;
    pub fn reply_passkey(self, passkey: u32) -> Result<(), (PairingRequest, Error)>;
    pub fn is_canceled(&self) -> bool;
    pub fn on_cancel(&self, callback: impl FnOnce() + 'static);
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentEvent {
    Registered(String),
    Unregistered,
    RegistrationFailed(String),
}
pub struct PairingAgent { /* private */ }
impl PairingAgent {
    pub async fn register(system: &Bus, options: AgentOptions, prompt: impl FnMut(PairingRequest) + 'static) -> Result<PairingAgent, Error>;
    pub fn is_registered(&self) -> bool;
    pub fn subscribe(&self, callback: impl FnMut(&AgentEvent) + 'static) -> Subscription;
}
```

## 5. Semantics beyond the doc comments

- **Objects.** An object with `org.bluez.Adapter1` is an adapter; with
  `org.bluez.Device1` a device (its `Adapter` property names the
  adapter); `org.bluez.Battery1` on a device object fills
  `battery_percentage` (and its removal clears it). Interfaces added to an
  existing object (Battery1 appearing after a connect) are `Device(path)`
  changes. Snapshots are built from the `ObjectManager` cache.
- **Order.** Adapters and devices sorted by path, with the numbers in
  `hciN` compared numerically (`hci2` before `hci10`); devices of an
  adapter in path order. `default_adapter` is the first adapter;
  `DefaultAdapter(..)` is emitted when it changes (first adapter added,
  removed, replaced).
- **Events of a load.** The first load (and every load after bluetoothd came
  back) is announced by `Available(true)` alone; the lists are then
  readable. bluetoothd leaving is announced by `DeviceRemoved` for each
  device, `AdapterRemoved` for each adapter, `DefaultAdapter(None)` when
  there was one, then `Available(false)`. A reload that finds bluetoothd
  loaded already (`ObjectManager::refresh`) announces what was added and
  removed, the default adapter's change, and `Adapter`/`Device` for the
  rest.
- **Property writes** go through `org.freedesktop.DBus.Properties.Set`
  (`PropertyCache::set` or a direct call) and return BlueZ's reply; the new
  value arrives as `PropertiesChanged` (no local update before it).
- **Local states** (`bluez.rs` docs): `state` and `pairing` change at the
  call and at its reply, each time with `Device(path)`; a reply error
  restores the state from `Connected`. After a *successful* `Connect`,
  `Disconnect` or `Pair` reply the local state is kept (for at most
  250 ms) until the cached `Connected` or `Paired` shows the new value, so
  that the state never falls back to the old value between the reply and
  its `PropertiesChanged` (the two reach the code through different
  tasks). A call that is dropped before its reply gives the state back.
- **Agent requests** (`agent.rs` docs). The interface object is `Send +
  Sync` and forwards each call to the main thread; one request is pending
  at a time per BlueZ's protocol (a new request while one is pending
  cancels the old one: its `on_cancel` runs and its call gets
  `org.bluez.Error.Canceled`; the prompt callback receives the new request
  before the old one's `on_cancel` callbacks run, so a shell can update a
  shown `DisplayPasskey` in place when only `entered` changed). Display requests are answered at once and
  stay current until `Cancel` or the next request. PINs are `Secret`s;
  nothing secret is logged. The PIN code of `RequestPinCode`'s reply is a
  string sharing one buffer with a guard; the loop's thread overwrites the
  buffer once zbus has encoded the reply and let go of it (tried every
  25 ms, 40 times; later by the next answer's sweep or when the agent
  goes). The reply message's buffers inside zbus are out of reach.
- **Re-registration.** `org.bluez` getting a new owner → `RegisterAgent`
  and (with `request_default`) `RequestDefaultAgent` again;
  `Registered(unique name)` after both succeeded; a failure →
  `RegistrationFailed(text)`. `Release()` → `Unregistered`; no new
  registration until the next owner change.

## 6. Tests and where their expectations come from

Against **a fake BlueZ** on a private bus standing in for the system bus
(`hypertk_dbus::testing::PrivateBus`; the real system bus, bluetoothd
and the machine's adapters are never touched). The fake
(`tests/support/fake_bluez.rs`) is a zbus blocking connection owning
`org.bluez`, serving `zbus::fdo::ObjectManager` at `/`, `AgentManager1` at
`/org/bluez`, adapters and devices written from the `.rst` descriptions
(property names, types, method signatures, error names), recording every
call. Bounded waits (20 s).

Fixture: `hci0` (`Address` `00:1A:7D:DA:71:13`, `Name` "host",
`Alias` "host", `Powered` true, `PowerState` "on", `Discoverable` false,
`DiscoverableTimeout` 180, `Pairable` true, `PairableTimeout` 0,
`Discovering` false, `Class` 0x6c010c); `hci1` (`Powered` false, no
`PowerState`); devices under `hci0`: `dev_AA_BB_CC_DD_EE_01` (`Name`
"WH-1000XM4", `Alias` "Headphones", `Icon` "audio-headset", `Class`
0x240404, `Paired` true, `Bonded` true, `Trusted` true, `Connected` true,
`Battery1.Percentage` 70), `dev_AA_BB_CC_DD_EE_02` (`Alias`
"AA-BB-CC-DD-EE-02", no `Name`, `RSSI` -60, not paired), and
`dev_AA_BB_CC_DD_EE_03` (`Name` "Keyboard K380", `Icon` "input-keyboard",
paired, not connected).

Expectations (sources in brackets):

- **Loading** [`Adapter.rst`, `Device.rst`, `Battery.rst`]: `adapters()`
  [hci0, hci1], ids "hci0"/"hci1"; hci0's fields as above, `power_state`
  `On`; hci1 `power_state` `Off` from `Powered` (property absent);
  `default_adapter()` hci0; `adapter_devices(hci0)` the three devices in
  path order; device 01 `alias` "Headphones", `name` Some("WH-1000XM4"),
  `battery()` 0.7; device 02 `name` None, `rssi` Some(-60);
  `PowerState` values "off-enabling" → `TurningOn`, "on-disabling" →
  `TurningOff`, "off-blocked" → `Blocked` (unit) [`Adapter.rst`'s list].
- **Changes**: `PropertiesChanged` of hci0 `Powered` false →
  `Adapter(hci0)` and `powered` false; device 03 `Connected` true →
  `Device(03)`; Battery1 added on 03 → `Device(03)` and a battery;
  device added (`InterfacesAdded`) → `DeviceAdded`; removed →
  `DeviceRemoved`; hci0 removed → `AdapterRemoved`, `DefaultAdapter(Some(hci1))`;
  the fake releasing `org.bluez` → `Available(false)`, empty lists.
- **Methods** [method and property signatures of the `.rst` files]:
  `set_powered(hci0, false)` → `Properties.Set("org.bluez.Adapter1",
  "Powered", <false>)`; likewise `Discoverable`, `DiscoverableTimeout`,
  `Pairable`, `PairableTimeout`, `Alias`; `start_discovery(hci0)` /
  `stop_discovery` → `StartDiscovery()` / `StopDiscovery()`;
  `connect(02)` → `Connect()` and, while the fake delays its reply 200 ms,
  `device(02).state` is `Connecting`, then `Connected` after the fake
  sets `Connected` true and replies; `disconnect(01)` → `Disconnecting`
  then `Disconnected`; a `Connect` answered with
  `org.bluez.Error.Failed` → `Err(Dbus)` keeping the name, state back to
  `Disconnected`; `pair(02)` → `Pair()`, `pairing` true until the reply;
  `cancel_pairing(02)` → `CancelPairing()`; `remove_device(03)` →
  `RemoveDevice(03)` on hci0; `set_trusted(02, true)` → `Set("Trusted",
  true)`; `set_blocked`, `set_device_alias` likewise; an unknown path →
  `NotFound`.
- **Agent** [`Agent.rst`, `AgentManager.rst`]: `register` (default
  options) → the fake records `RegisterAgent("/org/hypertk/bluetooth/agent",
  "KeyboardDisplay")` then `RequestDefaultAgent(same path)` from the
  agent's unique name; `Registered`. From the connection owning
  `org.bluez` the fake calls: `RequestPinCode(02)` →
  `PairingKind::RequestPinCode`, `reply_pin_code("1234")` → reply "1234";
  `reply_pin_code("")` and a 17-character PIN → `Err` with the request
  back; `RequestPasskey(02)` → `reply_passkey(123456)` → reply 123456u,
  `reply_passkey(1_000_000)` → `Err`; `RequestConfirmation(02, 4321)` →
  `passkey_text()` "004321", `accept()` → empty reply, `reject()` →
  `org.bluez.Error.Rejected`; `RequestAuthorization(02)` → a dropped
  request → `org.bluez.Error.Canceled`; `AuthorizeService(01,
  "0000110b-0000-1000-8000-00805f9b34fb")` → `uuid` given, `accept()`;
  `DisplayPasskey(02, 7, 3)` → the call is answered before the prompt's
  request is answered, `passkey_text()` "000007", then `Cancel()` →
  `on_cancel` runs; `DisplayPasskey(02, 7, 3)` followed by
  `DisplayPasskey(02, 7, 4)` → the prompt receives the second request
  (`entered` 4) before the first request's `on_cancel` runs (the order
  this contract's section 5 fixes); `RequestPinCode` pending then `Cancel()` →
  `on_cancel`, reply `org.bluez.Error.Canceled`, a later
  `reply_pin_code` ignored; `Release()` → `Unregistered`. A call from an
  unrelated connection → `org.freedesktop.DBus.Error.AccessDenied`, no
  prompt. The fake leaving and a new owner → `RegisterAgent` and
  `RequestDefaultAgent` recorded again. Dropping the agent →
  `UnregisterAgent(path)` recorded. `AgentOptions { request_default:
  false, capability: DisplayYesNo }` → `RegisterAgent(path,
  "DisplayYesNo")` only.

## 7. Build-phase notes (the `svc-bluetooth-polkit` agent)

- **`PairingAgent::register`** waits (at most 5 s) for the bus's first answer
  about `org.bluez` before it serves the interface, so that the sender gate
  knows the owner from the first call and the first `Registered` event comes
  after `register` returned (a subscriber added right after it sees it).
  The registration itself runs on the loop afterwards.
- **Errors of the agent's methods** are built by hand: the `DBusError`
  derive would name a wrapped `zbus::Error` `org.freedesktop.zbus.Error`
  and lose `org.freedesktop.DBus.Error.AccessDenied`.
- **A request that ends** (answered, dismissed, dropped or cancelled) never
  runs its `on_cancel` callbacks later; `accept`, `reject` and `cancel` of a
  display request only mark it seen. bluetoothd leaving, `Release` and
  dropping the agent cancel the current request like `Cancel` does.
- **Battery1** on a device object fills the battery; component battery
  objects below a device (experimental in BlueZ) are not devices and are
  ignored.
- **Tests:** `tests/bluez.rs` (10) and `tests/pairing.rs` (15) with the fake
  in `tests/support/fake_bluez.rs` (a raw message handler: absent
  properties, delayed replies, injected errors, every call recorded with
  its sender), plus unit tests in the library.

**Done** (the `svc-bluetooth-polkit` agent, for this crate): builds, tests
pass, clippy `-D warnings`, the glibc check, and `cargo check --offline
--workspace --all-targets` in HyperTK and hyper-shell-rust.
