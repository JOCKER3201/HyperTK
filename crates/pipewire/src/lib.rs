//! HyperTK, no upstream counterpart: the PipeWire client, written in Rust:
//! the native protocol and the audio model of a desktop shell. (The
//! modules ported from PipeWire carry their own origin headers.)
//!
//! The public interface is fixed in `docs/api/hypertk-pipewire.md`; the doc
//! comments of the stubs are part of that contract.
//!
//! **Protocol layer** (owner: the `pipewire-protocol` build agent), ported
//! from PipeWire 1.6.12 (MIT; see `LICENSES/MIT-pipewire.txt`):
//! - [`pod`]: SPA PODs, the value tree, the builder and the parser
//!   (`spa/include/spa/pod/`).
//! - [`spa`]: the SPA constants the shell needs: types, object types,
//!   parameter ids, `Props` and `Route` keys, audio channels, directions
//!   (`spa/include/spa/utils/type.h`, `spa/include/spa/param/`).
//! - [`properties`]: `spa_dict` / `pw_properties` as an ordered list of
//!   string pairs.
//! - [`connection`]: finding the socket as libpipewire does, the framing
//!   (16-byte headers, fds over `SCM_RIGHTS`, protocol version 3 footers)
//!   (`src/modules/module-protocol-native/connection.c`, `local-socket.c`,
//!   `protocol-footer.c`).
//! - `protocol` (private): the marshalling of every method and event used
//!   (`src/modules/module-protocol-native/protocol-native.c`,
//!   `src/modules/module-metadata/protocol-native.c`).
//! - [`remote`]: the connection to a daemon: the core (hello, sync, done,
//!   error, ping, remove_id, bound_id), the client properties, the registry
//!   (`src/pipewire/core.h`, `core.c`, `proxy.c`).
//! - [`proxy`]: proxies for nodes, devices, ports, links, clients and the
//!   metadata, with their info and params (`src/pipewire/node.h`,
//!   `device.h`, `port.h`, `link.h`, `client.h`,
//!   `src/pipewire/extensions/metadata.h`).
//!
//! **Audio model** (owner: the `pipewire-audio` build agent), HyperTK's,
//! after what the QML shell reads from Quickshell's `Pipewire`:
//! - [`audio`]: [`Audio`]: audio nodes (sinks, sources, streams) with
//!   their names, descriptions, media class, application name and icon,
//!   volume and mute; the default sink and source from the `default`
//!   metadata and setting them; links and the streams that capture from a
//!   source.
//! - [`volume`]: PipeWire's cubic volume curve and the channel helpers.
//!
//! **Threading.** Everything runs on the thread of the
//! `hypertk_core::EventLoop` that was current when the [`Core`] connected
//! (the main thread in the shell): the socket is non-blocking and
//! registered with `EventLoop::add_fd`; messages are read, demarshalled and
//! dispatched to the proxies' subscribers in the fd callback; writes go out
//! at once or, when the socket is full, when it is writable again; futures
//! ([`Core::sync`]) complete from that callback and are polled on the
//! loop's local executor. There is no worker thread: every message is small
//! (infos, params, metadata), parsing is cheap, and every consumer lives on
//! the loop's thread, so a worker would only add a channel hop and locks.
//! All types are `!Send` except [`pod`] values, [`Properties`] and the
//! constants.

#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

// pipewire-protocol
pub mod connection;
pub mod error;
pub mod pod;
pub mod properties;
pub mod proxy;
pub mod remote;
pub mod spa;

mod protocol;

// pipewire-audio
pub mod audio;
pub mod volume;

pub use hypertk_core::Subscription;

pub use audio::{
    Audio, AudioChange, AudioLink, AudioNode, DefaultNodes, NodeKind, NodeVolume, RouteInfo,
    VolumeControl,
};
pub use connection::{ConnectOptions, socket_candidates};
pub use error::Error;
pub use pod::{
    Pod, PodArray, PodBuilder, PodChoice, PodControl, PodError, PodObject, PodParser, PodProperty,
    PodSequence,
};
pub use properties::Properties;
pub use proxy::{
    Client, ClientEvent, ClientInfo, Device, DeviceEvent, DeviceInfo, Link, LinkEvent, LinkInfo,
    LinkState, Metadata, MetadataEvent, MetadataProperty, Node, NodeEvent, NodeInfo, NodeState,
    ParamInfo, Port, PortEvent, PortInfo,
};
pub use remote::{Core, CoreEvent, CoreInfo, Global, ObjectType, Registry, RegistryEvent};
pub use spa::{AudioChannel, Direction};
