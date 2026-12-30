//! HyperTK, no upstream counterpart: the audio model's route control
//! against a daemon played by the test over a `socketpair` (a private
//! PipeWire has no hardware device: every real sink has a device with
//! `Route` params, which no daemon of the other tests offers). The
//! messages are those of PipeWire 1.6.12's `protocol-native.c`; the `Route`
//! layout is `spa/include/spa/param/route.h` (`index`, `direction`,
//! `device`, `props`, `save`); the cubic scale is `wpctl`'s documented one
//! (a slider value v is the linear factor v³, so 0.5 is 0.125); a card
//! `Route` param's `direction` is `spa_direction` (input 0, output 1).

#![cfg(target_endian = "little")]

#[path = "protocol_support/fake_daemon.rs"]
mod fake_daemon;

use std::cell::RefCell;
use std::rc::Rc;

use fake_daemon::{Announce, Call, FakeDaemon, announce, params, setup, structure};
use hypertk_core::EventLoop;
use hypertk_pipewire::spa::{interface, param, prop, route, types};
use hypertk_pipewire::{
    Audio, AudioChange, AudioChannel, Pod, PodObject, PodParser, PodProperty, VolumeControl,
};

fn property(key: u32, value: Pod) -> PodProperty {
    PodProperty {
        key,
        flags: 0,
        value,
    }
}

/// A `Props` object: `mute`, `channelVolumes`, `channelMap` (as a card's
/// route or a node reports them).
fn props_pod(linear: &[f32], mute: bool, map: &[u32]) -> Pod {
    Pod::Object(PodObject {
        object_type: types::OBJECT_PROPS,
        object_id: param::PROPS,
        properties: vec![
            property(prop::MUTE, Pod::Bool(mute)),
            property(prop::CHANNEL_VOLUMES, Pod::float_array(linear)),
            property(prop::CHANNEL_MAP, Pod::id_array(map)),
        ],
    })
}

/// A `Route` param of a device: `index`, `direction`, `device`, `props`.
fn route_pod(index: i32, direction: u32, device: i32, props: Pod) -> Pod {
    Pod::Object(PodObject {
        object_type: types::OBJECT_PARAM_ROUTE,
        object_id: param::ROUTE,
        properties: vec![
            property(route::INDEX, Pod::Int(index)),
            property(route::DIRECTION, Pod::Id(direction)),
            property(route::DEVICE, Pod::Int(device)),
            property(route::PROPS, props),
        ],
    })
}

/// `device_marshal_param` / `node_marshal_param`.
fn param_event(id: u32, index: u32, pod: &Pod) -> Vec<u8> {
    structure(|b| {
        b.int(0);
        b.id(id);
        b.int(index as i32);
        b.int(index as i32 + 1);
        b.pod(pod);
    })
}

/// `node_marshal_info` with every bit: state `Running`, the given props
/// and a `Props` param entry.
fn node_info(id: i32, props: &[(&str, &str)]) -> Vec<u8> {
    structure(|b| {
        b.int(id);
        b.int(1);
        b.int(1);
        b.long(0x1f);
        b.int(1);
        b.int(0);
        b.id(3);
        b.string(None);
        fake_daemon::dict(b, props);
        params(b, &[(param::PROPS, param::INFO_READ | param::INFO_WRITE)]);
    })
}

/// `device_marshal_info` with props and the `Route` entry's flags.
fn device_info(id: i32, route_flags: u32) -> Vec<u8> {
    structure(|b| {
        b.int(id);
        b.long(0x3);
        fake_daemon::dict(b, &[("device.name", "alsa_card.test")]);
        params(b, &[(param::ROUTE, route_flags)]);
    })
}

/// The `set_param(id, flags, param)` of a call: `(id, flags, param)`.
fn set_param_of(call: &Call) -> (u32, i32, Pod) {
    assert_eq!(call.opcode, 3, "set_param: {call:?}");
    let mut args = PodParser::new(&call.body).push_struct().unwrap();
    let id = args.id().unwrap();
    let flags = args.int().unwrap();
    let pod = args.pod().unwrap();
    assert!(args.at_end());
    (id, flags, pod)
}

/// The values of a `Route` written by the model: its keys in order, the
/// `index` and `device`, the `props` object's properties and `save`.
fn written_route(pod: &Pod) -> (i32, i32, PodObject) {
    let object = pod.as_object().expect("an object");
    assert_eq!(object.object_type, types::OBJECT_PARAM_ROUTE);
    assert_eq!(object.object_id, param::ROUTE);
    let keys: Vec<u32> = object.properties.iter().map(|p| p.key).collect();
    assert_eq!(
        keys,
        [route::INDEX, route::DEVICE, route::PROPS, route::SAVE]
    );
    assert!(object.properties.iter().all(|p| p.flags == 0));
    assert_eq!(object.properties[3].value, Pod::Bool(true));
    let props = object.properties[2].value.as_object().expect("props");
    assert_eq!(props.object_type, types::OBJECT_PROPS);
    assert_eq!(props.object_id, param::PROPS);
    (
        object.properties[0].value.as_i32().unwrap(),
        object.properties[1].value.as_i32().unwrap(),
        props.clone(),
    )
}

fn assert_close(actual: &[f32], expected: &[f32]) {
    assert_eq!(actual.len(), expected.len(), "{actual:?} vs {expected:?}");
    for (a, e) in actual.iter().zip(expected) {
        assert!((a - e).abs() < 1e-6, "{actual:?} vs {expected:?}");
    }
}

struct Rig {
    event_loop: EventLoop,
    daemon: FakeDaemon,
    audio: Audio,
    changes: Rc<RefCell<Vec<AudioChange>>>,
    _subscription: hypertk_core::Subscription,
    _core: hypertk_pipewire::Core,
    registry: hypertk_pipewire::Registry,
}

impl Rig {
    fn wait(&mut self, what: &str, mut done: impl FnMut(&mut FakeDaemon, &Audio) -> bool) {
        let audio = self.audio.clone();
        self.daemon
            .wait(&self.event_loop, what, move |daemon| done(daemon, &audio));
    }

    fn changes(&self) -> Vec<AudioChange> {
        self.changes.borrow().clone()
    }
}

/// A sink (10), a source (12) and the card (20) they both belong to
/// (`card.profile.device` 1), announced and bound; the nodes have their
/// info and a `Props` param (volume 1.0, so that a route's values are told
/// from the node's); the card has its info with the `Route` entry's flags.
fn rig() -> Rig {
    let (event_loop, core, mut daemon) = setup();
    let audio = Audio::new(&core);
    let changes = Rc::new(RefCell::new(Vec::new()));
    let log = changes.clone();
    let subscription = audio.subscribe(move |change| log.borrow_mut().push(change.clone()));
    let registry = core.registry();
    let sink_props: &[(&str, &str)] = &[
        ("node.name", "hw-sink"),
        ("node.description", "Speakers"),
        ("media.class", "Audio/Sink"),
        ("device.id", "20"),
        ("card.profile.device", "1"),
    ];
    let source_props: &[(&str, &str)] = &[
        ("node.name", "hw-source"),
        ("node.description", "Microphone"),
        ("media.class", "Audio/Source"),
        ("device.id", "20"),
        ("card.profile.device", "1"),
    ];
    announce(
        &event_loop,
        &mut daemon,
        &registry,
        &[
            Announce {
                id: 10,
                type_name: interface::NODE,
                version: 3,
                props: sink_props,
            },
            Announce {
                id: 12,
                type_name: interface::NODE,
                version: 3,
                props: source_props,
            },
            Announce {
                id: 20,
                type_name: interface::DEVICE,
                version: 3,
                props: &[("device.name", "alsa_card.test")],
            },
        ],
    );
    let mut rig = Rig {
        event_loop,
        daemon,
        audio,
        changes,
        _subscription: subscription,
        _core: core,
        registry,
    };
    // The model binds what it tracks and subscribes to the params.
    rig.wait("the binds and subscriptions", |daemon, _| {
        [10, 12, 20].iter().all(|id| {
            daemon
                .bound
                .get(id)
                .is_some_and(|proxy| !daemon.calls_to(*proxy).is_empty())
        })
    });
    for node in [10, 12] {
        let calls = rig.daemon.calls_to(rig.daemon.bound[&node]);
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].opcode, 1, "subscribe_params");
        let mut args = PodParser::new(&calls[0].body).push_struct().unwrap();
        assert_eq!(args.pod(), Ok(Pod::id_array(&[param::PROPS])));
    }
    // The card: its routes, not its props.
    let device_calls = rig.daemon.calls_to(rig.daemon.bound[&20]);
    assert_eq!(device_calls.len(), 1, "{device_calls:?}");
    assert_eq!(device_calls[0].opcode, 1);
    let mut args = PodParser::new(&device_calls[0].body).push_struct().unwrap();
    assert_eq!(args.pod(), Ok(Pod::id_array(&[param::ROUTE])));

    let (sink, source, device) = (
        rig.daemon.bound[&10],
        rig.daemon.bound[&12],
        rig.daemon.bound[&20],
    );
    rig.daemon.event(sink, 0, node_info(10, sink_props));
    rig.daemon.event(source, 0, node_info(12, source_props));
    rig.daemon.event(
        device,
        0,
        device_info(20, param::INFO_READ | param::INFO_WRITE),
    );
    let decoy = props_pod(&[1.0, 1.0], false, &[3, 4]);
    rig.daemon
        .event(sink, 1, param_event(param::PROPS, 0, &decoy));
    rig.daemon
        .event(source, 1, param_event(param::PROPS, 0, &decoy));
    rig.wait("the model", |_, audio| {
        audio.is_ready() && audio.nodes().iter().all(|node| node.ready)
    });
    rig
}

#[test]
fn a_card_node_is_controlled_through_its_route() {
    let mut rig = rig();
    let (sink, source, device) = (
        rig.daemon.bound[&10],
        rig.daemon.bound[&12],
        rig.daemon.bound[&20],
    );

    // Before any route arrives the node's own Props are the volume.
    let node = rig.audio.node(10).unwrap();
    assert_eq!(node.device_id, Some(20));
    assert_eq!(node.route_device, Some(1));
    let volume = node.volume.unwrap();
    assert_eq!(volume.control, VolumeControl::Node);
    assert_close(&volume.channel_volumes, &[1.0, 1.0]);

    // The card's routes: playback (output, index 3) at v = 0.5 (linear
    // 0.125), capture (input, index 4) at v = 0.125 (linear 0.001953125),
    // muted. Both are `card.profile.device` 1: the direction tells them
    // apart.
    rig.changes.borrow_mut().clear();
    let playback = route_pod(3, 1, 1, props_pod(&[0.125, 0.125], false, &[3, 4]));
    let capture = route_pod(
        4,
        0,
        1,
        props_pod(&[0.001_953_125, 0.001_953_125], true, &[3, 4]),
    );
    rig.daemon
        .event(device, 1, param_event(param::ROUTE, 0, &playback));
    rig.daemon
        .event(device, 1, param_event(param::ROUTE, 1, &capture));
    rig.wait("the routes", |_, audio| {
        audio
            .node(12)
            .and_then(|node| node.volume)
            .is_some_and(|volume| matches!(volume.control, VolumeControl::Route { .. }))
    });
    let sink_volume = rig.audio.node(10).unwrap().volume.unwrap();
    assert_eq!(
        sink_volume.control,
        VolumeControl::Route {
            device: 20,
            route_index: 3,
            route_device: 1
        }
    );
    assert_close(&sink_volume.channel_volumes, &[0.5, 0.5]);
    assert_eq!(
        sink_volume.channels,
        [AudioChannel::FrontLeft, AudioChannel::FrontRight]
    );
    assert!(!sink_volume.muted);
    assert!((sink_volume.volume() - 0.5).abs() < 1e-6);
    let source_volume = rig.audio.node(12).unwrap().volume.unwrap();
    assert_eq!(
        source_volume.control,
        VolumeControl::Route {
            device: 20,
            route_index: 4,
            route_device: 1
        }
    );
    assert_close(&source_volume.channel_volumes, &[0.125, 0.125]);
    assert!(source_volume.muted);
    let changes = rig.changes();
    assert!(changes.contains(&AudioChange::Volume(10)), "{changes:?}");
    assert!(changes.contains(&AudioChange::Volume(12)), "{changes:?}");

    // Writes go to the device as a Route param, never to the node: the
    // sink's volume (0.5 to 0.25: linear 0.015625) and mute, the source's
    // volume (to 0.5: linear 0.125).
    rig.audio.set_volume(10, 0.25).unwrap();
    rig.audio.set_muted(10, true).unwrap();
    rig.audio.set_volume(12, 0.5).unwrap();
    rig.wait("the writes", |daemon, _| daemon.calls_to(device).len() == 4);
    assert_eq!(
        rig.daemon.calls_to(sink).len(),
        1,
        "only the subscription went to the sink node"
    );
    assert_eq!(rig.daemon.calls_to(source).len(), 1);
    let calls = rig.daemon.calls_to(device);
    let (id, flags, volume_route) = set_param_of(&calls[1]);
    assert_eq!((id, flags), (param::ROUTE, 0));
    let (index, route_device, props) = written_route(&volume_route);
    assert_eq!((index, route_device), (3, 1));
    assert_eq!(
        props.properties.iter().map(|p| p.key).collect::<Vec<_>>(),
        [prop::CHANNEL_VOLUMES]
    );
    assert_close(
        &props.properties[0].value.as_f32_array().unwrap(),
        &[0.015_625, 0.015_625],
    );
    let (_, _, mute_route) = set_param_of(&calls[2]);
    let (index, route_device, props) = written_route(&mute_route);
    assert_eq!((index, route_device), (3, 1));
    assert_eq!(props.properties, [property(prop::MUTE, Pod::Bool(true))]);
    let (_, _, source_route) = set_param_of(&calls[3]);
    let (index, route_device, props) = written_route(&source_route);
    assert_eq!((index, route_device), (4, 1));
    assert_close(
        &props.properties[0].value.as_f32_array().unwrap(),
        &[0.125, 0.125],
    );

    // The card reports the change: the route's entry is replaced (one per
    // device and direction), the other direction stays.
    rig.changes.borrow_mut().clear();
    let louder = route_pod(3, 1, 1, props_pod(&[0.421_875, 0.421_875], false, &[3, 4]));
    rig.daemon
        .event(device, 1, param_event(param::ROUTE, 0, &louder));
    rig.wait("the new volume", |_, audio| {
        audio
            .node(10)
            .and_then(|node| node.volume)
            .is_some_and(|volume| volume.channel_volumes[0] > 0.6)
    });
    assert_close(
        &rig.audio.node(10).unwrap().volume.unwrap().channel_volumes,
        &[0.75, 0.75],
    );
    assert_close(
        &rig.audio.node(12).unwrap().volume.unwrap().channel_volumes,
        &[0.125, 0.125],
    );
    assert_eq!(rig.changes(), [AudioChange::Volume(10)]);
}

#[test]
fn a_card_volume_change_seen_on_the_node_reads_the_routes_again() {
    let mut rig = rig();
    let (sink, device) = (rig.daemon.bound[&10], rig.daemon.bound[&20]);
    let playback = route_pod(3, 1, 1, props_pod(&[0.125, 0.125], false, &[3, 4]));
    rig.daemon
        .event(device, 1, param_event(param::ROUTE, 0, &playback));
    rig.wait("the route", |_, audio| {
        audio
            .node(10)
            .and_then(|node| node.volume)
            .is_some_and(|volume| matches!(volume.control, VolumeControl::Route { .. }))
    });
    let reads_before = rig.daemon.calls_to(device).len();

    // A card's volume set by another client (the volume keys run wpctl):
    // PipeWire's alsa-acp-device puts it into the node's Props at once and
    // only counts the change on its `Route` param, announcing no new routes.
    // The model asks the card for its routes again.
    rig.changes.borrow_mut().clear();
    let node_props = props_pod(&[0.421_875, 0.421_875], false, &[3, 4]);
    rig.daemon
        .event(sink, 1, param_event(param::PROPS, 0, &node_props));
    rig.wait("the routes asked for again", |daemon, _| {
        daemon.calls_to(device).len() > reads_before
    });
    let calls = rig.daemon.calls_to(device);
    let read = calls.last().expect("a call");
    assert_eq!(read.opcode, 2, "enum_params");
    let mut args = PodParser::new(&read.body).push_struct().unwrap();
    assert_eq!(args.pod(), Ok(Pod::Int(2)), "the sequence number");
    assert_eq!(args.pod(), Ok(Pod::Id(param::ROUTE)));
    assert_eq!(args.pod(), Ok(Pod::Int(0)), "from the first route");
    // The node's Props alone do not move a card's volume.
    assert_close(
        &rig.audio.node(10).unwrap().volume.unwrap().channel_volumes,
        &[0.5, 0.5],
    );

    // The card's answer: the route at v = 0.75 (linear 0.421875).
    let louder = route_pod(3, 1, 1, props_pod(&[0.421_875, 0.421_875], false, &[3, 4]));
    rig.daemon
        .event(device, 1, param_event(param::ROUTE, 0, &louder));
    rig.wait("the new volume", |_, audio| {
        audio
            .node(10)
            .and_then(|node| node.volume)
            .is_some_and(|volume| volume.channel_volumes[0] > 0.6)
    });
    assert_close(
        &rig.audio.node(10).unwrap().volume.unwrap().channel_volumes,
        &[0.75, 0.75],
    );
    assert!(
        rig.changes().contains(&AudioChange::Volume(10)),
        "{:?}",
        rig.changes()
    );
}

#[test]
fn a_route_flip_forgets_the_old_routes() {
    let mut rig = rig();
    let (sink, device) = (rig.daemon.bound[&10], rig.daemon.bound[&20]);
    let playback = route_pod(3, 1, 1, props_pod(&[0.125, 0.125], false, &[3, 4]));
    rig.daemon
        .event(device, 1, param_event(param::ROUTE, 0, &playback));
    rig.wait("the route", |_, audio| {
        audio
            .node(10)
            .and_then(|node| node.volume)
            .is_some_and(|volume| matches!(volume.control, VolumeControl::Route { .. }))
    });

    // The card's `Route` entry flips its serial bit: its routes will be
    // enumerated again, so the old ones are dropped when the first new one
    // arrives. The new list has a route for another `device` only: the
    // node falls back to its own Props.
    rig.changes.borrow_mut().clear();
    rig.daemon.event(
        device,
        0,
        device_info(
            20,
            param::INFO_READ | param::INFO_WRITE | param::INFO_SERIAL,
        ),
    );
    let other = route_pod(5, 1, 2, props_pod(&[0.5, 0.5], false, &[3, 4]));
    rig.daemon
        .event(device, 1, param_event(param::ROUTE, 0, &other));
    rig.wait("the node's own volume", |_, audio| {
        audio
            .node(10)
            .and_then(|node| node.volume)
            .is_some_and(|volume| volume.control == VolumeControl::Node)
    });
    assert_close(
        &rig.audio.node(10).unwrap().volume.unwrap().channel_volumes,
        &[1.0, 1.0],
    );
    assert!(rig.changes().contains(&AudioChange::Volume(10)));

    // A node write now goes to the node as a Props param.
    rig.audio.set_muted(10, true).unwrap();
    rig.wait("the node's write", |daemon, _| {
        daemon.calls_to(sink).len() == 2
    });
    let (id, flags, pod) = set_param_of(&rig.daemon.calls_to(sink)[1]);
    assert_eq!((id, flags), (param::PROPS, 0));
    let props = pod.as_object().unwrap();
    assert_eq!(props.object_type, types::OBJECT_PROPS);
    assert_eq!(props.properties, [property(prop::MUTE, Pod::Bool(true))]);
    assert_eq!(
        rig.daemon.calls_to(device).len(),
        1,
        "nothing was written to the card"
    );

    // The same serial again is not a flip: a route for the right device
    // joins the list.
    rig.daemon.event(
        device,
        0,
        device_info(
            20,
            param::INFO_READ | param::INFO_WRITE | param::INFO_SERIAL,
        ),
    );
    let again = route_pod(
        6,
        1,
        1,
        props_pod(&[0.001_953_125, 0.001_953_125], false, &[3, 4]),
    );
    rig.daemon
        .event(device, 1, param_event(param::ROUTE, 1, &again));
    rig.wait("the route again", |_, audio| {
        audio
            .node(10)
            .and_then(|node| node.volume)
            .is_some_and(|volume| {
                volume.control
                    == VolumeControl::Route {
                        device: 20,
                        route_index: 6,
                        route_device: 1,
                    }
            })
    });
    assert_close(
        &rig.audio.node(10).unwrap().volume.unwrap().channel_volumes,
        &[0.125, 0.125],
    );

    // The card goes away: the node's own Props again.
    rig.daemon.global_remove(20);
    rig.wait("the card's removal", |_, audio| {
        audio
            .node(10)
            .and_then(|node| node.volume)
            .is_some_and(|volume| volume.control == VolumeControl::Node)
    });
    assert!(rig.registry.global(20).is_none());
}
