//! HyperTK, no upstream counterpart: the audio model of the shell, after
//! what the QML shell reads from Quickshell's `Pipewire` (observed
//! behaviour and documentation of Quickshell 0.3.2, LGPL, not translated):
//! `Pipewire.nodes`, `defaultAudioSink`, `defaultAudioSource`,
//! `preferredDefaultAudioSink`/`Source` (written), `PwNode`'s `id`, `name`,
//! `description`, `nickname`, `isSink`, `isStream`, `properties`, `ready`,
//! `audio.volume`, `audio.volumes`, `audio.channels`, `audio.muted`
//! (`Core/js/audioDevices.js`, `Modules/Osd/Osd.qml`,
//! `Modules/Shade/Tiles/Audio*.qml`, `MicAccessTile.qml`,
//! `QuickSettingsModel.qml`, `Core/ScreenRecorder.qml`). Owner:
//! pipewire-audio; built only on the public protocol API (`Core`,
//! `Registry`, `Node`, `Device`, `Link`, `Metadata`, `Pod`, `spa`).
//!
//! **What is tracked.** Every global of type Node whose `media.class`
//! starts with `Audio/Sink`, `Audio/Source` (also `Audio/Source/Virtual`),
//! `Audio/Duplex`, `Stream/Output/Audio` or `Stream/Input/Audio` is bound,
//! with `subscribe_params([PROPS])`; every Device global that such a node
//! names in `device.id` is bound with `subscribe_params([ROUTE])`; every
//! Link global is bound (its info has the node ids); the Metadata global
//! whose `metadata.name` is `default` is bound. Removed globals are
//! dropped.
//!
//! **Ready.** [`Audio::is_ready`] turns true (with [`AudioChange::Ready`])
//! after the registry's initial sync, the binds it caused, and one more
//! `Core::sync` after them: every node, link and default present at the
//! start has its info, params and metadata by then. A node's own `ready`
//! is true once its info and its first `Props` (or, for route control, its
//! device's routes) arrived.
//!
//! **Names.** `name` = `node.name`, `description` = `node.description`,
//! `nickname` = `node.nick`, `media_class` = `media.class`,
//! `application_name` = `application.name`, `icon_name` = the first of
//! `application.icon-name`, `media.icon-name`, `device.icon-name`
//! (empty when none); `properties` are the node info's props (the global's
//! props until the info came).
//!
//! **Volume** ([`NodeVolume`]), read: when the node's props have
//! `device.id` (a bound device) and `card.profile.device`, and that device
//! has a `Route` param whose `device` equals `card.profile.device`, the
//! values come from that route's `props` object and
//! [`VolumeControl::Route`] is used (hardware nodes, as `wpctl` and
//! Quickshell do); otherwise from the node's `Props` param
//! ([`VolumeControl::Node`]): of a node with several `Props` params, the
//! latest that holds `channelVolumes` (a filter-chain sink enumerates its
//! adapter's and its graph's controls, which have none; the daemon's
//! indices do not tell them apart after a change). `channel_volumes` are
//! [`linear_to_cubic`](crate::volume::linear_to_cubic) of `channelVolumes`;
//! `channels` from `channelMap`, else
//! [`default_channel_map`](crate::volume::default_channel_map); `muted` from
//! `mute`; `volume_step` from `volumeStep`.
//!
//! **Volume**, written (fire and forget; the new values come back as
//! params, then [`AudioChange::Volume`]): the values are clamped at 0 and
//! cubed ([`cubic_to_linear`](crate::volume::cubic_to_linear)).
//! - Node control: `node.set_param(PROPS, 0, Props)` with an object of type
//!   `OBJECT_PROPS`, id `PROPS`, holding `channelVolumes` (an `Array` of
//!   `Float`) or `mute` (`Bool`).
//! - Route control: `device.set_param(ROUTE, 0, Route)` with an object of
//!   type `OBJECT_PARAM_ROUTE`, id `ROUTE`, holding, in this order,
//!   `index` (`Int`: the route's index), `device` (`Int`:
//!   `card.profile.device`), `props` (the `Props` object above) and `save`
//!   (`Bool` true).
//!
//! **Defaults.** From the `default` metadata, subject 0: the keys
//! `default.audio.sink`, `default.audio.source` (what the session manager
//! uses now: [`Audio::default_sink`], [`Audio::default_source`], Quickshell's
//! `defaultAudioSink`/`Source`) and `default.configured.audio.sink`,
//! `default.configured.audio.source` (the user's choice:
//! [`Audio::configured_sink`], Quickshell's `preferredDefaultAudioSink`).
//! Values are JSON objects `{"name": "<node.name>"}` (type
//! `Spa:String:JSON`); a value that is not such an object is read as no
//! default. [`Audio::set_default_sink`] writes
//! `default.configured.audio.sink` = `{"name":"<name>"}` with type
//! `Spa:String:JSON` (as `wpctl set-default` and Quickshell do); the session
//! manager then moves `default.audio.sink`.
//!
//! **Links and capture.** [`Audio::links`] lists every link with its
//! output and input node; [`Audio::capture_streams`]`(source)` are the
//! `Stream/Input/Audio` nodes with a link whose output node is `source`;
//! [`Audio::recording_streams`] are the `Stream/Input/Audio` nodes linked
//! from any `Audio/Source` node, leaving out streams with
//! `stream.monitor = true` (peak meters) — the microphone indicator.
//!
//! **Details of this implementation** (within the rules above):
//! - Every event of the protocol layer (core, registry, proxies, the
//!   readiness sync) goes through one queue and is handled in arrival
//!   order; the [`AudioChange`]s an event causes are delivered after the
//!   model holds the new state and before the next event is handled. A
//!   subscriber may call any method of [`Audio`] (reads see the new state;
//!   writes go out at once).
//! - A route without a `props` object gives no volume, and the node's own
//!   `Props` are used ([`VolumeControl::Node`]).
//! - `channels` come from `channelMap` when it has as many entries as
//!   `channelVolumes`, from [`default_channel_map`] otherwise.
//! - A device's routes are replaced per (`device`, `direction`); they are
//!   dropped and re-read when the `Route` entry of the device's info flips
//!   its serial bit (the daemon re-enumerates them right after).
//!
//! [`default_channel_map`]: crate::volume::default_channel_map

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::{Rc, Weak};

use hypertk_core::{EventLoop, Subscription};

use crate::error::Error;
use crate::pod::{Pod, PodArray, PodObject, PodProperty};
use crate::properties::Properties;
use crate::proxy::{
    Device, DeviceEvent, Link, LinkEvent, LinkState, Metadata, MetadataEvent, Node, NodeEvent,
    NodeInfo, NodeState,
};
use crate::remote::{Core, CoreEvent, Global, ObjectType, Registry, RegistryEvent};
use crate::spa::{AudioChannel, Direction, param, prop, route, types};
use crate::volume::{cubic_to_linear, default_channel_map, linear_to_cubic, scale_to_average};

/// What a node is, from its `media.class`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NodeKind {
    /// `Audio/Sink`: an output device.
    AudioSink,
    /// `Audio/Source`, `Audio/Source/Virtual`: an input device.
    AudioSource,
    /// `Audio/Duplex`.
    AudioDuplex,
    /// `Stream/Output/Audio`: an application playing.
    AudioOutputStream,
    /// `Stream/Input/Audio`: an application recording.
    AudioInputStream,
}

impl NodeKind {
    /// From `media.class` (the prefixes of the module docs); `None` for
    /// nodes that are not tracked.
    ///
    /// A prefix matches the whole class or the class up to a `/`
    /// (`Audio/Source/Virtual` is a source; `Audio/SinkX` is nothing).
    pub fn from_media_class(media_class: &str) -> Option<NodeKind> {
        const PREFIXES: [(&str, NodeKind); 5] = [
            ("Audio/Sink", NodeKind::AudioSink),
            ("Audio/Source", NodeKind::AudioSource),
            ("Audio/Duplex", NodeKind::AudioDuplex),
            ("Stream/Output/Audio", NodeKind::AudioOutputStream),
            ("Stream/Input/Audio", NodeKind::AudioInputStream),
        ];
        PREFIXES.iter().find_map(|(prefix, kind)| {
            let rest = media_class.strip_prefix(prefix)?;
            (rest.is_empty() || rest.starts_with('/')).then_some(*kind)
        })
    }

    /// Quickshell's `isSink` (its node type carries the `Sink` flag): sinks,
    /// duplex nodes and playback streams (`Stream/Output/Audio`, which
    /// Quickshell documents as `Audio | Sink | Stream`); sources and
    /// recording streams (`Audio | Source | Stream`) are not.
    pub fn is_sink(self) -> bool {
        matches!(
            self,
            NodeKind::AudioSink | NodeKind::AudioDuplex | NodeKind::AudioOutputStream
        )
    }

    /// An application's stream (Quickshell's `isStream`).
    pub fn is_stream(self) -> bool {
        matches!(
            self,
            NodeKind::AudioOutputStream | NodeKind::AudioInputStream
        )
    }

    /// Whether a route of `direction` serves a node of this kind.
    fn accepts_route(self, direction: Direction) -> bool {
        match self {
            NodeKind::AudioSink | NodeKind::AudioOutputStream => direction == Direction::Output,
            NodeKind::AudioSource | NodeKind::AudioInputStream => direction == Direction::Input,
            NodeKind::AudioDuplex => true,
        }
    }
}

/// Where a node's volume is read and written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VolumeControl {
    /// The node's `Props`.
    Node,
    /// A route of a device: the device's global id, the route's `index`
    /// and `device` (= the node's `card.profile.device`).
    Route {
        /// The device's global id.
        device: u32,
        /// The route's `index`.
        route_index: i32,
        /// The route's `device` (the node's `card.profile.device`).
        route_device: i32,
    },
}

/// A node's volume and mute.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeVolume {
    /// One value per channel on the cubic scale (0 silence, 1 no
    /// attenuation; may exceed 1).
    pub channel_volumes: Vec<f32>,
    /// The channels, as many as `channel_volumes`.
    pub channels: Vec<AudioChannel>,
    /// Whether the node is muted.
    pub muted: bool,
    /// `volumeStep` (linear), when sent.
    pub volume_step: Option<f32>,
    /// Where the volume is read and written.
    pub control: VolumeControl,
}

impl NodeVolume {
    /// The average of `channel_volumes` (Quickshell's `volume`).
    pub fn volume(&self) -> f32 {
        crate::volume::average(&self.channel_volumes)
    }
}

/// An audio node (a snapshot).
#[derive(Clone, Debug, PartialEq)]
pub struct AudioNode {
    /// The global id.
    pub id: u32,
    /// `object.serial`.
    pub serial: Option<u64>,
    /// `node.name`.
    pub name: String,
    /// `node.description`.
    pub description: String,
    /// `node.nick`.
    pub nickname: String,
    /// `media.class`.
    pub media_class: String,
    /// The kind derived from the media class.
    pub kind: NodeKind,
    /// `application.name`.
    pub application_name: String,
    /// The first of `application.icon-name`, `media.icon-name` and `device.icon-name`; empty when none.
    pub icon_name: String,
    /// The node's properties as the daemon sent them.
    pub properties: Properties,
    /// `device.id`.
    pub device_id: Option<u32>,
    /// `card.profile.device`.
    pub route_device: Option<i32>,
    /// The node's state from its info.
    pub state: NodeState,
    /// Info and volume have arrived.
    pub ready: bool,
    /// `None` until the first `Props` (or route) arrived.
    pub volume: Option<NodeVolume>,
}

impl AudioNode {
    /// [`NodeKind::is_sink`].
    pub fn is_sink(&self) -> bool {
        self.kind.is_sink()
    }

    /// [`NodeKind::is_stream`].
    pub fn is_stream(&self) -> bool {
        self.kind.is_stream()
    }

    /// A monitor: `node.name` ends with `.monitor`, or `stream.monitor` is
    /// true (`audioDevices.js` leaves the former out of device lists).
    pub fn is_monitor(&self) -> bool {
        self.name.ends_with(".monitor") || self.properties.get_bool("stream.monitor") == Some(true)
    }
}

/// A link between two nodes (a snapshot).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioLink {
    /// The global id.
    pub id: u32,
    /// The id of the node the link starts at.
    pub output_node: u32,
    /// The id of the output port.
    pub output_port: u32,
    /// The id of the node the link ends at.
    pub input_node: u32,
    /// The id of the input port.
    pub input_port: u32,
    /// The link's state.
    pub state: LinkState,
}

/// The names in the `default` metadata.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DefaultNodes {
    /// `default.audio.sink`'s `name`.
    pub audio_sink: Option<String>,
    /// `default.audio.source`'s `name`.
    pub audio_source: Option<String>,
    /// `default.configured.audio.sink`'s `name`.
    pub configured_audio_sink: Option<String>,
    /// `default.configured.audio.source`'s `name`.
    pub configured_audio_source: Option<String>,
}

impl DefaultNodes {
    /// Whether any of the four names is `name`.
    fn names(&self, name: &str) -> bool {
        [
            &self.audio_sink,
            &self.audio_source,
            &self.configured_audio_sink,
            &self.configured_audio_source,
        ]
        .into_iter()
        .any(|entry| entry.as_deref() == Some(name))
    }

    /// The field a metadata key sets.
    fn slot(&mut self, key: &str) -> Option<&mut Option<String>> {
        match key {
            KEY_DEFAULT_SINK => Some(&mut self.audio_sink),
            KEY_DEFAULT_SOURCE => Some(&mut self.audio_source),
            KEY_CONFIGURED_SINK => Some(&mut self.configured_audio_sink),
            KEY_CONFIGURED_SOURCE => Some(&mut self.configured_audio_source),
            _ => None,
        }
    }
}

/// What changed; read the new values with the getters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioChange {
    /// The initial state is complete (once per connection).
    Ready,
    /// A node appeared (its global id).
    NodeAdded(u32),
    /// A node vanished (its global id).
    NodeRemoved(u32),
    /// A node's info or properties.
    Node(u32),
    /// A node's volume or mute.
    Volume(u32),
    /// A default (any of [`DefaultNodes`]) changed.
    Defaults,
    /// A link appeared (its global id).
    LinkAdded(u32),
    /// A link vanished (its global id).
    LinkRemoved(u32),
    /// A link's state.
    Link(u32),
    /// The connection ended; every list is empty.
    Disconnected,
}

/// One `Route` param of a device (`param/route.h`), the parts the volume
/// rule needs.
#[derive(Clone, Debug, PartialEq)]
pub struct RouteInfo {
    /// `index`.
    pub index: i32,
    /// `device`: the card profile device it routes to.
    pub device: i32,
    /// `direction` (`Output` for playback routes, `Input` for capture).
    pub direction: Direction,
    /// `props`: the route's `Props` object, when present.
    pub props: Option<PodObject>,
}

impl RouteInfo {
    /// From a `Route` param (an object of type `OBJECT_PARAM_ROUTE`);
    /// `None` when `index`, `device` or `direction` is missing.
    pub fn from_pod(param: &Pod) -> Option<RouteInfo> {
        let Pod::Object(object) = param else {
            return None;
        };
        if object.object_type != types::OBJECT_PARAM_ROUTE {
            return None;
        }
        let index = pod_i32(object_value(object, route::INDEX)?)?;
        let device = pod_i32(object_value(object, route::DEVICE)?)?;
        let direction = pod_id(object_value(object, route::DIRECTION)?)?;
        let props = object_value(object, route::PROPS).and_then(|value| match value {
            Pod::Object(props) => Some(props.clone()),
            _ => None,
        });
        Some(RouteInfo {
            index,
            device,
            direction: Direction::from_u32(direction),
            props,
        })
    }
}

/// The volume rule of the module docs as a pure function: route control
/// when `node_props` has `device.id` equal to `device_id` and
/// `card.profile.device`, and `routes` (that device's `Route` params) has a
/// route with that `device` and the node's direction (sinks and output
/// streams: `Output`; sources and input streams: `Input`; duplex: either);
/// node control otherwise.
pub fn volume_control(
    node_props: &Properties,
    kind: NodeKind,
    device_id: Option<u32>,
    routes: &[RouteInfo],
) -> VolumeControl {
    let Some(device) = device_id else {
        return VolumeControl::Node;
    };
    if prop_u32(node_props, KEY_DEVICE_ID) != Some(device) {
        return VolumeControl::Node;
    }
    let Some(route_device) = prop_i32(node_props, KEY_PROFILE_DEVICE) else {
        return VolumeControl::Node;
    };
    routes
        .iter()
        .find(|route| route.device == route_device && kind.accepts_route(route.direction))
        .map_or(VolumeControl::Node, |route| VolumeControl::Route {
            device,
            route_index: route.index,
            route_device,
        })
}

/// The volume of a `Props` object (a node's `Props` param or a route's
/// `props`), per the module docs; `None` without `channelVolumes`.
pub fn volume_from_props(props: &PodObject, control: VolumeControl) -> Option<NodeVolume> {
    let linear = pod_f32_items(object_value(props, prop::CHANNEL_VOLUMES)?)?;
    let channel_volumes: Vec<f32> = linear.into_iter().map(linear_to_cubic).collect();
    let channels = object_value(props, prop::CHANNEL_MAP)
        .and_then(pod_id_items)
        .filter(|map| map.len() == channel_volumes.len())
        .map(|map| map.into_iter().map(AudioChannel::from_u32).collect())
        .unwrap_or_else(|| default_channel_map(channel_volumes.len()));
    let muted = object_value(props, prop::MUTE)
        .and_then(pod_bool)
        .unwrap_or(false);
    let volume_step = object_value(props, prop::VOLUME_STEP).and_then(pod_f32);
    Some(NodeVolume {
        channel_volumes,
        channels,
        muted,
        volume_step,
        control,
    })
}

/// The `Props` object written for a volume or mute change: type
/// `OBJECT_PROPS`, id `PROPS`, properties `channelVolumes` (an `Array` of
/// `Float`, the given linear values) when `linear_volumes` is given, then
/// `mute` (`Bool`) when `mute` is given; flags 0.
pub fn props_param(linear_volumes: Option<&[f32]>, mute: Option<bool>) -> Pod {
    let mut properties = Vec::new();
    if let Some(values) = linear_volumes {
        properties.push(PodProperty {
            key: prop::CHANNEL_VOLUMES,
            flags: 0,
            value: Pod::Array(PodArray {
                child_type: types::FLOAT,
                child_size: 4,
                items: values.iter().map(|value| Pod::Float(*value)).collect(),
            }),
        });
    }
    if let Some(mute) = mute {
        properties.push(PodProperty {
            key: prop::MUTE,
            flags: 0,
            value: Pod::Bool(mute),
        });
    }
    Pod::Object(PodObject {
        object_type: types::OBJECT_PROPS,
        object_id: param::PROPS,
        properties,
    })
}

/// The `Route` object written for route control: type
/// `OBJECT_PARAM_ROUTE`, id `ROUTE`, properties in this order: `index`
/// (`Int`), `device` (`Int`), `props` (the given `Props` object), `save`
/// (`Bool` true); flags 0.
pub fn route_param(route_index: i32, route_device: i32, props: Pod) -> Pod {
    let property = |key, value| PodProperty {
        key,
        flags: 0,
        value,
    };
    Pod::Object(PodObject {
        object_type: types::OBJECT_PARAM_ROUTE,
        object_id: param::ROUTE,
        properties: vec![
            property(route::INDEX, Pod::Int(route_index)),
            property(route::DEVICE, Pod::Int(route_device)),
            property(route::PROPS, props),
            property(route::SAVE, Pod::Bool(true)),
        ],
    })
}

/// The `name` of a `default` metadata value (`{"name": "..."}`, type
/// `Spa:String:JSON`); `None` for anything else (invalid JSON, no string
/// `name`).
pub fn default_name(value: &str) -> Option<String> {
    let json: serde_json::Value = serde_json::from_str(value).ok()?;
    json.get("name")?.as_str().map(str::to_owned)
}

/// The value written for a configured default: `{"name":"<node name>"}`
/// (JSON, the name escaped as JSON requires).
pub fn default_value(node_name: &str) -> String {
    serde_json::json!({ "name": node_name }).to_string()
}

/// The audio model on a [`Core`]. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct Audio {
    inner: Rc<Inner>,
}

impl Audio {
    /// Starts tracking on `core` (its registry).
    pub fn new(core: &Core) -> Audio {
        let registry = core.registry();
        let inner = Rc::new(Inner {
            core: core.clone(),
            registry: registry.clone(),
            state: RefCell::new(State::default()),
            callbacks: Callbacks::new(),
            queue: RefCell::new(VecDeque::new()),
            draining: Cell::new(false),
            sources: RefCell::new(Vec::new()),
        });
        let weak = Rc::downgrade(&inner);
        let core_subscription = core.subscribe(move |event| {
            Inner::deliver(&weak, Input::Core(event.clone()));
        });
        let weak = Rc::downgrade(&inner);
        let registry_subscription = registry.subscribe(move |event| {
            Inner::deliver(&weak, Input::Registry(event.clone()));
        });
        inner
            .sources
            .borrow_mut()
            .extend([core_subscription, registry_subscription]);
        inner.push(Input::Start);
        Audio { inner }
    }

    /// The connection.
    pub fn core(&self) -> Core {
        self.inner.core.clone()
    }

    /// The initial state is complete (module docs).
    pub fn is_ready(&self) -> bool {
        self.inner.state.borrow().ready
    }

    /// Every tracked node, in announcement order.
    pub fn nodes(&self) -> Vec<AudioNode> {
        let state = self.inner.state.borrow();
        state
            .nodes
            .iter()
            .map(|node| node.snapshot.clone())
            .collect()
    }

    /// One node.
    pub fn node(&self, id: u32) -> Option<AudioNode> {
        let state = self.inner.state.borrow();
        state.node(id).map(|node| node.snapshot.clone())
    }

    /// The node with this `node.name` (the first, in announcement order).
    pub fn node_by_name(&self, name: &str) -> Option<AudioNode> {
        self.inner.state.borrow().node_by_name(name)
    }

    /// The `default` metadata's names.
    pub fn defaults(&self) -> DefaultNodes {
        self.inner.state.borrow().defaults.clone()
    }

    /// The node named by `default.audio.sink`, when it exists.
    pub fn default_sink(&self) -> Option<AudioNode> {
        self.named(|defaults| &defaults.audio_sink)
    }

    /// The node named by `default.audio.source`, when it exists.
    pub fn default_source(&self) -> Option<AudioNode> {
        self.named(|defaults| &defaults.audio_source)
    }

    /// The node named by `default.configured.audio.sink`, when it exists.
    pub fn configured_sink(&self) -> Option<AudioNode> {
        self.named(|defaults| &defaults.configured_audio_sink)
    }

    /// The node named by `default.configured.audio.source`, when it exists.
    pub fn configured_source(&self) -> Option<AudioNode> {
        self.named(|defaults| &defaults.configured_audio_source)
    }

    /// Writes `default.configured.audio.sink` (module docs). Errors:
    /// `NoMetadata`, `Disconnected`.
    pub fn set_default_sink(&self, node_name: &str) -> Result<(), Error> {
        self.set_configured(KEY_CONFIGURED_SINK, node_name)
    }

    /// Writes `default.configured.audio.source`.
    pub fn set_default_source(&self, node_name: &str) -> Result<(), Error> {
        self.set_configured(KEY_CONFIGURED_SOURCE, node_name)
    }

    /// Sets every channel so that the average becomes `volume`
    /// ([`scale_to_average`](crate::volume::scale_to_average); Quickshell's
    /// `audio.volume = v`). Errors: `NotFound` (unknown node, or no volume
    /// known yet), `Disconnected`.
    pub fn set_volume(&self, node: u32, volume: f32) -> Result<(), Error> {
        self.write(node, |current| {
            (
                Some(scale_to_average(&current.channel_volumes, volume)),
                None,
            )
        })
    }

    /// Sets the channels' values (cubic scale, one per channel; a count that
    /// differs from the node's is sent as given and the daemon decides, as
    /// `pw-cli set-param` would). Errors as `set_volume`.
    pub fn set_channel_volumes(&self, node: u32, volumes: &[f32]) -> Result<(), Error> {
        self.write(node, |_| (Some(volumes.to_vec()), None))
    }

    /// Mutes or unmutes.
    pub fn set_muted(&self, node: u32, muted: bool) -> Result<(), Error> {
        self.write(node, |_| (None, Some(muted)))
    }

    /// Every link, in announcement order.
    pub fn links(&self) -> Vec<AudioLink> {
        let state = self.inner.state.borrow();
        state.links.iter().map(|link| link.snapshot).collect()
    }

    /// The recording streams linked from `source` (module docs).
    pub fn capture_streams(&self, source: u32) -> Vec<AudioNode> {
        let state = self.inner.state.borrow();
        state.input_streams_linked_from(|output| output == source, false)
    }

    /// The recording streams linked from any source, monitors left out: the
    /// microphone is in use when this is not empty.
    pub fn recording_streams(&self) -> Vec<AudioNode> {
        let state = self.inner.state.borrow();
        let sources: HashSet<u32> = state
            .nodes
            .iter()
            .filter(|node| node.snapshot.kind == NodeKind::AudioSource)
            .map(|node| node.id)
            .collect();
        state.input_streams_linked_from(|output| sources.contains(&output), true)
    }

    /// Calls `callback` for every change, in order.
    pub fn subscribe(&self, callback: impl FnMut(&AudioChange) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }

    fn named(&self, pick: impl Fn(&DefaultNodes) -> &Option<String>) -> Option<AudioNode> {
        let state = self.inner.state.borrow();
        let name = pick(&state.defaults).as_deref()?;
        state.node_by_name(name)
    }

    fn set_configured(&self, key: &str, node_name: &str) -> Result<(), Error> {
        if !self.inner.core.is_connected() {
            return Err(Error::Disconnected);
        }
        let metadata = {
            let state = self.inner.state.borrow();
            state
                .metadata
                .as_ref()
                .map(|metadata| metadata.proxy.clone())
        };
        let metadata = metadata.ok_or(Error::NoMetadata)?;
        metadata.set_property(0, key, Some(JSON_TYPE), Some(&default_value(node_name)))
    }

    /// Writes new cubic channel values and/or mute, computed from the
    /// node's current volume, through its volume control.
    fn write(
        &self,
        node: u32,
        change: impl FnOnce(&NodeVolume) -> (Option<Vec<f32>>, Option<bool>),
    ) -> Result<(), Error> {
        if !self.inner.core.is_connected() {
            return Err(Error::Disconnected);
        }
        let target = {
            let state = self.inner.state.borrow();
            let tracked = state.node(node).ok_or(Error::NotFound(node))?;
            let current = tracked
                .snapshot
                .volume
                .as_ref()
                .ok_or(Error::NotFound(node))?;
            let (cubic, mute) = change(current);
            let linear: Option<Vec<f32>> =
                cubic.map(|values| values.into_iter().map(cubic_to_linear).collect());
            let props = props_param(linear.as_deref(), mute);
            match current.control {
                VolumeControl::Node => {
                    let proxy = tracked.proxy.clone().ok_or(Error::NotFound(node))?;
                    WriteTarget::Node(proxy, props)
                }
                VolumeControl::Route {
                    device,
                    route_index,
                    route_device,
                } => {
                    let proxy = state
                        .devices
                        .get(&device)
                        .and_then(|tracked| tracked.proxy.clone())
                        .ok_or(Error::NotFound(device))?;
                    WriteTarget::Device(proxy, route_param(route_index, route_device, props))
                }
            }
        };
        match target {
            WriteTarget::Node(proxy, props) => proxy.set_param(param::PROPS, 0, &props),
            WriteTarget::Device(proxy, route) => proxy.set_param(param::ROUTE, 0, &route),
        }
    }
}

enum WriteTarget {
    Node(Node, Pod),
    Device(Device, Pod),
}

const KEY_DEFAULT_SINK: &str = "default.audio.sink";
const KEY_DEFAULT_SOURCE: &str = "default.audio.source";
const KEY_CONFIGURED_SINK: &str = "default.configured.audio.sink";
const KEY_CONFIGURED_SOURCE: &str = "default.configured.audio.source";
const JSON_TYPE: &str = "Spa:String:JSON";
const DEFAULT_METADATA: &str = "default";
const KEY_DEVICE_ID: &str = "device.id";
const KEY_PROFILE_DEVICE: &str = "card.profile.device";
/// The sequence number of the `enum_params` that reads a card's routes again
/// (the daemon's own updates come with 1).
const ROUTE_READ_SEQ: i32 = 2;

/// One event for the model, in arrival order.
enum Input {
    /// Read the globals that existed when the model was created.
    Start,
    Core(CoreEvent),
    Registry(RegistryEvent),
    Node(u32, NodeEvent),
    Device(u32, DeviceEvent),
    Link(u32, LinkEvent),
    Metadata(u32, MetadataEvent),
    /// The readiness sync completed (`false`: it failed).
    SyncDone(bool),
}

struct Inner {
    core: Core,
    registry: Registry,
    state: RefCell<State>,
    callbacks: Rc<Callbacks<AudioChange>>,
    queue: RefCell<VecDeque<Input>>,
    draining: Cell<bool>,
    /// The core's and the registry's subscriptions.
    sources: RefCell<Vec<Subscription>>,
}

/// Resets `Inner::draining` even when a callback panics.
struct DrainGuard<'a>(&'a Cell<bool>);

impl Drop for DrainGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// What one event caused: the changes to deliver and the proxies and
/// subscriptions to drop once the state is no longer borrowed.
#[derive(Default)]
struct Outcome {
    changes: Vec<AudioChange>,
    garbage: Vec<Box<dyn Any>>,
}

impl Outcome {
    fn change(&mut self, change: AudioChange) {
        self.changes.push(change);
    }

    fn drop_later(&mut self, value: impl Any) {
        self.garbage.push(Box::new(value));
    }
}

impl Inner {
    fn deliver(weak: &Weak<Inner>, input: Input) {
        if let Some(inner) = weak.upgrade() {
            inner.push(input);
        }
    }

    /// Queues `input` and, unless an event is being handled already (a
    /// re-entrant call), handles the queue.
    fn push(self: &Rc<Self>, input: Input) {
        self.queue.borrow_mut().push_back(input);
        if self.draining.replace(true) {
            return;
        }
        let _guard = DrainGuard(&self.draining);
        loop {
            let Some(input) = self.queue.borrow_mut().pop_front() else {
                break;
            };
            let mut outcome = Outcome::default();
            {
                let mut state = self.state.borrow_mut();
                self.handle(&mut state, input, &mut outcome);
            }
            drop(outcome.garbage);
            for change in &outcome.changes {
                self.callbacks.emit(change);
            }
        }
    }

    fn handle(self: &Rc<Self>, state: &mut State, input: Input, out: &mut Outcome) {
        if state.disconnected && !matches!(input, Input::Core(_)) {
            return;
        }
        match input {
            Input::Start => self.start(state, out),
            Input::Core(event) => self.core_event(state, event, out),
            Input::Registry(event) => self.registry_event(state, event, out),
            Input::Node(id, event) => self.node_event(state, id, event, out),
            Input::Device(id, event) => self.device_event(state, id, event, out),
            Input::Link(id, event) => self.link_event(state, id, event, out),
            Input::Metadata(id, event) => self.metadata_event(state, id, event, out),
            Input::SyncDone(ok) => {
                if ok && !state.ready {
                    state.ready = true;
                    out.change(AudioChange::Ready);
                }
            }
        }
    }

    fn start(self: &Rc<Self>, state: &mut State, out: &mut Outcome) {
        if !self.core.is_connected() {
            state.disconnected = true;
            return;
        }
        for global in self.registry.globals() {
            self.global_added(state, global, out);
        }
        if self.registry.is_synced() {
            self.start_ready_sync(state);
        }
    }

    /// Sends the `Core::sync` after the initial binds; its completion makes
    /// the model ready.
    fn start_ready_sync(self: &Rc<Self>, state: &mut State) {
        if state.ready_sync_started {
            return;
        }
        state.ready_sync_started = true;
        let Some(event_loop) = EventLoop::current() else {
            log::warn!(
                "hypertk-pipewire: no event loop on this thread; the audio model never becomes ready"
            );
            return;
        };
        let sync = self.core.sync();
        let weak = Rc::downgrade(self);
        event_loop
            .spawn_local(async move {
                let ok = sync.await.is_ok();
                Inner::deliver(&weak, Input::SyncDone(ok));
            })
            .detach();
    }

    fn core_event(self: &Rc<Self>, state: &mut State, event: CoreEvent, out: &mut Outcome) {
        match event {
            CoreEvent::Disconnected => {
                if state.disconnected {
                    return;
                }
                let old = std::mem::take(state);
                out.drop_later(old.nodes);
                out.drop_later(old.devices);
                out.drop_later(old.links);
                out.drop_later(old.metadata);
                state.disconnected = true;
                state.ready_sync_started = true;
                out.change(AudioChange::Disconnected);
            }
            CoreEvent::Error {
                id,
                seq,
                res,
                message,
            } => {
                log::warn!(
                    "hypertk-pipewire: error on proxy {id} (seq {seq}, res {res}): {message}"
                );
            }
            CoreEvent::Info(_) => {}
        }
    }

    fn registry_event(self: &Rc<Self>, state: &mut State, event: RegistryEvent, out: &mut Outcome) {
        match event {
            RegistryEvent::Added(global) => self.global_added(state, global, out),
            RegistryEvent::Removed(id) => self.global_removed(state, id, out),
            RegistryEvent::Synced => self.start_ready_sync(state),
        }
    }

    fn global_added(self: &Rc<Self>, state: &mut State, global: Global, out: &mut Outcome) {
        match global.object_type {
            ObjectType::Node => self.node_added(state, global, out),
            ObjectType::Device => {
                state.device_globals.insert(global.id);
                let wanted = state
                    .nodes
                    .iter()
                    .any(|node| node.snapshot.device_id == Some(global.id));
                if wanted {
                    self.bind_device(state, global.id);
                }
            }
            ObjectType::Link => self.link_added(state, global, out),
            ObjectType::Metadata => {
                let is_default = global.props.get("metadata.name") == Some(DEFAULT_METADATA);
                if is_default && state.metadata.is_none() {
                    self.bind_metadata(state, global.id);
                }
            }
            _ => {}
        }
    }

    fn node_added(self: &Rc<Self>, state: &mut State, global: Global, out: &mut Outcome) {
        let Some(kind) = global
            .props
            .get("media.class")
            .and_then(NodeKind::from_media_class)
        else {
            return;
        };
        if state.node(global.id).is_some() {
            return;
        }
        let id = global.id;
        let (proxy, subscription) = match self.registry.bind_node(id) {
            Ok(proxy) => {
                let weak = Rc::downgrade(self);
                let subscription = proxy.subscribe(move |event| {
                    Inner::deliver(&weak, Input::Node(id, event.clone()));
                });
                if let Err(error) = proxy.subscribe_params(&[param::PROPS]) {
                    log::warn!("hypertk-pipewire: subscribing to the props of node {id}: {error}");
                }
                (Some(proxy), Some(subscription))
            }
            Err(error) => {
                log::warn!("hypertk-pipewire: binding node {id}: {error}");
                (None, None)
            }
        };
        let mut node = TrackedNode {
            id,
            kind,
            global_props: global.props,
            proxy,
            _subscription: subscription,
            info: None,
            props: None,
            snapshot: placeholder_snapshot(id, kind),
        };
        node.snapshot = node.build(&state.devices);
        let name = node.snapshot.name.clone();
        let device_id = node.snapshot.device_id;
        state.nodes.push(node);
        out.change(AudioChange::NodeAdded(id));
        if state.defaults.names(&name) {
            out.change(AudioChange::Defaults);
        }
        if let Some(device) = device_id {
            self.ensure_device(state, device);
        }
    }

    fn link_added(self: &Rc<Self>, state: &mut State, global: Global, out: &mut Outcome) {
        let id = global.id;
        if state.links.iter().any(|link| link.id == id) {
            return;
        }
        let snapshot = AudioLink {
            id,
            output_node: prop_u32(&global.props, "link.output.node").unwrap_or(0),
            output_port: prop_u32(&global.props, "link.output.port").unwrap_or(0),
            input_node: prop_u32(&global.props, "link.input.node").unwrap_or(0),
            input_port: prop_u32(&global.props, "link.input.port").unwrap_or(0),
            state: LinkState::default(),
        };
        let (proxy, subscription) = match self.registry.bind_link(id) {
            Ok(proxy) => {
                let weak = Rc::downgrade(self);
                let subscription = proxy.subscribe(move |event| {
                    Inner::deliver(&weak, Input::Link(id, event.clone()));
                });
                (Some(proxy), Some(subscription))
            }
            Err(error) => {
                log::warn!("hypertk-pipewire: binding link {id}: {error}");
                (None, None)
            }
        };
        state.links.push(TrackedLink {
            id,
            proxy,
            _subscription: subscription,
            snapshot,
        });
        out.change(AudioChange::LinkAdded(id));
    }

    fn bind_metadata(self: &Rc<Self>, state: &mut State, id: u32) {
        match self.registry.bind_metadata(id) {
            Ok(proxy) => {
                let weak = Rc::downgrade(self);
                let subscription = proxy.subscribe(move |event| {
                    Inner::deliver(&weak, Input::Metadata(id, event.clone()));
                });
                state.metadata = Some(TrackedMetadata {
                    id,
                    proxy,
                    _subscription: subscription,
                });
            }
            Err(error) => log::warn!("hypertk-pipewire: binding the default metadata: {error}"),
        }
    }

    /// Binds the device global `id` when it is known and not bound yet.
    fn ensure_device(self: &Rc<Self>, state: &mut State, id: u32) {
        if state.device_globals.contains(&id) && !state.devices.contains_key(&id) {
            self.bind_device(state, id);
        }
    }

    fn bind_device(self: &Rc<Self>, state: &mut State, id: u32) {
        if state.devices.contains_key(&id) {
            return;
        }
        let (proxy, subscription) = match self.registry.bind_device(id) {
            Ok(proxy) => {
                let weak = Rc::downgrade(self);
                let subscription = proxy.subscribe(move |event| {
                    Inner::deliver(&weak, Input::Device(id, event.clone()));
                });
                if let Err(error) = proxy.subscribe_params(&[param::ROUTE]) {
                    log::warn!(
                        "hypertk-pipewire: subscribing to the routes of device {id}: {error}"
                    );
                }
                (Some(proxy), Some(subscription))
            }
            Err(error) => {
                log::warn!("hypertk-pipewire: binding device {id}: {error}");
                (None, None)
            }
        };
        state.devices.insert(
            id,
            TrackedDevice {
                id,
                proxy,
                _subscription: subscription,
                route_serial: None,
                reset_routes: false,
                routes: Vec::new(),
                routes_known: false,
            },
        );
    }

    fn global_removed(self: &Rc<Self>, state: &mut State, id: u32, out: &mut Outcome) {
        self.remove_node(state, id, out);
        if state.device_globals.remove(&id) {
            self.remove_device(state, id, out);
        }
        if let Some(index) = state.links.iter().position(|link| link.id == id) {
            out.drop_later(state.links.remove(index));
            out.change(AudioChange::LinkRemoved(id));
        }
        if state
            .metadata
            .as_ref()
            .is_some_and(|metadata| metadata.id == id)
        {
            self.drop_metadata(state, out);
        }
    }

    fn remove_node(self: &Rc<Self>, state: &mut State, id: u32, out: &mut Outcome) {
        let Some(index) = state.nodes.iter().position(|node| node.id == id) else {
            return;
        };
        let node = state.nodes.remove(index);
        let named = state.defaults.names(&node.snapshot.name);
        out.drop_later(node);
        out.change(AudioChange::NodeRemoved(id));
        if named {
            out.change(AudioChange::Defaults);
        }
    }

    fn remove_device(self: &Rc<Self>, state: &mut State, id: u32, out: &mut Outcome) {
        if let Some(device) = state.devices.remove(&id) {
            out.drop_later(device);
            state.refresh_device_nodes(id, out);
        }
    }

    fn drop_metadata(self: &Rc<Self>, state: &mut State, out: &mut Outcome) {
        if let Some(metadata) = state.metadata.take() {
            out.drop_later(metadata);
        }
        if state.defaults != DefaultNodes::default() {
            state.defaults = DefaultNodes::default();
            out.change(AudioChange::Defaults);
        }
    }

    fn node_event(
        self: &Rc<Self>,
        state: &mut State,
        id: u32,
        event: NodeEvent,
        out: &mut Outcome,
    ) {
        match event {
            NodeEvent::Info(_) => {
                let devices = &state.devices;
                let Some(node) = state.nodes.iter_mut().find(|node| node.id == id) else {
                    return;
                };
                node.info = node.proxy.as_ref().and_then(Node::info);
                let built = node.build(devices);
                let old = std::mem::replace(&mut node.snapshot, built);
                let new = &node.snapshot;
                let device_id = new.device_id;
                let name_changed = old.name != new.name;
                let defaults_affected = name_changed
                    && (state.defaults.names(&old.name) || state.defaults.names(&new.name));
                out.change(AudioChange::Node(id));
                if old.volume != new.volume {
                    out.change(AudioChange::Volume(id));
                }
                if defaults_affected {
                    out.change(AudioChange::Defaults);
                }
                if let Some(device) = device_id {
                    self.ensure_device(state, device);
                }
            }
            NodeEvent::Param {
                id: param::PROPS,
                param: Pod::Object(object),
                ..
            } => {
                let devices = &state.devices;
                let Some(node) = state.nodes.iter_mut().find(|node| node.id == id) else {
                    return;
                };
                // A Props object without the volume (a filter-chain graph's
                // controls) does not replace one that has it; the daemon's
                // indices do not tell the objects apart after a change.
                if node.props.is_none() || volume_from_props(&object, VolumeControl::Node).is_some()
                {
                    node.props = Some(object);
                }
                let new = node.build(devices);
                if new != node.snapshot {
                    let volume_changed = new.volume != node.snapshot.volume;
                    node.snapshot = new;
                    if volume_changed {
                        out.change(AudioChange::Volume(id));
                    } else {
                        out.change(AudioChange::Node(id));
                    }
                }
                // A card's volume or mute changed by anyone reaches its node's
                // Props at once (the card's ObjectConfig event), while the
                // card announces its routes again only with its next info:
                // PipeWire's alsa-acp-device counts the change on its `Route`
                // param without emitting the info. So the routes of the card
                // that controls this node are read again.
                if let Some(VolumeControl::Route { device, .. }) =
                    node.snapshot.volume.as_ref().map(|volume| volume.control)
                {
                    state.read_routes_again(device);
                }
            }
            NodeEvent::Param { .. } => {}
            NodeEvent::Removed => self.remove_node(state, id, out),
        }
    }

    fn device_event(
        self: &Rc<Self>,
        state: &mut State,
        id: u32,
        event: DeviceEvent,
        out: &mut Outcome,
    ) {
        let Some(device) = state.devices.get_mut(&id) else {
            return;
        };
        match event {
            DeviceEvent::Info(_) => {
                let serial = device
                    .proxy
                    .as_ref()
                    .and_then(Device::info)
                    .and_then(|info| {
                        info.params
                            .iter()
                            .find(|entry| entry.id == param::ROUTE)
                            .map(|entry| entry.flags & param::INFO_SERIAL != 0)
                    });
                if let (Some(old), Some(new)) = (device.route_serial, serial)
                    && old != new
                {
                    device.reset_routes = true;
                }
                if serial.is_some() {
                    device.route_serial = serial;
                }
            }
            DeviceEvent::Param {
                id: param::ROUTE,
                param,
                ..
            } => {
                let Some(route) = RouteInfo::from_pod(&param) else {
                    return;
                };
                if std::mem::take(&mut device.reset_routes) {
                    device.routes.clear();
                }
                match device.routes.iter_mut().find(|known| {
                    known.device == route.device && known.direction == route.direction
                }) {
                    Some(known) => *known = route,
                    None => device.routes.push(route),
                }
                device.routes_known = true;
                state.refresh_device_nodes(id, out);
            }
            DeviceEvent::Param { .. } => {}
            DeviceEvent::Removed => self.remove_device(state, id, out),
        }
    }

    fn link_event(
        self: &Rc<Self>,
        state: &mut State,
        id: u32,
        event: LinkEvent,
        out: &mut Outcome,
    ) {
        let Some(index) = state.links.iter().position(|link| link.id == id) else {
            return;
        };
        match event {
            LinkEvent::Info(_) => {
                let link = &mut state.links[index];
                let Some(info) = link.proxy.as_ref().and_then(Link::info) else {
                    return;
                };
                let new = AudioLink {
                    id,
                    output_node: info.output_node_id,
                    output_port: info.output_port_id,
                    input_node: info.input_node_id,
                    input_port: info.input_port_id,
                    state: info.state,
                };
                if new != link.snapshot {
                    link.snapshot = new;
                    out.change(AudioChange::Link(id));
                }
            }
            LinkEvent::Removed => {
                out.drop_later(state.links.remove(index));
                out.change(AudioChange::LinkRemoved(id));
            }
        }
    }

    fn metadata_event(
        self: &Rc<Self>,
        state: &mut State,
        id: u32,
        event: MetadataEvent,
        out: &mut Outcome,
    ) {
        if state
            .metadata
            .as_ref()
            .is_none_or(|metadata| metadata.id != id)
        {
            return;
        }
        let old = state.defaults.clone();
        match event {
            MetadataEvent::Set(property) if property.subject == 0 => {
                if let Some(slot) = state.defaults.slot(&property.key) {
                    *slot = default_name(&property.value);
                }
            }
            MetadataEvent::Removed { subject: 0, key } => {
                if let Some(slot) = state.defaults.slot(&key) {
                    *slot = None;
                }
            }
            MetadataEvent::Cleared { subject: 0 } => state.defaults = DefaultNodes::default(),
            MetadataEvent::Gone => {
                self.drop_metadata(state, out);
                return;
            }
            _ => {}
        }
        if state.defaults != old {
            out.change(AudioChange::Defaults);
        }
    }
}

#[derive(Default)]
struct State {
    ready: bool,
    ready_sync_started: bool,
    disconnected: bool,
    /// Tracked nodes in announcement order.
    nodes: Vec<TrackedNode>,
    /// Every Device global known (bound or not).
    device_globals: HashSet<u32>,
    /// Bound devices (named by a tracked node's `device.id`).
    devices: HashMap<u32, TrackedDevice>,
    links: Vec<TrackedLink>,
    metadata: Option<TrackedMetadata>,
    defaults: DefaultNodes,
}

impl State {
    fn node(&self, id: u32) -> Option<&TrackedNode> {
        self.nodes.iter().find(|node| node.id == id)
    }

    fn node_by_name(&self, name: &str) -> Option<AudioNode> {
        self.nodes
            .iter()
            .find(|node| node.snapshot.name == name)
            .map(|node| node.snapshot.clone())
    }

    /// Rebuilds the nodes whose `device.id` is `device` after its routes
    /// changed (or it left).
    /// Asks a bound device for its `Route` params again; they arrive as
    /// `param` events like the subscription's.
    fn read_routes_again(&self, device: u32) {
        let Some(proxy) = self
            .devices
            .get(&device)
            .and_then(|device| device.proxy.as_ref())
        else {
            return;
        };
        if let Err(error) = proxy.enum_params(ROUTE_READ_SEQ, param::ROUTE, 0, u32::MAX, None) {
            log::warn!("hypertk-pipewire: reading the routes of device {device} again: {error}");
        }
    }

    fn refresh_device_nodes(&mut self, device: u32, out: &mut Outcome) {
        let devices = &self.devices;
        for node in &mut self.nodes {
            if node.snapshot.device_id != Some(device) {
                continue;
            }
            let new = node.build(devices);
            if new != node.snapshot {
                let volume_changed = new.volume != node.snapshot.volume;
                node.snapshot = new;
                out.change(if volume_changed {
                    AudioChange::Volume(node.id)
                } else {
                    AudioChange::Node(node.id)
                });
            }
        }
    }

    /// The `Stream/Input/Audio` nodes with a link from an output node that
    /// `from` accepts, in node order; `skip_monitors` leaves out streams
    /// with `stream.monitor = true`.
    fn input_streams_linked_from(
        &self,
        from: impl Fn(u32) -> bool,
        skip_monitors: bool,
    ) -> Vec<AudioNode> {
        let linked: HashSet<u32> = self
            .links
            .iter()
            .filter(|link| from(link.snapshot.output_node))
            .map(|link| link.snapshot.input_node)
            .collect();
        self.nodes
            .iter()
            .map(|node| &node.snapshot)
            .filter(|node| node.kind == NodeKind::AudioInputStream && linked.contains(&node.id))
            .filter(|node| {
                !skip_monitors || node.properties.get_bool("stream.monitor") != Some(true)
            })
            .cloned()
            .collect()
    }
}

struct TrackedNode {
    id: u32,
    /// The kind from the global's `media.class`.
    kind: NodeKind,
    global_props: Properties,
    proxy: Option<Node>,
    _subscription: Option<Subscription>,
    info: Option<NodeInfo>,
    /// The latest `Props` param that holds the volume (`channelVolumes`),
    /// else the first one: a node can enumerate more than one (a
    /// filter-chain sink has its adapter's, with the volume, and its graph's
    /// controls without it).
    props: Option<PodObject>,
    snapshot: AudioNode,
}

impl TrackedNode {
    /// The snapshot from the global, the info, the props and the devices'
    /// routes (module docs).
    fn build(&self, devices: &HashMap<u32, TrackedDevice>) -> AudioNode {
        let properties = self
            .info
            .as_ref()
            .map_or(&self.global_props, |info| &info.props)
            .clone();
        let text = |key: &str| properties.get(key).unwrap_or_default().to_owned();
        let kind = properties
            .get("media.class")
            .and_then(NodeKind::from_media_class)
            .unwrap_or(self.kind);
        let media_class = properties
            .get("media.class")
            .or_else(|| self.global_props.get("media.class"))
            .unwrap_or_default()
            .to_owned();
        let icon_name = [
            "application.icon-name",
            "media.icon-name",
            "device.icon-name",
        ]
        .into_iter()
        .find_map(|key| properties.get(key).filter(|value| !value.is_empty()))
        .unwrap_or_default()
        .to_owned();
        let device_id = prop_u32(&properties, KEY_DEVICE_ID);
        let route_device = prop_i32(&properties, KEY_PROFILE_DEVICE);
        let volume = self.volume(&properties, kind, device_id, devices);
        AudioNode {
            id: self.id,
            serial: properties
                .get_i64("object.serial")
                .or_else(|| self.global_props.get_i64("object.serial"))
                .and_then(|serial| u64::try_from(serial).ok()),
            name: text("node.name"),
            description: text("node.description"),
            nickname: text("node.nick"),
            media_class,
            kind,
            application_name: text("application.name"),
            icon_name,
            device_id,
            route_device,
            state: self
                .info
                .as_ref()
                .map(|info| info.state)
                .unwrap_or_default(),
            ready: self.info.is_some() && volume.is_some(),
            volume,
            properties,
        }
    }

    fn volume(
        &self,
        properties: &Properties,
        kind: NodeKind,
        device_id: Option<u32>,
        devices: &HashMap<u32, TrackedDevice>,
    ) -> Option<NodeVolume> {
        let device = device_id
            .and_then(|id| devices.get(&id))
            .filter(|device| device.routes_known);
        let routes = device.map_or(&[][..], |device| &device.routes[..]);
        let control = volume_control(properties, kind, device.map(|device| device.id), routes);
        if let VolumeControl::Route {
            route_index,
            route_device,
            ..
        } = control
        {
            let from_route = routes
                .iter()
                .find(|route| route.index == route_index && route.device == route_device)
                .and_then(|route| route.props.as_ref())
                .and_then(|props| volume_from_props(props, control));
            if from_route.is_some() {
                return from_route;
            }
        }
        self.props
            .as_ref()
            .and_then(|props| volume_from_props(props, VolumeControl::Node))
    }
}

/// The snapshot of a node before anything is known (replaced at once).
fn placeholder_snapshot(id: u32, kind: NodeKind) -> AudioNode {
    AudioNode {
        id,
        serial: None,
        name: String::new(),
        description: String::new(),
        nickname: String::new(),
        media_class: String::new(),
        kind,
        application_name: String::new(),
        icon_name: String::new(),
        properties: Properties::new(),
        device_id: None,
        route_device: None,
        state: NodeState::default(),
        ready: false,
        volume: None,
    }
}

struct TrackedDevice {
    id: u32,
    proxy: Option<Device>,
    _subscription: Option<Subscription>,
    /// The `SPA_PARAM_INFO_SERIAL` bit of the `Route` entry last seen in
    /// the device's info.
    route_serial: Option<bool>,
    /// The serial flipped: the next `Route` param starts a new list.
    reset_routes: bool,
    routes: Vec<RouteInfo>,
    /// At least one `Route` param arrived.
    routes_known: bool,
}

struct TrackedLink {
    id: u32,
    proxy: Option<Link>,
    _subscription: Option<Subscription>,
    snapshot: AudioLink,
}

struct TrackedMetadata {
    id: u32,
    proxy: Metadata,
    _subscription: Subscription,
}

// --- POD and property helpers (on the value tree only) ---

fn object_value(object: &PodObject, key: u32) -> Option<&Pod> {
    object
        .properties
        .iter()
        .find(|property| property.key == key)
        .map(|property| unwrap_choice(&property.value))
}

/// A `Choice` of type `None` stands for its first value (`spa_pod_get_values`).
fn unwrap_choice(pod: &Pod) -> &Pod {
    match pod {
        Pod::Choice(choice) if choice.choice_type == crate::spa::choice::NONE => {
            choice.items.first().unwrap_or(pod)
        }
        _ => pod,
    }
}

fn pod_i32(pod: &Pod) -> Option<i32> {
    match pod {
        Pod::Int(value) => Some(*value),
        Pod::Id(value) => i32::try_from(*value).ok(),
        _ => None,
    }
}

fn pod_id(pod: &Pod) -> Option<u32> {
    match pod {
        Pod::Id(value) => Some(*value),
        Pod::Int(value) => u32::try_from(*value).ok(),
        _ => None,
    }
}

fn pod_bool(pod: &Pod) -> Option<bool> {
    match pod {
        Pod::Bool(value) => Some(*value),
        _ => None,
    }
}

fn pod_f32(pod: &Pod) -> Option<f32> {
    match pod {
        Pod::Float(value) => Some(*value),
        Pod::Double(value) => Some(*value as f32),
        _ => None,
    }
}

fn pod_f32_items(pod: &Pod) -> Option<Vec<f32>> {
    match pod {
        Pod::Array(array) => array.items.iter().map(pod_f32).collect(),
        _ => None,
    }
}

fn pod_id_items(pod: &Pod) -> Option<Vec<u32>> {
    match pod {
        Pod::Array(array) => array.items.iter().map(pod_id).collect(),
        _ => None,
    }
}

fn prop_u32(properties: &Properties, key: &str) -> Option<u32> {
    properties
        .get_i64(key)
        .and_then(|value| u32::try_from(value).ok())
}

fn prop_i32(properties: &Properties, key: &str) -> Option<i32> {
    properties
        .get_i64(key)
        .and_then(|value| i32::try_from(value).ok())
}

// --- Subscribers ---

type Callback<T> = Rc<RefCell<dyn FnMut(&T)>>;

/// Callbacks in subscription order. Emitting clones the list first, so a
/// callback may subscribe, unsubscribe or drop the model; a callback that
/// is re-entered while it runs is skipped (logged), never called
/// recursively.
struct Callbacks<T: 'static> {
    list: RefCell<Vec<(u64, Callback<T>)>>,
    next: Cell<u64>,
}

impl<T: 'static> Callbacks<T> {
    fn new() -> Rc<Callbacks<T>> {
        Rc::new(Callbacks {
            list: RefCell::new(Vec::new()),
            next: Cell::new(1),
        })
    }

    fn subscribe(self: &Rc<Self>, callback: impl FnMut(&T) + 'static) -> Subscription {
        let id = self.next.get();
        self.next.set(id + 1);
        let callback: Callback<T> = Rc::new(RefCell::new(callback));
        self.list.borrow_mut().push((id, callback));
        let weak = Rc::downgrade(self);
        Subscription::new(move || {
            if let Some(callbacks) = weak.upgrade() {
                let removed = {
                    let mut list = callbacks.list.borrow_mut();
                    list.iter()
                        .position(|(other, _)| *other == id)
                        .map(|index| list.remove(index))
                };
                drop(removed);
            }
        })
    }

    fn emit(&self, value: &T) {
        let snapshot: Vec<(u64, Callback<T>)> = self.list.borrow().clone();
        for (id, callback) in snapshot {
            let still = self.list.borrow().iter().any(|(other, _)| *other == id);
            if !still {
                continue;
            }
            match callback.try_borrow_mut() {
                Ok(mut callback) => callback(value),
                Err(_) => log::warn!("hypertk-pipewire: an audio callback was re-entered; skipped"),
            }
        }
    }
}

#[cfg(test)]
mod tests;
