// Ported from PipeWire 1.6.12 (MIT):
//   src/pipewire/node.h, device.h, port.h, link.h, client.h,
//   src/pipewire/introspect.c (the *_info_update merges),
//   src/pipewire/proxy.c (destroy, remove, zombies),
//   src/pipewire/extensions/metadata.h, src/pipewire/impl-metadata.c
//   (the meaning of NULL keys and values in property events)
// See LICENSES/MIT-pipewire.txt.
//
// PORT: one handle type per interface; infos are merged in the proxy
// PORT: (pw_*_info_update / _merge) and read with info(); the params'
// PORT: `user` counters of spa_param_info are not kept.
// PORT: the metadata proxy keeps the properties it received (libpipewire's
// PORT: proxy keeps none; pw-metadata and WirePlumber do the same in the
// PORT: listener).
//
// Owner: pipewire-protocol.

//! Proxies of bound globals.
//!
//! A proxy is created by `Registry::bind_*`; it is alive until the daemon
//! removes the global (`global_remove`, then the proxy's `remove_id`), the
//! connection ends, or the last clone is dropped (then the client sends
//! `core.destroy(proxy)` as `pw_proxy_destroy` does, and the id is reused
//! after `remove_id`). Methods on a dead proxy do nothing and return
//! `Error::Disconnected` (or `NotFound` once the global was removed).
//!
//! **Infos.** Every `info` event carries a `change_mask` and only the
//! changed parts are meaningful; the proxy merges them into its info
//! (props replaced as a whole when `PROPS` is set, params list replaced
//! when `PARAMS` is set) and delivers `Info(change_mask)`.
//!
//! **Params.** `subscribe_params(ids)` asks the daemon to send `param`
//! events for those ids now and whenever they change (the daemon
//! re-enumerates when a param's `SPA_PARAM_INFO_SERIAL` bit flips);
//! `enum_params(seq, id, start, num, filter)` asks once. Each `param` event
//! is delivered as it comes (`seq`, `id`, `index`, `next`, the POD); a
//! burst for one id ends with a `core.done` if the caller syncs after it.
//!
//! **Removal.** `Removed` (`Gone` for metadata) is delivered once: when the
//! daemon's `remove_id` for the proxy arrives (after the global's
//! `global_remove`) or when the connection ends. Events that do not parse
//! are logged at warning level and dropped.

use std::cell::RefCell;
use std::rc::Rc;

use hypertk_core::Subscription;

use crate::error::Error;
use crate::pod::Pod;
use crate::properties::Properties;
use crate::protocol;
use crate::remote::subscribers::Subscribers;
use crate::remote::{CoreInner, Global, ObjectType};
use crate::spa::{Direction, interface};

/// One entry of an info's `params` (`spa_param_info`: id and
/// `SPA_PARAM_INFO_*` flags).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ParamInfo {
    /// The param's id (`SPA_PARAM_*`).
    pub id: u32,
    /// The param's `SPA_PARAM_INFO_*` flags.
    pub flags: u32,
}

/// `enum pw_node_state`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum NodeState {
    /// -1
    Error,
    /// 0
    #[default]
    Creating,
    /// 1
    Suspended,
    /// 2
    Idle,
    /// 3
    Running,
}

/// `pw_node_info`, merged.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NodeInfo {
    /// The global id.
    pub id: u32,
    /// The most input ports the node accepts.
    pub max_input_ports: u32,
    /// The most output ports the node accepts.
    pub max_output_ports: u32,
    /// The number of input ports.
    pub n_input_ports: u32,
    /// The number of output ports.
    pub n_output_ports: u32,
    /// The node's state.
    pub state: NodeState,
    /// The error text when `state` is `Error`.
    pub error: Option<String>,
    /// The node's properties.
    pub props: Properties,
    /// The params the node has.
    pub params: Vec<ParamInfo>,
}

/// `pw_device_info`, merged.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeviceInfo {
    /// The global id.
    pub id: u32,
    /// The device's properties.
    pub props: Properties,
    /// The params the device has.
    pub params: Vec<ParamInfo>,
}

/// `pw_port_info`, merged.
#[derive(Clone, Debug, PartialEq)]
pub struct PortInfo {
    /// The global id.
    pub id: u32,
    /// Whether the port takes input or gives output.
    pub direction: Direction,
    /// The port's properties.
    pub props: Properties,
    /// The params the port has.
    pub params: Vec<ParamInfo>,
}

/// `enum pw_link_state`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum LinkState {
    /// -2
    Error,
    /// -1
    Unlinked,
    /// 0
    #[default]
    Init,
    /// 1
    Negotiating,
    /// 2
    Allocating,
    /// 3
    Paused,
    /// 4
    Active,
}

/// `pw_link_info`, merged.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LinkInfo {
    /// The global id.
    pub id: u32,
    /// The id of the node the link starts at.
    pub output_node_id: u32,
    /// The id of the output port.
    pub output_port_id: u32,
    /// The id of the node the link ends at.
    pub input_node_id: u32,
    /// The id of the input port.
    pub input_port_id: u32,
    /// The link's state.
    pub state: LinkState,
    /// The error text when `state` is `Error`.
    pub error: Option<String>,
    /// The negotiated format, when there is one.
    pub format: Option<Pod>,
    /// The link's properties.
    pub props: Properties,
}

/// `pw_client_info`, merged.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClientInfo {
    /// The global id.
    pub id: u32,
    /// The client's properties.
    pub props: Properties,
}

/// A node's events.
#[derive(Clone, Debug, PartialEq)]
pub enum NodeEvent {
    /// `info` with this change mask (`PW_NODE_CHANGE_MASK_*`).
    Info(u64),
    /// `param(seq, id, index, next, param)`.
    Param {
        /// The sequence number of the `enum_params` request that asked for it.
        seq: i32,
        /// The param's id (`SPA_PARAM_*`).
        id: u32,
        /// The param's index in the enumeration.
        index: u32,
        /// The index of the next param.
        next: u32,
        /// The param.
        param: Pod,
    },
    /// The proxy is dead (removed or disconnected).
    Removed,
}

/// A device's events.
#[derive(Clone, Debug, PartialEq)]
pub enum DeviceEvent {
    /// `info` with this change mask (`PW_DEVICE_CHANGE_MASK_*`).
    Info(u64),
    /// `param(seq, id, index, next, param)`.
    Param {
        /// The sequence number of the `enum_params` request that asked for it.
        seq: i32,
        /// The param's id (`SPA_PARAM_*`).
        id: u32,
        /// The param's index in the enumeration.
        index: u32,
        /// The index of the next param.
        next: u32,
        /// The param.
        param: Pod,
    },
    /// The proxy is dead (removed or disconnected).
    Removed,
}

/// A port's events.
#[derive(Clone, Debug, PartialEq)]
pub enum PortEvent {
    /// `info` with this change mask (`PW_PORT_CHANGE_MASK_*`).
    Info(u64),
    /// `param(seq, id, index, next, param)`.
    Param {
        /// The sequence number of the `enum_params` request that asked for it.
        seq: i32,
        /// The param's id (`SPA_PARAM_*`).
        id: u32,
        /// The param's index in the enumeration.
        index: u32,
        /// The index of the next param.
        next: u32,
        /// The param.
        param: Pod,
    },
    /// The proxy is dead (removed or disconnected).
    Removed,
}

/// A link's events.
#[derive(Clone, Debug, PartialEq)]
pub enum LinkEvent {
    /// `info` with this change mask (`PW_LINK_CHANGE_MASK_*`).
    Info(u64),
    /// The proxy is dead (removed or disconnected).
    Removed,
}

/// A client's events.
#[derive(Clone, Debug, PartialEq)]
pub enum ClientEvent {
    /// `info` with this change mask (`PW_CLIENT_CHANGE_MASK_*`).
    Info(u64),
    /// `permissions(index, permissions)`: (id, permission bits) pairs.
    Permissions {
        /// The `index` of the permissions' first entry.
        index: u32,
        /// (id, permission bits) pairs.
        permissions: Vec<(u32, u32)>,
    },
    /// The proxy is dead (removed or disconnected).
    Removed,
}

/// One metadata property (`metadata.property(subject, key, type, value)`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MetadataProperty {
    /// The object it is about (0 for global keys such as
    /// `default.audio.sink`).
    pub subject: u32,
    /// The property's key.
    pub key: String,
    /// The value's type (`Spa:String:JSON`, `Spa:Id`, ... or empty).
    pub value_type: String,
    /// The property's value.
    pub value: String,
}

/// A metadata object's events.
#[derive(Clone, Debug, PartialEq)]
pub enum MetadataEvent {
    /// A property was set (or changed).
    Set(MetadataProperty),
    /// A property was removed (`value` NULL).
    Removed {
        /// The object the property was about.
        subject: u32,
        /// The removed property's key.
        key: String,
    },
    /// Every property of `subject` was removed (an event with a NULL
    /// key, as `impl-metadata.c`'s `clear_subjects` emits it; `clear()`
    /// emits one per subject).
    Cleared {
        /// The object whose properties were cleared.
        subject: u32,
    },
    /// The proxy is dead.
    Gone,
}

/// The interface of a proxy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Node,
    Device,
    Port,
    Link,
    Client,
    Metadata,
}

impl Kind {
    /// The global type it binds.
    pub(crate) fn object_type(self) -> ObjectType {
        match self {
            Kind::Node => ObjectType::Node,
            Kind::Device => ObjectType::Device,
            Kind::Port => ObjectType::Port,
            Kind::Link => ObjectType::Link,
            Kind::Client => ObjectType::Client,
            Kind::Metadata => ObjectType::Metadata,
        }
    }

    /// The highest interface version this client speaks.
    pub(crate) fn version(self) -> u32 {
        match self {
            Kind::Node => interface::NODE_VERSION,
            Kind::Device => interface::DEVICE_VERSION,
            Kind::Port => interface::PORT_VERSION,
            Kind::Link => interface::LINK_VERSION,
            Kind::Client => interface::CLIENT_VERSION,
            Kind::Metadata => interface::METADATA_VERSION,
        }
    }
}

/// The merged info (or, for metadata, the properties) of a proxy.
enum Data {
    Node(Option<NodeInfo>),
    Device(Option<DeviceInfo>),
    Port(Option<PortInfo>),
    Link(Option<LinkInfo>),
    Client(Option<ClientInfo>),
    Metadata(Vec<MetadataProperty>),
}

/// The subscribers of a proxy.
enum Events {
    Node(Subscribers<NodeEvent>),
    Device(Subscribers<DeviceEvent>),
    Port(Subscribers<PortEvent>),
    Link(Subscribers<LinkEvent>),
    Client(Subscribers<ClientEvent>),
    Metadata(Subscribers<MetadataEvent>),
}

/// The mutable state of a proxy.
struct State {
    /// The daemon sent `remove_id` for it.
    removed: bool,
    /// The daemon sent `global_remove` for its global.
    global_removed: bool,
    /// The connection ended.
    disconnected: bool,
    data: Data,
}

/// The shared part of a proxy; the core's object map holds it weakly.
pub(crate) struct ProxyInner {
    core: Rc<CoreInner>,
    /// The client-side object id.
    proxy_id: u32,
    global_id: u32,
    /// `metadata.name` of the global (metadata only).
    name: String,
    state: RefCell<State>,
    events: Events,
}

impl ProxyInner {
    /// A proxy of `kind` with client id `id` for `global`.
    pub(crate) fn new(core: Rc<CoreInner>, id: u32, kind: Kind, global: &Global) -> ProxyInner {
        let (data, events) = match kind {
            Kind::Node => (Data::Node(None), Events::Node(Subscribers::new())),
            Kind::Device => (Data::Device(None), Events::Device(Subscribers::new())),
            Kind::Port => (Data::Port(None), Events::Port(Subscribers::new())),
            Kind::Link => (Data::Link(None), Events::Link(Subscribers::new())),
            Kind::Client => (Data::Client(None), Events::Client(Subscribers::new())),
            Kind::Metadata => (
                Data::Metadata(Vec::new()),
                Events::Metadata(Subscribers::new()),
            ),
        };
        ProxyInner {
            core,
            proxy_id: id,
            global_id: global.id,
            name: global
                .props
                .get("metadata.name")
                .unwrap_or_default()
                .to_string(),
            state: RefCell::new(State {
                removed: false,
                global_removed: false,
                disconnected: false,
                data,
            }),
            events,
        }
    }

    /// The global id.
    pub(crate) fn global_id(&self) -> u32 {
        self.global_id
    }

    /// `global_remove` of its global: methods return `NotFound` from now.
    pub(crate) fn global_removed(&self) {
        self.state.borrow_mut().global_removed = true;
    }

    /// `remove_id`: the proxy is dead.
    pub(crate) fn removed(&self) {
        let first = {
            let mut state = self.state.borrow_mut();
            let first = !state.removed && !state.disconnected;
            state.removed = true;
            first
        };
        if first {
            self.emit_removed();
        }
    }

    /// The connection ended: the proxy is dead.
    pub(crate) fn disconnected(&self) {
        let first = {
            let mut state = self.state.borrow_mut();
            let first = !state.removed && !state.disconnected;
            state.disconnected = true;
            first
        };
        if first {
            self.emit_removed();
        }
    }

    fn emit_removed(&self) {
        match &self.events {
            Events::Node(events) => events.emit(NodeEvent::Removed),
            Events::Device(events) => events.emit(DeviceEvent::Removed),
            Events::Port(events) => events.emit(PortEvent::Removed),
            Events::Link(events) => events.emit(LinkEvent::Removed),
            Events::Client(events) => events.emit(ClientEvent::Removed),
            Events::Metadata(events) => events.emit(MetadataEvent::Gone),
        }
    }

    /// Whether methods may be sent.
    fn check_alive(&self) -> Result<(), Error> {
        let state = self.state.borrow();
        if state.disconnected || !self.core.is_connected() {
            return Err(Error::Disconnected);
        }
        if state.removed || state.global_removed {
            return Err(Error::NotFound(self.global_id));
        }
        Ok(())
    }

    /// Sends a method of this proxy.
    fn send(&self, opcode: u8, body: Vec<u8>) -> Result<(), Error> {
        self.check_alive()?;
        self.core.send(self.proxy_id, opcode, body)
    }

    /// An event for this proxy.
    pub(crate) fn dispatch(&self, opcode: u8, body: &[u8]) {
        if self.state.borrow().removed {
            return;
        }
        if let Err(error) = self.dispatch_event(opcode, body) {
            log::warn!(
                "invalid PipeWire event {opcode} for proxy {} (global {}): {error}",
                self.proxy_id,
                self.global_id
            );
        }
    }

    fn dispatch_event(&self, opcode: u8, body: &[u8]) -> Result<(), Error> {
        match (&self.events, opcode) {
            (Events::Node(events), protocol::EVENT_INFO) => {
                let (mask, update) = protocol::node_info(body)?;
                if let Data::Node(info) = &mut self.state.borrow_mut().data {
                    *info = Some(merge_node_info(info.take(), mask, update));
                }
                events.emit(NodeEvent::Info(mask));
            }
            (Events::Node(events), protocol::EVENT_PARAM) => {
                let (seq, id, index, next, param) = protocol::param_event(body)?;
                events.emit(NodeEvent::Param {
                    seq,
                    id,
                    index,
                    next,
                    param,
                });
            }
            (Events::Device(events), protocol::EVENT_INFO) => {
                let (mask, update) = protocol::device_info(body)?;
                if let Data::Device(info) = &mut self.state.borrow_mut().data {
                    *info = Some(merge_device_info(info.take(), mask, update));
                }
                events.emit(DeviceEvent::Info(mask));
            }
            (Events::Device(events), protocol::EVENT_PARAM) => {
                let (seq, id, index, next, param) = protocol::param_event(body)?;
                events.emit(DeviceEvent::Param {
                    seq,
                    id,
                    index,
                    next,
                    param,
                });
            }
            (Events::Port(events), protocol::EVENT_INFO) => {
                let (mask, update) = protocol::port_info(body)?;
                if let Data::Port(info) = &mut self.state.borrow_mut().data {
                    *info = Some(merge_port_info(info.take(), mask, update));
                }
                events.emit(PortEvent::Info(mask));
            }
            (Events::Port(events), protocol::EVENT_PARAM) => {
                let (seq, id, index, next, param) = protocol::param_event(body)?;
                events.emit(PortEvent::Param {
                    seq,
                    id,
                    index,
                    next,
                    param,
                });
            }
            (Events::Link(events), protocol::EVENT_INFO) => {
                let (mask, update) = protocol::link_info(body)?;
                if let Data::Link(info) = &mut self.state.borrow_mut().data {
                    *info = Some(merge_link_info(info.take(), mask, update));
                }
                events.emit(LinkEvent::Info(mask));
            }
            (Events::Client(events), protocol::CLIENT_EVENT_INFO) => {
                let (mask, update) = protocol::client_info(body)?;
                if let Data::Client(info) = &mut self.state.borrow_mut().data {
                    *info = Some(merge_client_info(info.take(), mask, update));
                }
                events.emit(ClientEvent::Info(mask));
            }
            (Events::Client(events), protocol::CLIENT_EVENT_PERMISSIONS) => {
                let (index, permissions) = protocol::client_permissions(body)?;
                events.emit(ClientEvent::Permissions { index, permissions });
            }
            (Events::Metadata(events), protocol::METADATA_EVENT_PROPERTY) => {
                let protocol::RawProperty {
                    subject,
                    key,
                    value_type,
                    value,
                } = protocol::metadata_property(body)?;
                let event = {
                    let mut state = self.state.borrow_mut();
                    let Data::Metadata(properties) = &mut state.data else {
                        return Ok(());
                    };
                    match (key, value) {
                        // impl-metadata.c: a NULL key clears the subject.
                        (None, _) => {
                            properties.retain(|property| property.subject != subject);
                            MetadataEvent::Cleared { subject }
                        }
                        // A NULL value removes the key.
                        (Some(key), None) => {
                            properties.retain(|property| {
                                property.subject != subject || property.key != key
                            });
                            MetadataEvent::Removed { subject, key }
                        }
                        (Some(key), Some(value)) => {
                            let property =
                                protocol::metadata_entry(subject, key, value_type, value);
                            match properties.iter_mut().find(|known| {
                                known.subject == property.subject && known.key == property.key
                            }) {
                                Some(known) => *known = property.clone(),
                                None => properties.push(property.clone()),
                            }
                            MetadataEvent::Set(property)
                        }
                    }
                };
                events.emit(event);
            }
            (_, other) => {
                return Err(Error::Protocol(format!("unknown event opcode {other}")));
            }
        }
        Ok(())
    }
}

impl Drop for ProxyInner {
    fn drop(&mut self) {
        let state = self.state.get_mut();
        if !state.removed && !state.disconnected {
            self.core.proxy_dropped(self.proxy_id);
        }
    }
}

/// `pw_node_info_merge`.
fn merge_node_info(old: Option<NodeInfo>, mask: u64, update: NodeInfo) -> NodeInfo {
    let mut info = old.unwrap_or_else(|| NodeInfo {
        id: update.id,
        max_input_ports: update.max_input_ports,
        max_output_ports: update.max_output_ports,
        ..NodeInfo::default()
    });
    if mask & protocol::NODE_CHANGE_MASK_INPUT_PORTS != 0 {
        info.n_input_ports = update.n_input_ports;
    }
    if mask & protocol::NODE_CHANGE_MASK_OUTPUT_PORTS != 0 {
        info.n_output_ports = update.n_output_ports;
    }
    if mask & protocol::NODE_CHANGE_MASK_STATE != 0 {
        info.state = update.state;
        info.error = update.error;
    }
    if mask & protocol::NODE_CHANGE_MASK_PROPS != 0 {
        info.props = update.props;
    }
    if mask & protocol::NODE_CHANGE_MASK_PARAMS != 0 {
        info.params = update.params;
    }
    info
}

/// `pw_device_info_merge`.
fn merge_device_info(old: Option<DeviceInfo>, mask: u64, update: DeviceInfo) -> DeviceInfo {
    let mut info = old.unwrap_or_else(|| DeviceInfo {
        id: update.id,
        ..DeviceInfo::default()
    });
    if mask & protocol::DEVICE_CHANGE_MASK_PROPS != 0 {
        info.props = update.props;
    }
    if mask & protocol::DEVICE_CHANGE_MASK_PARAMS != 0 {
        info.params = update.params;
    }
    info
}

/// `pw_port_info_merge` (the port's change mask bits are the device's).
fn merge_port_info(old: Option<PortInfo>, mask: u64, update: PortInfo) -> PortInfo {
    let mut info = old.unwrap_or_else(|| PortInfo {
        id: update.id,
        direction: update.direction,
        props: Properties::new(),
        params: Vec::new(),
    });
    if mask & protocol::DEVICE_CHANGE_MASK_PROPS != 0 {
        info.props = update.props;
    }
    if mask & protocol::DEVICE_CHANGE_MASK_PARAMS != 0 {
        info.params = update.params;
    }
    info
}

/// `pw_link_info_merge`.
fn merge_link_info(old: Option<LinkInfo>, mask: u64, update: LinkInfo) -> LinkInfo {
    let mut info = old.unwrap_or_else(|| LinkInfo {
        id: update.id,
        output_node_id: update.output_node_id,
        output_port_id: update.output_port_id,
        input_node_id: update.input_node_id,
        input_port_id: update.input_port_id,
        ..LinkInfo::default()
    });
    if mask & protocol::LINK_CHANGE_MASK_STATE != 0 {
        info.state = update.state;
        info.error = update.error;
    }
    if mask & protocol::LINK_CHANGE_MASK_FORMAT != 0 {
        info.format = update.format;
    }
    if mask & protocol::LINK_CHANGE_MASK_PROPS != 0 {
        info.props = update.props;
    }
    info
}

/// `pw_client_info_merge`.
fn merge_client_info(old: Option<ClientInfo>, mask: u64, update: ClientInfo) -> ClientInfo {
    let mut info = old.unwrap_or_else(|| ClientInfo {
        id: update.id,
        ..ClientInfo::default()
    });
    if mask & protocol::CLIENT_CHANGE_MASK_PROPS != 0 {
        info.props = update.props;
    }
    info
}

macro_rules! proxy_common {
    ($handle:ident, $variant:ident, $event:ident) => {
        impl $handle {
            pub(crate) fn from_inner(inner: Rc<ProxyInner>) -> $handle {
                $handle { inner }
            }

            /// Calls `callback` for every event, in order.
            pub fn subscribe(&self, callback: impl FnMut(&$event) + 'static) -> Subscription {
                match &self.inner.events {
                    Events::$variant(events) => events.subscribe(callback),
                    _ => Subscription::new(|| {}),
                }
            }
        }
    };
}

/// A bound node. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct Node {
    inner: Rc<ProxyInner>,
}

proxy_common!(Node, Node, NodeEvent);

impl Node {
    /// The global id.
    pub fn id(&self) -> u32 {
        self.inner.global_id
    }

    /// The merged info (`None` before the first `info`).
    pub fn info(&self) -> Option<NodeInfo> {
        match &self.inner.state.borrow().data {
            Data::Node(info) => info.clone(),
            _ => None,
        }
    }

    /// `node.subscribe_params(ids)`.
    pub fn subscribe_params(&self, ids: &[u32]) -> Result<(), Error> {
        self.inner.send(
            protocol::METHOD_SUBSCRIBE_PARAMS,
            protocol::subscribe_params(ids),
        )
    }

    /// `node.enum_params(seq, id, start, num, filter)`.
    pub fn enum_params(
        &self,
        seq: i32,
        id: u32,
        start: u32,
        num: u32,
        filter: Option<&Pod>,
    ) -> Result<(), Error> {
        self.inner.send(
            protocol::METHOD_ENUM_PARAMS,
            protocol::enum_params(seq, id, start, num, filter),
        )
    }

    /// `node.set_param(id, flags, param)`.
    pub fn set_param(&self, id: u32, flags: u32, param: &Pod) -> Result<(), Error> {
        self.inner.send(
            protocol::METHOD_SET_PARAM,
            protocol::set_param(id, flags, param),
        )
    }
}

/// A bound device. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct Device {
    inner: Rc<ProxyInner>,
}

proxy_common!(Device, Device, DeviceEvent);

impl Device {
    /// The global id.
    pub fn id(&self) -> u32 {
        self.inner.global_id
    }

    /// The merged info (`None` before the first `info`).
    pub fn info(&self) -> Option<DeviceInfo> {
        match &self.inner.state.borrow().data {
            Data::Device(info) => info.clone(),
            _ => None,
        }
    }

    /// `device.subscribe_params(ids)`.
    pub fn subscribe_params(&self, ids: &[u32]) -> Result<(), Error> {
        self.inner.send(
            protocol::METHOD_SUBSCRIBE_PARAMS,
            protocol::subscribe_params(ids),
        )
    }

    /// `device.enum_params(seq, id, start, num, filter)`.
    pub fn enum_params(
        &self,
        seq: i32,
        id: u32,
        start: u32,
        num: u32,
        filter: Option<&Pod>,
    ) -> Result<(), Error> {
        self.inner.send(
            protocol::METHOD_ENUM_PARAMS,
            protocol::enum_params(seq, id, start, num, filter),
        )
    }

    /// `device.set_param(id, flags, param)`.
    pub fn set_param(&self, id: u32, flags: u32, param: &Pod) -> Result<(), Error> {
        self.inner.send(
            protocol::METHOD_SET_PARAM,
            protocol::set_param(id, flags, param),
        )
    }
}

/// A bound port. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct Port {
    inner: Rc<ProxyInner>,
}

proxy_common!(Port, Port, PortEvent);

impl Port {
    /// The global id.
    pub fn id(&self) -> u32 {
        self.inner.global_id
    }

    /// The merged info (`None` before the first `info`).
    pub fn info(&self) -> Option<PortInfo> {
        match &self.inner.state.borrow().data {
            Data::Port(info) => info.clone(),
            _ => None,
        }
    }

    /// `port.subscribe_params(ids)`.
    pub fn subscribe_params(&self, ids: &[u32]) -> Result<(), Error> {
        self.inner.send(
            protocol::METHOD_SUBSCRIBE_PARAMS,
            protocol::subscribe_params(ids),
        )
    }

    /// `port.enum_params(seq, id, start, num, filter)`.
    pub fn enum_params(
        &self,
        seq: i32,
        id: u32,
        start: u32,
        num: u32,
        filter: Option<&Pod>,
    ) -> Result<(), Error> {
        self.inner.send(
            protocol::METHOD_ENUM_PARAMS,
            protocol::enum_params(seq, id, start, num, filter),
        )
    }
}

/// A bound link. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct Link {
    inner: Rc<ProxyInner>,
}

proxy_common!(Link, Link, LinkEvent);

impl Link {
    /// The global id.
    pub fn id(&self) -> u32 {
        self.inner.global_id
    }

    /// The merged info (`None` before the first `info`).
    pub fn info(&self) -> Option<LinkInfo> {
        match &self.inner.state.borrow().data {
            Data::Link(info) => info.clone(),
            _ => None,
        }
    }
}

/// A bound client. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct Client {
    inner: Rc<ProxyInner>,
}

proxy_common!(Client, Client, ClientEvent);

impl Client {
    /// The global id.
    pub fn id(&self) -> u32 {
        self.inner.global_id
    }

    /// The merged info (`None` before the first `info`).
    pub fn info(&self) -> Option<ClientInfo> {
        match &self.inner.state.borrow().data {
            Data::Client(info) => info.clone(),
            _ => None,
        }
    }
}

/// A bound metadata object (`PipeWire:Interface:Metadata`, from
/// `libpipewire-module-metadata`). Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct Metadata {
    inner: Rc<ProxyInner>,
}

proxy_common!(Metadata, Metadata, MetadataEvent);

impl Metadata {
    /// The global id.
    pub fn id(&self) -> u32 {
        self.inner.global_id
    }

    /// The metadata's name (`metadata.name` of the global: `default`,
    /// `settings`, `route-settings`, ...).
    pub fn name(&self) -> String {
        self.inner.name.clone()
    }

    /// Every property received so far (the daemon sends them all right
    /// after the bind), in arrival order, later values replacing earlier
    /// ones for the same subject and key.
    pub fn properties(&self) -> Vec<MetadataProperty> {
        match &self.inner.state.borrow().data {
            Data::Metadata(properties) => properties.clone(),
            _ => Vec::new(),
        }
    }

    /// One property.
    pub fn property(&self, subject: u32, key: &str) -> Option<MetadataProperty> {
        match &self.inner.state.borrow().data {
            Data::Metadata(properties) => properties
                .iter()
                .find(|property| property.subject == subject && property.key == key)
                .cloned(),
            _ => None,
        }
    }

    /// `metadata.set_property(subject, key, type, value)`; `value` `None`
    /// removes the key (NULL type and value on the wire).
    pub fn set_property(
        &self,
        subject: u32,
        key: &str,
        value_type: Option<&str>,
        value: Option<&str>,
    ) -> Result<(), Error> {
        let value_type = if value.is_some() { value_type } else { None };
        self.inner.send(
            protocol::METADATA_METHOD_SET_PROPERTY,
            protocol::metadata_set_property(subject, key, value_type, value),
        )
    }

    /// `metadata.clear()`.
    pub fn clear(&self) -> Result<(), Error> {
        self.inner
            .send(protocol::METADATA_METHOD_CLEAR, protocol::metadata_clear())
    }
}
