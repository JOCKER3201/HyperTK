# `hypertk-pipewire`: the binding contract (batch 4)

Version 0.0.1. Binding as `docs/API.md` section 2 says: implement exactly
the public items of `crates/pipewire/src` (listed in section 5); their doc
comments, each module's documentation included, are part of this
contract. Where something cannot work as written, implement the closest
working form, keep every dependant compiling (hyper-shell-rust too), and
report it under `contract_issues`.

(ARCHITECTURE.md section 3 calls this crate `hypertk-svc-pipewire`; it is
`hypertk-pipewire`, crates/pipewire, because its protocol layer is a
general PipeWire client, not only a shell service.)

## 1. What it is

A PipeWire client written in Rust, in two layers:

- **The protocol layer**, ported from PipeWire 1.6.12 (MIT): SPA PODs,
  the socket and framing of the native protocol (version 3, with
  footers), the marshalling of the methods and events a client uses, the
  core, the registry, and proxies for nodes, devices, ports, links,
  clients and the metadata.
- **The audio model**, HyperTK's: audio sinks, sources and streams with
  names, descriptions, media class, application name and icon; volume and
  mute through `Props` with the cubic curve, or the device's `Route` for
  hardware nodes; the default sink and source from the `default` metadata
  and setting them; links and the streams that capture from a source. It
  gives what the QML shell reads from Quickshell's `Pipewire`
  (`Core/js/audioDevices.js` (P0), `Modules/Osd/Osd.qml`,
  `Modules/Shade/Tiles/AudioOutputTile.qml`, `AudioInputTile.qml`,
  `AudioDeviceDetails.qml`, `MicAccessTile.qml`, `QuickSettingsModel.qml`,
  `Core/ScreenRecorder.qml`):

| QML (Quickshell) | here |
|---|---|
| `Pipewire.nodes` (`name`, `description`, `nickname`, `properties`, `isSink`, `isStream`, `audio`) | `Audio::nodes()`, `AudioNode` (`is_sink()`, `is_stream()`, `volume`) |
| `Pipewire.defaultAudioSink` / `Source` | `default_sink()` / `default_source()` |
| `Pipewire.preferredDefaultAudioSink = node` | `set_default_sink(&node.name)`; read back: `configured_sink()` |
| `node.ready`, `PwObjectTracker` | `AudioNode::ready` (every tracked node is bound; no tracker needed) |
| `audio.volume` (read, write), `audio.volumes`, `audio.channels`, `audio.muted` (read, write) | `NodeVolume::volume()`, `set_volume`, `channel_volumes`, `channels`, `muted`, `set_muted` |
| `node.name` for `wf-recorder`'s audio device | `AudioNode::name` |
| (mic indicator) | `recording_streams()`, `capture_streams(source)` |

Dependencies (final for the build phase: two agents share the crate, so
`crates/pipewire/Cargo.toml` stays the architect's; a change is a
contract issue): `hypertk-core` (the loop, `Subscription`), `rustix`
(sockets with `SCM_RIGHTS`, `fcntl`), `serde_json` (the metadata's JSON
values), `log`; dev: `futures-lite`. `#![deny(unsafe_op_in_unsafe_fn)]`;
`unsafe` only where the system demands it (none is expected: rustix's
`sendmsg`/`recvmsg` with ancillary buffers are safe), each block with
`// SAFETY:`. No `libc`, no libpipewire, no dependency on the `hypertk`
crate or on D-Bus.

## 2. Where the protocol runs, and why

On the thread of the `hypertk_core::EventLoop` that is current when the
`Core` connects (the shell's main thread): the socket is non-blocking and
registered with `EventLoop::add_fd` (`READABLE` always, `WRITABLE` while
the output queue is not empty); the fd callback reads, splits messages,
demarshals them and calls the proxies' subscribers directly; methods
write at once (queueing what the socket does not take); futures
(`Core::sync`) complete from the callback and are polled by the loop's
local executor.

Not a worker thread, because: every consumer (the audio model, the
toolkit's properties) lives on the loop's thread, so a worker would add a
channel hop per event and locks around the proxies' state; the traffic is
small (registry globals, infos, a few params, metadata) and parsing a
message costs microseconds; nothing in the protocol blocks (the only
waits are for the socket, which the loop does). The same reasoning puts
the Wayland connection on the loop (ARCHITECTURE.md section 4). Audio
data (streams with buffers) is out of scope; a future stream API would
put its realtime processing on its own thread, as libpipewire's data loop
does.

## 3. Ownership for the build phase and the interface between the owners

`lib.rs` and the manifest are final (written here). Two agents:

| agent | files | tests |
|---|---|---|
| `pipewire-protocol` | `src/error.rs`, `src/pod.rs`, `src/spa.rs`, `src/properties.rs`, `src/connection.rs`, `src/protocol.rs`, `src/remote.rs`, `src/proxy.rs`, and private submodules in `src/pod/`, `src/connection/`, `src/remote/`, `src/proxy/` | `tests/protocol_*.rs`, `tests/protocol_support/` |
| `pipewire-audio` | `src/audio.rs`, `src/volume.rs`, and private submodules in `src/audio/` | `tests/audio_*.rs`, `tests/audio_support/` |

Stubs start with `#![allow(unused_variables, dead_code)]`; each owner
removes it from its files. `properties.rs` is implemented already (small
and needed by both); `pipewire-protocol` owns it.

**The interface between them is the crate's public protocol API**, as the
stubs fix it: `pipewire-audio` uses only `Core` (`registry`, `sync`,
`subscribe`, `is_connected`), `Registry` (`globals`, `global`,
`is_synced`, `subscribe`, `bind_node`, `bind_device`, `bind_link`,
`bind_metadata`), `Node`/`Device` (`id`, `info`, `subscribe_params`,
`set_param`, `subscribe`), `Link` (`info`, `subscribe`), `Metadata`
(`name`, `properties`, `property`, `set_property`, `subscribe`), `Pod`,
`PodObject`, `PodArray` and their accessors, `spa`'s constants,
`Properties`, `Error`. Nothing crate-private crosses the line; neither
agent edits the other's files. While the protocol layer is not working
yet, `pipewire-audio` writes its unit tests (volume curve, kinds, route
rule, POD shapes, JSON values) and codes the integration tests against
the contract; they pass once the protocol layer lands (retry later, never
edit the other's files). The test support for a private daemon is shared
by copy, not by file: each side has its own `*_support/` module (section
7 gives the configuration both use).

## 4. Sources

| what | upstream (PipeWire 1.6.12, MIT) |
|---|---|
| POD layout, builder, parser | `spa/include/spa/pod/pod.h`, `builder.h`, `parser.h`, `iter.h` |
| types, params, keys | `spa/include/spa/utils/type.h`, `utils/defs.h`, `param/param.h`, `param/props.h`, `param/route.h`, `param/audio/raw.h` |
| dict on the wire | `spa/include/spa/utils/dict.h`; the dict marshalling of `protocol-native.c` |
| socket lookup | `src/modules/module-protocol-native/local-socket.c` (`get_remote`, `get_runtime_dir`, `try_connect_name`) |
| framing, fds, seq | `src/modules/module-protocol-native/connection.c` |
| footers (registry generation) | `src/modules/module-protocol-native/protocol-footer.c`, `.h` |
| marshalling | `src/modules/module-protocol-native/protocol-native.c`; metadata: `src/modules/module-metadata/protocol-native.c` |
| interfaces, opcodes, versions, change masks, infos | `src/pipewire/core.h`, `client.h`, `node.h`, `device.h`, `port.h`, `link.h`, `extensions/metadata.h`, `introspect.c` (info merges), `core.c` and `proxy.c` (ids, destroy, remove_id), `context.c` (connect: hello, client properties), `impl-metadata.c` (metadata event semantics) |
| audio model behaviour | Quickshell 0.3.2's documentation and observed behaviour (LGPL, never translated): node classes, `isSink`/`isStream`, the cubic volume (`cbrt` of the linear value), `setAverageVolume`'s proportional scaling, route control for nodes with `device.id` and `card.profile.device`, the `default` metadata keys and the JSON value written; WirePlumber's and `wpctl`'s documented behaviour (cubic scale, `set-default` writes `default.configured.*`) |
| expectations in tests | the system's own tools on a private daemon: `pw-dump`, `pw-metadata`, `pw-link`, `pw-cli` |

Ported files start with their origin header (ARCHITECTURE.md section 17,
`LICENSES/MIT-pipewire.txt`; the stubs carry them); `NOTICE` lists
PipeWire.

## 5. Public items

Generated from the stubs; the stubs and their doc comments are
authoritative.

```rust
// crates/pipewire/src/lib.rs
pub mod connection;
pub mod error;
pub mod pod;
pub mod properties;
pub mod proxy;
pub mod remote;
pub mod spa;
pub mod audio;
pub mod volume;
pub use hypertk_core::Subscription;
pub use audio::{ Audio, AudioChange, AudioLink, AudioNode, DefaultNodes, NodeKind, NodeVolume, RouteInfo, VolumeControl, };
pub use connection::{ConnectOptions, socket_candidates};
pub use error::Error;
pub use pod::{ Pod, PodArray, PodBuilder, PodChoice, PodControl, PodError, PodObject, PodParser, PodProperty, PodSequence, };
pub use properties::Properties;
pub use proxy::{ Client, ClientEvent, ClientInfo, Device, DeviceEvent, DeviceInfo, Link, LinkEvent, LinkInfo, LinkState, Metadata, MetadataEvent, MetadataProperty, Node, NodeEvent, NodeInfo, NodeState, ParamInfo, Port, PortEvent, PortInfo, };
pub use remote::{Core, CoreEvent, CoreInfo, Global, ObjectType, Registry, RegistryEvent};
pub use spa::{AudioChannel, Direction};

// crates/pipewire/src/error.rs
#[derive(Clone, Debug)]
pub enum Error {
    Io(Arc<std::io::Error>),
    NoDaemon(Arc<std::io::Error>),
    Protocol(String),
    Pod(PodError),
    Remote {
        id: u32,
        seq: i32,
        res: i32,
        message: String,
        },
    Disconnected,
    NotFound(u32),
    NoMetadata,
}

// crates/pipewire/src/pod.rs
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PodError {
    Truncated,
    Invalid(String),
    UnexpectedType { expected: u32, found: u32 },
    TooDeep,
}
pub const MAX_DEPTH: usize = 64;
#[derive(Clone, Debug, PartialEq)]
pub enum Pod {
    None,
    Bool(bool),
    Id(u32),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    String(String),
    Bytes(Vec<u8>),
    Rectangle {
        width: u32,
        height: u32,
        },
    Fraction {
        num: u32,
        denom: u32,
        },
    Bitmap(Vec<u8>),
    Array(PodArray),
    Struct(Vec<Pod>),
    Object(PodObject),
    Sequence(PodSequence),
    Pointer {
        pointer_type: u32,
        value: u64,
        },
    Fd(i64),
    Choice(PodChoice),
}
#[derive(Clone, Debug, PartialEq)]
pub struct PodArray {
    pub child_type: u32,
    pub child_size: u32,
    pub items: Vec<Pod>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct PodObject {
    pub object_type: u32,
    pub object_id: u32,
    pub properties: Vec<PodProperty>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct PodProperty {
    pub key: u32,
    pub flags: u32,
    pub value: Pod,
}
#[derive(Clone, Debug, PartialEq)]
pub struct PodChoice {
    pub choice_type: u32,
    pub flags: u32,
    pub child_type: u32,
    pub child_size: u32,
    pub items: Vec<Pod>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct PodSequence {
    pub unit: u32,
    pub controls: Vec<PodControl>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct PodControl {
    pub offset: u32,
    pub control_type: u32,
    pub value: Pod,
}
impl Pod {
    pub fn type_id(&self) -> u32;
    pub fn to_bytes(&self) -> Vec<u8>;
    pub fn parse(bytes: &[u8]) -> Result<(Pod, usize), PodError>;
    pub fn as_object(&self) -> Option<&PodObject>;
    pub fn as_struct(&self) -> Option<&[Pod]>;
    pub fn as_bool(&self) -> Option<bool>;
    pub fn as_i32(&self) -> Option<i32>;
    pub fn as_id(&self) -> Option<u32>;
    pub fn as_f32(&self) -> Option<f32>;
    pub fn as_str(&self) -> Option<&str>;
    pub fn as_f32_array(&self) -> Option<Vec<f32>>;
    pub fn as_id_array(&self) -> Option<Vec<u32>>;
    pub fn float_array(values: &[f32]) -> Pod;
    pub fn id_array(values: &[u32]) -> Pod;
}
impl PodObject {
    pub fn get(&self, key: u32) -> Option<&Pod>;
}
pub struct Frame { /* private */ }
#[derive(Default)]
pub struct PodBuilder { /* private */ }
impl PodBuilder {
    pub fn new() -> PodBuilder;
    pub fn bytes(&self) -> &[u8];
    pub fn finish(self) -> Vec<u8>;
    pub fn pod(&mut self, pod: &Pod);
    pub fn none(&mut self);
    pub fn bool(&mut self, value: bool);
    pub fn id(&mut self, value: u32);
    pub fn int(&mut self, value: i32);
    pub fn long(&mut self, value: i64);
    pub fn float(&mut self, value: f32);
    pub fn double(&mut self, value: f64);
    pub fn string(&mut self, value: Option<&str>);
    pub fn bytes_pod(&mut self, value: &[u8]);
    pub fn rectangle(&mut self, width: u32, height: u32);
    pub fn fraction(&mut self, num: u32, denom: u32);
    pub fn fd(&mut self, index: i64);
    pub fn push_struct(&mut self) -> Frame;
    pub fn push_object(&mut self, object_type: u32, object_id: u32) -> Frame;
    pub fn prop(&mut self, key: u32, flags: u32);
    pub fn push_array(&mut self) -> Frame;
    pub fn push_choice(&mut self, choice_type: u32, flags: u32) -> Frame;
    pub fn push_sequence(&mut self, unit: u32) -> Frame;
    pub fn control(&mut self, offset: u32, control_type: u32);
    pub fn pop(&mut self, frame: Frame);
}
pub struct PodParser<'a> { /* private */ }
impl<'a> PodParser<'a> {
    pub fn new(data: &'a [u8]) -> PodParser<'a>;
    pub fn at_end(&self) -> bool;
    pub fn peek_type(&self) -> Option<u32>;
    pub fn pod(&mut self) -> Result<Pod, PodError>;
    pub fn push_struct(&mut self) -> Result<PodParser<'a>, PodError>;
    pub fn bool(&mut self) -> Result<bool, PodError>;
    pub fn id(&mut self) -> Result<u32, PodError>;
    pub fn int(&mut self) -> Result<i32, PodError>;
    pub fn long(&mut self) -> Result<i64, PodError>;
    pub fn float(&mut self) -> Result<f32, PodError>;
    pub fn double(&mut self) -> Result<f64, PodError>;
    pub fn string(&mut self) -> Result<Option<String>, PodError>;
    pub fn bytes(&mut self) -> Result<Vec<u8>, PodError>;
    pub fn fd(&mut self) -> Result<i64, PodError>;
}

// crates/pipewire/src/spa.rs
pub mod types {
    pub const NONE: u32 = 1;
    pub const BOOL: u32 = 2;
    pub const ID: u32 = 3;
    pub const INT: u32 = 4;
    pub const LONG: u32 = 5;
    pub const FLOAT: u32 = 6;
    pub const DOUBLE: u32 = 7;
    pub const STRING: u32 = 8;
    pub const BYTES: u32 = 9;
    pub const RECTANGLE: u32 = 10;
    pub const FRACTION: u32 = 11;
    pub const BITMAP: u32 = 12;
    pub const ARRAY: u32 = 13;
    pub const STRUCT: u32 = 14;
    pub const OBJECT: u32 = 15;
    pub const SEQUENCE: u32 = 16;
    pub const POINTER: u32 = 17;
    pub const FD: u32 = 18;
    pub const CHOICE: u32 = 19;
    pub const POD: u32 = 20;
    pub const OBJECT_PROP_INFO: u32 = 0x40001;
    pub const OBJECT_PROPS: u32 = 0x40002;
    pub const OBJECT_FORMAT: u32 = 0x40003;
    pub const OBJECT_PARAM_PROFILE: u32 = 0x40007;
    pub const OBJECT_PARAM_ROUTE: u32 = 0x40009;
}
pub mod param {
    pub const INVALID: u32 = 0;
    pub const PROP_INFO: u32 = 1;
    pub const PROPS: u32 = 2;
    pub const ENUM_FORMAT: u32 = 3;
    pub const FORMAT: u32 = 4;
    pub const BUFFERS: u32 = 5;
    pub const META: u32 = 6;
    pub const IO: u32 = 7;
    pub const ENUM_PROFILE: u32 = 8;
    pub const PROFILE: u32 = 9;
    pub const ENUM_PORT_CONFIG: u32 = 10;
    pub const PORT_CONFIG: u32 = 11;
    pub const ENUM_ROUTE: u32 = 12;
    pub const ROUTE: u32 = 13;
    pub const INFO_SERIAL: u32 = 1 << 0;
    pub const INFO_READ: u32 = 1 << 1;
    pub const INFO_WRITE: u32 = 1 << 2;
}
pub mod prop {
    pub const VOLUME: u32 = 0x10003;
    pub const MUTE: u32 = 0x10004;
    pub const CHANNEL_VOLUMES: u32 = 0x10008;
    pub const VOLUME_BASE: u32 = 0x10009;
    pub const VOLUME_STEP: u32 = 0x1000a;
    pub const CHANNEL_MAP: u32 = 0x1000b;
    pub const MONITOR_MUTE: u32 = 0x1000c;
    pub const MONITOR_VOLUMES: u32 = 0x1000d;
    pub const SOFT_MUTE: u32 = 0x1000f;
    pub const SOFT_VOLUMES: u32 = 0x10010;
}
pub mod route {
    pub const INDEX: u32 = 1;
    pub const DIRECTION: u32 = 2;
    pub const DEVICE: u32 = 3;
    pub const NAME: u32 = 4;
    pub const DESCRIPTION: u32 = 5;
    pub const PRIORITY: u32 = 6;
    pub const AVAILABLE: u32 = 7;
    pub const INFO: u32 = 8;
    pub const PROFILES: u32 = 9;
    pub const PROPS: u32 = 10;
    pub const DEVICES: u32 = 11;
    pub const PROFILE: u32 = 12;
    pub const SAVE: u32 = 13;
}
pub mod choice {
    pub const NONE: u32 = 0;
    pub const RANGE: u32 = 1;
    pub const STEP: u32 = 2;
    pub const ENUM: u32 = 3;
    pub const FLAGS: u32 = 4;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    Input,
    Output,
}
impl Direction {
    pub fn from_u32(value: u32) -> Direction;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AudioChannel {
    Unknown,
    Na,
    Mono,
    FrontLeft,
    FrontRight,
    FrontCenter,
    LowFrequency,
    SideLeft,
    SideRight,
    FrontLeftCenter,
    FrontRightCenter,
    RearCenter,
    RearLeft,
    RearRight,
    Other(u32),
}
impl AudioChannel {
    pub fn from_u32(value: u32) -> AudioChannel;
    pub fn to_u32(self) -> u32;
}
pub mod interface {
    pub const CORE: &str = "PipeWire:Interface:Core";
    pub const REGISTRY: &str = "PipeWire:Interface:Registry";
    pub const CLIENT: &str = "PipeWire:Interface:Client";
    pub const NODE: &str = "PipeWire:Interface:Node";
    pub const DEVICE: &str = "PipeWire:Interface:Device";
    pub const PORT: &str = "PipeWire:Interface:Port";
    pub const LINK: &str = "PipeWire:Interface:Link";
    pub const FACTORY: &str = "PipeWire:Interface:Factory";
    pub const MODULE: &str = "PipeWire:Interface:Module";
    pub const METADATA: &str = "PipeWire:Interface:Metadata";
    pub const PROFILER: &str = "PipeWire:Interface:Profiler";
    pub const CORE_VERSION: u32 = 4;
    pub const REGISTRY_VERSION: u32 = 3;
    pub const CLIENT_VERSION: u32 = 3;
    pub const NODE_VERSION: u32 = 3;
    pub const DEVICE_VERSION: u32 = 3;
    pub const PORT_VERSION: u32 = 3;
    pub const LINK_VERSION: u32 = 3;
    pub const METADATA_VERSION: u32 = 3;
}

// crates/pipewire/src/properties.rs
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Properties { /* private */ }
impl Properties {
    pub fn new() -> Properties;
    pub fn from_pairs<K: Into<String>, V: Into<String>>(pairs: impl IntoIterator<Item = (K, V)>) -> Properties;
    pub fn get(&self, key: &str) -> Option<&str>;
    pub fn get_i64(&self, key: &str) -> Option<i64>;
    pub fn get_bool(&self, key: &str) -> Option<bool>;
    pub fn insert(&mut self, key: impl Into<String>, value: impl Into<String>);
    pub fn remove(&mut self, key: &str);
    pub fn update(&mut self, other: &Properties);
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)>;
    pub fn len(&self) -> usize;
    pub fn is_empty(&self) -> bool;
}

// crates/pipewire/src/connection.rs
pub const HEADER_SIZE: usize = 16;
pub const MAX_FDS_PER_MESSAGE: usize = 28;
pub const MAX_FDS: usize = 1024;
pub const DEFAULT_REMOTE: &str = "pipewire-0";
pub const SYSTEM_RUNTIME_DIR: &str = "/run/pipewire";
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConnectOptions {
    pub remote: Option<String>,
    pub pipewire_runtime_dir: Option<PathBuf>,
    pub xdg_runtime_dir: Option<PathBuf>,
    pub user_profile: Option<PathBuf>,
    pub properties: Properties,
}
impl ConnectOptions {
    pub fn from_env() -> ConnectOptions;
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<OsString>) -> ConnectOptions;
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SocketAddress {
    Path(PathBuf),
    Abstract(Vec<u8>),
}
pub fn socket_candidates(options: &ConnectOptions) -> Vec<SocketAddress>;
#[derive(Debug)]
pub struct Message {
    pub id: u32,
    pub opcode: u8,
    pub seq: u32,
    pub body: Vec<u8>,
    pub fds: Vec<OwnedFd>,
}
pub fn encode_header(id: u32, opcode: u8, size: u32, seq: u32, n_fds: u32) -> [u8; HEADER_SIZE];
pub fn decode_header(bytes: &[u8; HEADER_SIZE]) -> (u32, u8, u32, u32, u32);
pub struct Connection { /* private */ }
impl Connection {
    pub fn new(fd: OwnedFd) -> std::io::Result<Connection>;
    pub fn connect(options: &ConnectOptions) -> Result<Connection, crate::error::Error>;
    pub fn fd(&self) -> std::os::fd::BorrowedFd<'_>;
    pub fn send(&mut self, message: Message) -> std::io::Result<()>;
    pub fn flush(&mut self) -> std::io::Result<bool>;
    pub fn wants_write(&self) -> bool;
    pub fn receive(&mut self) -> std::io::Result<Vec<Message>>;
}

// crates/pipewire/src/remote.rs
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CoreInfo {
    pub id: u32,
    pub cookie: u32,
    pub user_name: String,
    pub host_name: String,
    pub version: String,
    pub name: String,
    pub props: Properties,
}
#[derive(Clone, Debug, PartialEq)]
pub enum CoreEvent {
    Info(u64),
    Error {
        id: u32,
        seq: i32,
        res: i32,
        message: String,
        },
    Disconnected,
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ObjectType {
    Core,
    Client,
    Node,
    Device,
    Port,
    Link,
    Factory,
    Module,
    Metadata,
    Profiler,
    Other(String),
}
impl ObjectType {
    pub fn from_type_name(name: &str) -> ObjectType;
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Global {
    pub id: u32,
    pub permissions: u32,
    pub type_name: String,
    pub object_type: ObjectType,
    pub version: u32,
    pub props: Properties,
}
#[derive(Clone, Debug, PartialEq)]
pub enum RegistryEvent {
    Added(Global),
    Removed(u32),
    Synced,
}
#[derive(Clone)]
pub struct Core { /* private */ }
impl Core {
    pub fn connect(options: &ConnectOptions) -> Result<Core, Error>;
    pub fn from_fd(fd: OwnedFd, properties: Properties) -> Result<Core, Error>;
    pub fn info(&self) -> Option<CoreInfo>;
    pub fn is_connected(&self) -> bool;
    pub fn sync(&self) -> impl Future<Output = Result<i32, Error>> + 'static + use<>;
    pub fn registry(&self) -> Registry;
    pub fn disconnect(&self);
    pub fn subscribe(&self, callback: impl FnMut(&CoreEvent) + 'static) -> Subscription;
}
#[derive(Clone)]
pub struct Registry { /* private */ }
impl Registry {
    pub fn globals(&self) -> Vec<Global>;
    pub fn global(&self, id: u32) -> Option<Global>;
    pub fn is_synced(&self) -> bool;
    pub fn bind_node(&self, id: u32) -> Result<Node, Error>;
    pub fn bind_device(&self, id: u32) -> Result<Device, Error>;
    pub fn bind_port(&self, id: u32) -> Result<Port, Error>;
    pub fn bind_link(&self, id: u32) -> Result<Link, Error>;
    pub fn bind_client(&self, id: u32) -> Result<Client, Error>;
    pub fn bind_metadata(&self, id: u32) -> Result<Metadata, Error>;
    pub fn subscribe(&self, callback: impl FnMut(&RegistryEvent) + 'static) -> Subscription;
}

// crates/pipewire/src/proxy.rs
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ParamInfo {
    pub id: u32,
    pub flags: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum NodeState {
    Error,
    Creating,
    Suspended,
    Idle,
    Running,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NodeInfo {
    pub id: u32,
    pub max_input_ports: u32,
    pub max_output_ports: u32,
    pub n_input_ports: u32,
    pub n_output_ports: u32,
    pub state: NodeState,
    pub error: Option<String>,
    pub props: Properties,
    pub params: Vec<ParamInfo>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeviceInfo {
    pub id: u32,
    pub props: Properties,
    pub params: Vec<ParamInfo>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct PortInfo {
    pub id: u32,
    pub direction: Direction,
    pub props: Properties,
    pub params: Vec<ParamInfo>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum LinkState {
    Error,
    Unlinked,
    Init,
    Negotiating,
    Allocating,
    Paused,
    Active,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LinkInfo {
    pub id: u32,
    pub output_node_id: u32,
    pub output_port_id: u32,
    pub input_node_id: u32,
    pub input_port_id: u32,
    pub state: LinkState,
    pub error: Option<String>,
    pub format: Option<Pod>,
    pub props: Properties,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClientInfo {
    pub id: u32,
    pub props: Properties,
}
#[derive(Clone, Debug, PartialEq)]
pub enum NodeEvent {
    Info(u64),
    Param {
        seq: i32,
        id: u32,
        index: u32,
        next: u32,
        param: Pod,
        },
    Removed,
}
#[derive(Clone, Debug, PartialEq)]
pub enum DeviceEvent {
    Info(u64),
    Param {
        seq: i32,
        id: u32,
        index: u32,
        next: u32,
        param: Pod,
        },
    Removed,
}
#[derive(Clone, Debug, PartialEq)]
pub enum PortEvent {
    Info(u64),
    Param {
        seq: i32,
        id: u32,
        index: u32,
        next: u32,
        param: Pod,
        },
    Removed,
}
#[derive(Clone, Debug, PartialEq)]
pub enum LinkEvent {
    Info(u64),
    Removed,
}
#[derive(Clone, Debug, PartialEq)]
pub enum ClientEvent {
    Info(u64),
    Permissions {
        index: u32,
        permissions: Vec<(u32, u32)>,
        },
    Removed,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MetadataProperty {
    pub subject: u32,
    pub key: String,
    pub value_type: String,
    pub value: String,
}
#[derive(Clone, Debug, PartialEq)]
pub enum MetadataEvent {
    Set(MetadataProperty),
    Removed { subject: u32, key: String },
    Cleared { subject: u32 },
    Gone,
}
#[derive(Clone)]
pub struct Node { /* private */ }
impl Node {
    pub fn id(&self) -> u32;
    pub fn info(&self) -> Option<NodeInfo>;
    pub fn subscribe_params(&self, ids: &[u32]) -> Result<(), Error>;
    pub fn enum_params(&self, seq: i32, id: u32, start: u32, num: u32, filter: Option<&Pod>) -> Result<(), Error>;
    pub fn set_param(&self, id: u32, flags: u32, param: &Pod) -> Result<(), Error>;
    pub fn subscribe(&self, callback: impl FnMut(&NodeEvent) + 'static) -> Subscription;
}
#[derive(Clone)]
pub struct Device { /* private */ }
impl Device {
    pub fn id(&self) -> u32;
    pub fn info(&self) -> Option<DeviceInfo>;
    pub fn subscribe_params(&self, ids: &[u32]) -> Result<(), Error>;
    pub fn enum_params(&self, seq: i32, id: u32, start: u32, num: u32, filter: Option<&Pod>) -> Result<(), Error>;
    pub fn set_param(&self, id: u32, flags: u32, param: &Pod) -> Result<(), Error>;
    pub fn subscribe(&self, callback: impl FnMut(&DeviceEvent) + 'static) -> Subscription;
}
#[derive(Clone)]
pub struct Port { /* private */ }
impl Port {
    pub fn id(&self) -> u32;
    pub fn info(&self) -> Option<PortInfo>;
    pub fn subscribe_params(&self, ids: &[u32]) -> Result<(), Error>;
    pub fn enum_params(&self, seq: i32, id: u32, start: u32, num: u32, filter: Option<&Pod>) -> Result<(), Error>;
    pub fn subscribe(&self, callback: impl FnMut(&PortEvent) + 'static) -> Subscription;
}
#[derive(Clone)]
pub struct Link { /* private */ }
impl Link {
    pub fn id(&self) -> u32;
    pub fn info(&self) -> Option<LinkInfo>;
    pub fn subscribe(&self, callback: impl FnMut(&LinkEvent) + 'static) -> Subscription;
}
#[derive(Clone)]
pub struct Client { /* private */ }
impl Client {
    pub fn id(&self) -> u32;
    pub fn info(&self) -> Option<ClientInfo>;
    pub fn subscribe(&self, callback: impl FnMut(&ClientEvent) + 'static) -> Subscription;
}
#[derive(Clone)]
pub struct Metadata { /* private */ }
impl Metadata {
    pub fn id(&self) -> u32;
    pub fn name(&self) -> String;
    pub fn properties(&self) -> Vec<MetadataProperty>;
    pub fn property(&self, subject: u32, key: &str) -> Option<MetadataProperty>;
    pub fn set_property(&self, subject: u32, key: &str, value_type: Option<&str>, value: Option<&str>) -> Result<(), Error>;
    pub fn clear(&self) -> Result<(), Error>;
    pub fn subscribe(&self, callback: impl FnMut(&MetadataEvent) + 'static) -> Subscription;
}

// crates/pipewire/src/audio.rs
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NodeKind {
    AudioSink,
    AudioSource,
    AudioDuplex,
    AudioOutputStream,
    AudioInputStream,
}
impl NodeKind {
    pub fn from_media_class(media_class: &str) -> Option<NodeKind>;
    pub fn is_sink(self) -> bool;
    pub fn is_stream(self) -> bool;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VolumeControl {
    Node,
    Route {
        device: u32,
        route_index: i32,
        route_device: i32,
        },
}
#[derive(Clone, Debug, PartialEq)]
pub struct NodeVolume {
    pub channel_volumes: Vec<f32>,
    pub channels: Vec<AudioChannel>,
    pub muted: bool,
    pub volume_step: Option<f32>,
    pub control: VolumeControl,
}
impl NodeVolume {
    pub fn volume(&self) -> f32;
}
#[derive(Clone, Debug, PartialEq)]
pub struct AudioNode {
    pub id: u32,
    pub serial: Option<u64>,
    pub name: String,
    pub description: String,
    pub nickname: String,
    pub media_class: String,
    pub kind: NodeKind,
    pub application_name: String,
    pub icon_name: String,
    pub properties: Properties,
    pub device_id: Option<u32>,
    pub route_device: Option<i32>,
    pub state: NodeState,
    pub ready: bool,
    pub volume: Option<NodeVolume>,
}
impl AudioNode {
    pub fn is_sink(&self) -> bool;
    pub fn is_stream(&self) -> bool;
    pub fn is_monitor(&self) -> bool;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioLink {
    pub id: u32,
    pub output_node: u32,
    pub output_port: u32,
    pub input_node: u32,
    pub input_port: u32,
    pub state: LinkState,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DefaultNodes {
    pub audio_sink: Option<String>,
    pub audio_source: Option<String>,
    pub configured_audio_sink: Option<String>,
    pub configured_audio_source: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioChange {
    Ready,
    NodeAdded(u32),
    NodeRemoved(u32),
    Node(u32),
    Volume(u32),
    Defaults,
    LinkAdded(u32),
    LinkRemoved(u32),
    Link(u32),
    Disconnected,
}
#[derive(Clone, Debug, PartialEq)]
pub struct RouteInfo {
    pub index: i32,
    pub device: i32,
    pub direction: Direction,
    pub props: Option<PodObject>,
}
impl RouteInfo {
    pub fn from_pod(param: &Pod) -> Option<RouteInfo>;
}
pub fn volume_control(node_props: &Properties, kind: NodeKind, device_id: Option<u32>, routes: &[RouteInfo]) -> VolumeControl;
pub fn volume_from_props(props: &PodObject, control: VolumeControl) -> Option<NodeVolume>;
pub fn props_param(linear_volumes: Option<&[f32]>, mute: Option<bool>) -> Pod;
pub fn route_param(route_index: i32, route_device: i32, props: Pod) -> Pod;
pub fn default_name(value: &str) -> Option<String>;
pub fn default_value(node_name: &str) -> String;
#[derive(Clone)]
pub struct Audio { /* private */ }
impl Audio {
    pub fn new(core: &Core) -> Audio;
    pub fn core(&self) -> Core;
    pub fn is_ready(&self) -> bool;
    pub fn nodes(&self) -> Vec<AudioNode>;
    pub fn node(&self, id: u32) -> Option<AudioNode>;
    pub fn node_by_name(&self, name: &str) -> Option<AudioNode>;
    pub fn defaults(&self) -> DefaultNodes;
    pub fn default_sink(&self) -> Option<AudioNode>;
    pub fn default_source(&self) -> Option<AudioNode>;
    pub fn configured_sink(&self) -> Option<AudioNode>;
    pub fn configured_source(&self) -> Option<AudioNode>;
    pub fn set_default_sink(&self, node_name: &str) -> Result<(), Error>;
    pub fn set_default_source(&self, node_name: &str) -> Result<(), Error>;
    pub fn set_volume(&self, node: u32, volume: f32) -> Result<(), Error>;
    pub fn set_channel_volumes(&self, node: u32, volumes: &[f32]) -> Result<(), Error>;
    pub fn set_muted(&self, node: u32, muted: bool) -> Result<(), Error>;
    pub fn links(&self) -> Vec<AudioLink>;
    pub fn capture_streams(&self, source: u32) -> Vec<AudioNode>;
    pub fn recording_streams(&self) -> Vec<AudioNode>;
    pub fn subscribe(&self, callback: impl FnMut(&AudioChange) + 'static) -> Subscription;
}

// crates/pipewire/src/volume.rs
pub fn cubic_to_linear(value: f32) -> f32;
pub fn linear_to_cubic(linear: f32) -> f32;
pub fn average(values: &[f32]) -> f32;
pub fn scale_to_average(current: &[f32], target: f32) -> Vec<f32>;
pub fn default_channel_map(count: usize) -> Vec<AudioChannel>;
```

## 6. Semantics beyond the doc comments

**Protocol layer**

- **Proxy ids**: 0 core, 1 client, then the lowest free id; an id is free
  again only after the daemon's `core.remove_id(id)`. `Registry` is bound
  with `core.get_registry(3, new_id)`.
- **Message order.** `Core::connect` sends, in order, `core.hello(4)` (id
  0, opcode 1, seq 0) and `client.update_properties(props)` (id 1, opcode
  2, seq 1); `core.sync(0, seq)` carries `0x40000000 | <message seq>`
  (`core_method_marshal_sync`'s `SPA_RESULT_RETURN_ASYNC`) and its `done`
  echoes it. A `ping(id, seq)` is answered with `pong(id, seq)` before
  the next message is processed.
- **Footers.** Received `FOOTER_CORE_OPCODE_GENERATION` updates the
  registry generation; after it changed, the next message sent carries
  `FOOTER_CLIENT_OPCODE_GENERATION` with it (as `protocol-footer.c`
  does). Unknown footer opcodes are ignored.
- **fds.** Received fds are attached to their message by `n_fds`;
  `add_mem` fds are closed at once; fds of messages the client does not
  handle are closed.
- **Errors in input.** A message that cannot be parsed is logged at
  warning level and skipped when its framing is intact; broken framing
  (size beyond `0xffffff`, more fds announced than received) closes the
  connection (`Disconnected`). Nothing from the daemon panics.
- **Callbacks** follow `docs/API.md` section 2: a subscriber may call
  methods (they queue output), drop proxies (destroyed after the current
  callback returns) or disconnect.
- **Infos** are merged as `introspect.c`'s `pw_*_info_merge` does
  (scalars replaced when their change-mask bit is set; props and params
  replaced as a whole); `Info(change_mask)` follows the merge.
- **Metadata**: `property(subject, key, type, value)` with `value` NULL →
  `Removed`; `key` NULL → `Cleared { subject }` (every key of that
  subject gone); the proxy's `properties()` follow the same rules.
- **As built** (pipewire-protocol, where the build had to choose):
  `enum_params(seq, ..)` sends the caller's `seq` (upstream's marshal
  replaces it with `SPA_RESULT_RETURN_ASYNC(message seq)`, which would
  leave the caller nothing to match the `Param` replies with); a proxy's
  `Removed`/`Gone` comes with its `remove_id` (or the disconnect), while
  `global_remove` of its global only makes its methods return `NotFound`;
  the core info keeps the names of the first `info` (`pw_core_info_merge`);
  `Core::connect` adds only `application.process.id` and
  `application.process.binary` to the client properties. PODs: a body
  shorter than its type's minimum is `Invalid`, a longer one is read from
  its first bytes (`SPA_POD_CHECK`); bodies of 1 MiB or more
  (`SPA_POD_MAX_SIZE`) and unknown types are `Invalid`; one parse yields at
  most 262144 values; a last POD without its padding is accepted.
  `Connection` is `!Send` as documented (a marker field; the stub's fields
  alone were `Send`).
- *Review:* one readiness of the socket runs **one** `Connection::receive`
  (at most 64 reads of 32 KiB) and returns to the loop; a backlog is read
  on the next turns (level-triggered). Reading until the socket was empty
  let a flooding daemon hold the thread's loop for as long as the flood
  lasted (`protocol_core.rs`: `a_flooding_daemon_does_not_hold_the_loop`).

**Audio model**

- Tracking, readiness, names, the volume rule, writes, defaults, links
  and capture: `audio.rs`'s module docs. Pure parts are public functions
  (`volume_control`, `volume_from_props`, `props_param`, `route_param`,
  `default_name`, `default_value`, `RouteInfo::from_pod`, `volume::*`) so
  that they are unit-tested without a daemon.
- **Changes** are emitted after the snapshot holds the new value:
  `NodeAdded` once the node's global is known (before its info);
  `Node(id)` for info or props; `Volume(id)` when a `Props` param (or the
  device's matching route) brought different values; `Defaults` when any
  of the four names changed (or the node it names appeared or left);
  `Link*` for links; `Ready` once; `Disconnected` once, after which every
  list is empty.
- **Writes before readiness**: `set_volume`/`set_muted` need the node's
  volume (`NotFound` before it arrived); `set_default_*` need the
  `default` metadata (`NoMetadata`).
- **Several `Props` params**: a node can enumerate more than one `Props`
  object. A filter-chain sink (`module-filter-chain`, as virtual surround
  tools make them) has its adapter's, with `channelVolumes` and `mute`, and
  its graph's controls, which hold only `params`; after a change the
  daemon's indices do not tell the two apart. The volume comes from the
  latest `Props` object that holds `channelVolumes`: one without them does
  not replace it (test `a_filter_chain_sink_takes_its_volume_from_the_props_object_that_has_it`
  in `tests/audio_model.rs`, against a private daemon with such a sink).

## 7. Tests and where their expectations come from

Never the user's PipeWire: tests that need a daemon start **a private
`pipewire`** (the installed binary, found in `PATH`; when missing the
test prints "skipped" and passes) in a `hypertk_core::testing::ShortTempDir`,
with `Command::env_clear()` and only `PATH`, `XDG_RUNTIME_DIR` and
`PIPEWIRE_RUNTIME_DIR` (both the temporary directory) and
`PIPEWIRE_CONFIG_DIR` (a directory under `env!("CARGO_TARGET_TMPDIR")`
holding the configuration the test writes), `-c pw.conf`; the client
connects with `ConnectOptions { remote: Some("<dir>/pipewire-0"), ..}`;
the daemon is stopped by its PID (`SIGTERM`, then reaped) and the
directory removed. The tools used as independent references (`pw-dump`,
`pw-metadata`, `pw-link`, `pw-cli`) run with `env_clear`, `PATH` and
`PIPEWIRE_REMOTE=<dir>/pipewire-0`, bounded by the test (kill by PID
after 10 s), never under BSD `timeout`. No device monitors, no session
manager: the test sets the `default` metadata itself.

The configuration (verified in the contract phase against PipeWire
1.6.12: both sockets need `unrestricted` access, since the tools connect
to `pipewire-0-manager` and clients wait for permissions otherwise; the
`adapter.auto-port-config` gives the null nodes ports, `monitor = true`
gives the source output ports):

```text
context.properties = {
    core.daemon = true
    core.name = pipewire-0
}
context.spa-libs = {
    audio.convert.* = audioconvert/libspa-audioconvert
    support.*       = support/libspa-support
}
context.modules = [
    { name = libpipewire-module-protocol-native }
    { name = libpipewire-module-access args = { access.socket = { pipewire-0 = "unrestricted", pipewire-0-manager = "unrestricted" } } }
    { name = libpipewire-module-metadata }
    { name = libpipewire-module-adapter }
    { name = libpipewire-module-link-factory }
]
context.objects = [
    { factory = metadata args = { metadata.name = default } }
    { factory = adapter args = { factory.name = support.null-audio-sink node.name = "test-sink" node.description = "Test Sink" media.class = "Audio/Sink" audio.position = [ FL FR ] adapter.auto-port-config = { mode = dsp monitor = false position = preserve } } }
    { factory = adapter args = { factory.name = support.null-audio-sink node.name = "test-source" node.description = "Test Source" media.class = "Audio/Source" audio.position = [ FL FR ] adapter.auto-port-config = { mode = dsp monitor = true position = preserve } } }
    { factory = adapter args = { factory.name = support.null-audio-sink node.name = "test-recorder" media.class = "Stream/Input/Audio" application.name = "Recorder" audio.position = [ FL FR ] adapter.auto-port-config = { mode = dsp monitor = false position = preserve } } }
]
```

Observed with this configuration (`pw-dump`, `pw-link`, `pw-metadata`):
nodes `test-sink`, `test-source`, `test-recorder` with `Props` `mute`
false, `channelVolumes` [1.0, 1.0], `channelMap` [FL, FR],
`softVolumes` [1.0, 1.0]; metadata `default` (empty) and `settings`
(`clock.*`, `log.level`); ports `test-sink:playback_FL/FR`,
`test-source:playback_FL/FR` and `monitor_FL/FR`,
`test-recorder:input_FL/FR`; `pw-link test-source:monitor_FL
test-recorder:input_FL` makes a link.

**pipewire-protocol** (expectations in brackets):

- POD unit tests [`pod.h` layout, values from `type.h`]: `None` → `00 00
  00 00 01 00 00 00`; `Bool(true)` → `04 00 00 00 02 00 00 00 01 00 00 00
  00 00 00 00`; `Int(5)`, `Long(-1)`, `Float(0.125)` (`00 00 00 3e`),
  `Double`, `Id`; `String("ab")` → size 3, type 8, `61 62 00` and five
  padding zeros; `Bytes`, `Rectangle`, `Fraction`; `Pod::float_array(&[0.5,
  0.25])` → size 16, type 13, child header `04 00 00 00 06 00 00 00`, the
  two floats, no padding; `Struct[Int(1), String("x")]`; the object
  `Props { channelVolumes: [0.125, 0.125], mute: false }` → body type
  0x40002, id 2, property 0x10008 flags 0 with the array, property 0x10004
  flags 0 with the bool (bytes written out by hand in the test); `Choice`
  (`Range` of `Int` 5, 0, 10); `Sequence`; every value round-trips through
  `to_bytes` and `Pod::parse`; truncated input → `Truncated`; 65 nested
  structs → `TooDeep`; `PodBuilder` frames give the same bytes as the
  tree.
- Framing [`connection.c`]: `encode_header(0, 1, 24, 0, 0)` → `00 00 00 00
  18 00 00 01 00 00 00 00 00 00 00 00`; the whole `hello(4)` message is
  that header plus `10 00 00 00 0e 00 00 00 04 00 00 00 04 00 00 00 04 00
  00 00 00 00 00 00`; `Connection` over a `socketpair`: a message split
  over two reads, two messages in one read, a message with two fds (a
  pipe's ends) arriving with them; `UnexpectedEof` when the peer closes.
- Socket lookup [`local-socket.c`]: `ConnectOptions` with
  `xdg_runtime_dir` `/r` → [`/r/pipewire-0`, `/run/pipewire/pipewire-0`];
  `pipewire_runtime_dir` `/p` wins over `/r`, `/r` over `user_profile`;
  none → [`/run/pipewire/pipewire-0`]; remote `/abs/sock` → [that path];
  `@name` → [`Abstract(b"name")`]; remote `"pipewire-1"` →
  [`/r/pipewire-1`, `/run/pipewire/pipewire-1`]; `["a", "/b"]` → [`/r/a`,
  `/run/pipewire/a`, `/b`]; `from_lookup` treats an empty
  `PIPEWIRE_REMOTE` as unset.
- The daemon played over a `socketpair` (`Connection` on the test's
  side): `Core::from_fd` sends `hello(4)` first (id 0, opcode 1, seq 0),
  then `update_properties` on id 1 (opcode 2, seq 1) whose dict contains
  the given properties and `application.process.id` = this process's pid
  [`context.c`, `protocol-native.c`]; `ping(0, 7)` → `pong(0, 7)` (core
  method opcode 3); `done(0, s)` resolves the matching `sync`; `error(0,
  2, -32, "x")` → `CoreEvent::Error` then `Disconnected` (-EPIPE on the
  core) [`core.c`]; `remove_id` frees an id for reuse.
- Against the private daemon: `connect` → `info().name` "pipewire-0";
  `sync` resolves; after `is_synced` the registry holds the three nodes
  (`media.class` as configured), the metadata globals with `metadata.name`
  `default` and `settings`, the core, the client and factories;
  `bind_node(test-sink)` → `info().props` `node.name` "test-sink", params
  include `{id: 2 (PROPS), flags: READ|WRITE}`; `subscribe_params([2])` →
  a `Param` whose object has `channelVolumes` [1.0, 1.0], `channelMap`
  [3, 4], `mute` false (the same as `pw-dump`'s `Props` for that node, read
  in the test); `set_param(2, 0, Props { channelVolumes: [0.125, 0.125]
  })` → a new `Param` with 0.125 and `pw-dump` shows 0.125; the `default`
  metadata: `set_property(0, "default.configured.audio.sink",
  Some("Spa:String:JSON"), Some("{\"name\":\"test-sink\"}"))` → `pw-metadata
  -n default` prints that key, value and type; `pw-metadata -n default 0
  default.audio.sink '{"name":"test-sink"}' Spa:String:JSON` → `Set` with
  those values; `pw-metadata -n default -d 0 default.audio.sink` →
  `Removed`; `pw-link test-source:monitor_FL test-recorder:input_FL` →
  `RegistryEvent::Added` of a Link and `bind_link` → `output_node_id`
  test-source's id, `input_node_id` test-recorder's; `pw-link -d` the
  same ports → `Removed(id)`; stopping the daemon → `Disconnected`, then
  `sync` → `Err(Disconnected)`.

**pipewire-audio** (expectations in brackets):

- Unit [the module docs' rules; Quickshell's documented behaviour]:
  `cubic_to_linear(0.5)` = 0.125, `linear_to_cubic(0.125)` = 0.5, negative
  inputs → 0; `average(&[0.5, 0.25])` = 0.375, `average(&[])` = 0;
  `scale_to_average(&[0.5, 0.25], 0.75)` = [1.0, 0.5],
  `scale_to_average(&[0.0, 0.0], 0.3)` = [0.3, 0.3];
  `default_channel_map` for 1 to 8 channels as listed and 9 →
  `Unknown`×9 [`raw.h` positions]; `NodeKind::from_media_class`:
  `Audio/Sink`, `Audio/Source`, `Audio/Source/Virtual`, `Audio/Duplex`,
  `Stream/Output/Audio`, `Stream/Input/Audio` → the kinds, `Video/Source`
  and `Midi/Bridge` → `None`; `is_sink` true for `AudioSink`,
  `AudioDuplex` and `AudioOutputStream` only, `is_stream` for the two
  stream kinds only (Quickshell's documented `PwNodeType` flags:
  `AudioOutStream = Audio | Sink | Stream`, `AudioInStream = Audio |
  Source | Stream`);
  `props_param(Some(&[0.125, 0.125]), None)` and `props_param(None,
  Some(true))` equal hand-built `Pod::Object`s [`props.h` keys];
  `route_param(1, 4, props)` → keys in the order 1, 3, 10, 13 with `Int(1)`,
  `Int(4)`, the props, `Bool(true)` [`route.h`]; `RouteInfo::from_pod` of
  a hand-built `Route` object; `volume_control` → `Route { device: 42,
  route_index: 1, route_device: 4 }` for a sink with `device.id` "42" and
  `card.profile.device` "4" and an `Output` route with device 4, `Node`
  without `card.profile.device`, without a matching route, or for an
  `Input` route only; `volume_from_props` of `{channelVolumes [0.125,
  1.0], mute true}` → channel volumes [0.5, 1.0], `volume()` 0.75, muted,
  channels [FL, FR] from the default map; `default_name("{\"name\":
  \"x\"}")` = Some("x"), invalid JSON and `{"name": 3}` → None;
  `default_value("a\"b")` = `{"name":"a\"b"}`.
- Against the private daemon: `Audio::new` → `Ready`; `nodes()` [sink,
  source, recorder] with kinds, descriptions "Test Sink"/"Test Source",
  `application_name` "Recorder", `ready` true, volume [1.0, 1.0], control
  `Node`; `set_volume(sink, 0.5)` → `Volume(sink)` and `channel_volumes`
  [0.5, 0.5], while `pw-dump` shows `channelVolumes` [0.125, 0.125];
  `set_muted(sink, true)` → muted, `pw-dump` `mute` true; the test writes
  `default.audio.sink` = `{"name":"test-sink"}` with `pw-metadata` →
  `Defaults` and `default_sink()` the sink; `set_default_source("test-source")`
  → `pw-metadata -n default` shows `default.configured.audio.source`
  `{"name":"test-source"}` type `Spa:String:JSON` and `configured_source()`
  the source; `pw-link test-source:monitor_FL test-recorder:input_FL` →
  `LinkAdded`, `capture_streams(source)` = [recorder],
  `recording_streams()` = [recorder]; removing the link → both empty; a
  fourth config node (`Stream/Input/Audio`, `stream.monitor = true`)
  linked the same way is left out of `recording_streams` but listed by
  `capture_streams`; stopping the daemon → `Disconnected`, `nodes()`
  empty. (Route control needs a device with routes, which a private
  daemon without hardware has not: besides the unit tests of
  `volume_control`, `route_param` and `RouteInfo::from_pod` it is covered
  against a daemon the test plays over a `socketpair`, below.)
- Against the daemon the test plays over a `socketpair`
  (`tests/protocol_support/fake_daemon.rs`: it answers `core.sync`,
  records `registry.bind` and every other method, and sends the events the
  test builds from `protocol-native.c`'s layouts):
  - `tests/protocol_proxies.rs` [`device_marshal_info`, `port_marshal_info`,
    `client_marshal_info`, `client_marshal_permissions`,
    `{device,port}_marshal_param`; opcodes of `device.h`, `port.h`,
    `client.h`; change masks and `introspect.c`'s merges]:
    `bind_device`/`bind_port`/`bind_client` send `registry.bind(global,
    type, min(3, announced version), new id)` and refuse a global of
    another type (`NotFound`); `DeviceInfo`, `PortInfo` (direction
    `SPA_DIRECTION_INPUT` 0, `OUTPUT` 1, kept from the first info) and
    `ClientInfo` follow their change masks (props and params replaced as a
    whole, only when their bit is set); `Param { seq, id, index, next,
    param }` arrives for devices and ports; `ClientEvent::Permissions`
    carries `(index, [(id, bits)])`; `subscribe_params` (opcode 1),
    `enum_params` (2, with and without a filter) and the device's
    `set_param` (3) put the layouts of the upstream marshalling on the
    wire; after `global_remove` the methods return `NotFound` and the
    `remove_id` ends the proxy with `Removed`; truncated infos, a negative
    permission count and unknown opcodes are dropped and the next good
    event is delivered.
  - `tests/audio_route.rs`: a sink and a source of one card
    (`device.id`, `card.profile.device` 1), the card's `Route` params for
    the output and the input direction: before the routes the node's
    `Props` are the volume (`Node`); then each node's volume comes from
    its direction's route (`Route { device, route_index, route_device }`,
    cubic values, channel map, mute) with `Volume(id)`; `set_volume` and
    `set_muted` write `device.set_param(ROUTE, 0, Route)` with `index`,
    `device`, `props` (only what changes) and `save`, in this order, and
    nothing but the subscription to the node; a new `Route` param replaces
    its (device, direction) entry only; the `Route` entry's serial flag
    flipping drops the old routes when the next one arrives (a route for
    another `device` then leaves the node on its own `Props`, and a write
    goes to the node as a `Props` param); the card's `global_remove` ends
    route control.
- Against the private daemon, besides the above: a sink's playback port
  and a source's monitor port bind with `Input` and `Output` as `pw-dump`
  prints them (`info.direction`), their info has the `EnumFormat` entry
  and `subscribe_params([ENUM_FORMAT])` yields `Format` objects with that
  id (as many as `pw-dump` lists, when it lists them); this process's
  client (the global whose `pipewire.sec.pid` is the test's pid) binds
  and its info has the `application.process.id` and
  `application.process.binary` the connection sent, as `pw-dump` shows.

**Done** (each agent, for its files): the crate builds, its tests pass,
clippy `-D warnings` and the glibc check pass, and `cargo check --offline
--workspace --all-targets` passes in HyperTK and in hyper-shell-rust.
