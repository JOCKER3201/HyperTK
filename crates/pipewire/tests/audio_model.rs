//! HyperTK, no upstream counterpart: the audio model against a private
//! PipeWire daemon (`docs/api/hypertk-pipewire.md` section 7). Expected
//! values come from the configuration the test writes and from the
//! system's own tools (`pw-dump`, `pw-metadata`, `pw-link`) run against the
//! same daemon; the cubic scale from PipeWire's and `wpctl`'s documented
//! behaviour (a slider value v is the linear factor v³).

mod audio_support;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use audio_support::{
    BASE_OBJECTS, Daemon, FILTER_CHAIN_MODULES, METER_OBJECT, assert_volumes, pump_until,
};
use hypertk_core::EventLoop;
use hypertk_pipewire::{
    Audio, AudioChange, AudioChannel, AudioNode, Core, Error, NodeKind, VolumeControl,
};

const WAIT: Duration = Duration::from_secs(10);

/// A connected model and the changes it reported.
struct Fixture {
    event_loop: EventLoop,
    daemon: Daemon,
    core: Core,
    audio: Audio,
    changes: Rc<RefCell<Vec<AudioChange>>>,
    _subscription: hypertk_core::Subscription,
}

impl Fixture {
    fn start(objects: &str, nodes: &[&str]) -> Option<Fixture> {
        Fixture::start_with(objects, "", nodes)
    }

    fn start_with(objects: &str, modules: &str, nodes: &[&str]) -> Option<Fixture> {
        let daemon = Daemon::start_with(objects, modules)?;
        daemon.wait_for_nodes(nodes);
        let event_loop = EventLoop::new().expect("event loop");
        let core = Core::connect(&daemon.options()).expect("connect to the private daemon");
        let audio = Audio::new(&core);
        let changes = Rc::new(RefCell::new(Vec::new()));
        let log = changes.clone();
        let subscription = audio.subscribe(move |change| log.borrow_mut().push(change.clone()));
        let fixture = Fixture {
            event_loop,
            daemon,
            core,
            audio,
            changes,
            _subscription: subscription,
        };
        assert!(
            fixture.pump(|| fixture.audio.is_ready()),
            "the model became ready"
        );
        Some(fixture)
    }

    fn pump(&self, done: impl FnMut() -> bool) -> bool {
        pump_until(&self.event_loop, WAIT, done)
    }

    fn saw(&self, change: &AudioChange) -> bool {
        self.changes.borrow().contains(change)
    }

    fn clear(&self) {
        self.changes.borrow_mut().clear();
    }

    fn node(&self, name: &str) -> AudioNode {
        self.audio
            .node_by_name(name)
            .unwrap_or_else(|| panic!("the model lists {name}"))
    }

    fn names(nodes: &[AudioNode]) -> Vec<String> {
        nodes.iter().map(|node| node.name.clone()).collect()
    }
}

#[test]
fn a_filter_chain_sink_takes_its_volume_from_the_props_object_that_has_it() {
    let Some(fx) = Fixture::start_with(BASE_OBJECTS, FILTER_CHAIN_MODULES, &["test-filter"]) else {
        return;
    };

    // The daemon enumerates two Props objects for the filter's sink: the
    // adapter's with channelVolumes, then the graph's controls without them.
    let dumped = fx.daemon.dump_node("test-filter");
    let props = dumped["info"]["params"]["Props"]
        .as_array()
        .expect("pw-dump lists the Props params");
    assert_eq!(props.len(), 2, "two Props objects: {props:?}");
    assert!(props[0].get("channelVolumes").is_some());
    assert!(props[1].get("channelVolumes").is_none());

    // The model keeps the volume of the first, whichever arrived last.
    assert!(
        fx.pump(|| fx
            .audio
            .node_by_name("test-filter")
            .is_some_and(|node| node.volume.is_some())),
        "the filter's sink has a volume"
    );
    let node = fx.node("test-filter");
    let volume = node.volume.as_ref().expect("a volume");
    assert_volumes(&volume.channel_volumes, &[1.0, 1.0]);
    assert_eq!(volume.control, VolumeControl::Node);

    // Setting it reaches the daemon (0.5 on the cubic scale is 0.125).
    fx.audio.set_volume(node.id, 0.5).expect("set the volume");
    assert!(
        fx.pump(|| {
            let linear = fx.daemon.dump_channel_volumes("test-filter");
            linear.len() == 2 && linear.iter().all(|value| (value - 0.125).abs() < 1e-3)
        }),
        "pw-dump shows the new volume: {:?}",
        fx.daemon.dump_channel_volumes("test-filter")
    );
    assert!(
        fx.pump(|| fx
            .audio
            .node_by_name("test-filter")
            .and_then(|node| node.volume)
            .is_some_and(|volume| (volume.channel_volumes[0] - 0.5).abs() < 1e-3)),
        "the model follows the new volume"
    );
}

#[test]
fn lists_nodes_sets_volume_mute_and_defaults_and_follows_links() {
    let Some(mut fx) = Fixture::start(BASE_OBJECTS, &["test-sink", "test-source", "test-recorder"])
    else {
        return;
    };

    // Ready once, after the initial nodes were announced.
    assert_eq!(
        fx.changes
            .borrow()
            .iter()
            .filter(|change| **change == AudioChange::Ready)
            .count(),
        1
    );

    // The nodes of the configuration, in announcement order.
    let nodes = fx.audio.nodes();
    assert_eq!(
        Fixture::names(&nodes),
        ["test-sink", "test-source", "test-recorder"]
    );
    let kinds: Vec<NodeKind> = nodes.iter().map(|node| node.kind).collect();
    assert_eq!(
        kinds,
        [
            NodeKind::AudioSink,
            NodeKind::AudioSource,
            NodeKind::AudioInputStream
        ]
    );
    assert_eq!(nodes[0].description, "Test Sink");
    assert_eq!(nodes[1].description, "Test Source");
    assert_eq!(nodes[2].application_name, "Recorder");
    assert_eq!(nodes[0].media_class, "Audio/Sink");
    assert!(nodes[0].is_sink() && !nodes[0].is_stream());
    assert!(!nodes[1].is_sink() && !nodes[1].is_stream());
    assert!(!nodes[2].is_sink() && nodes[2].is_stream());
    for node in &nodes {
        assert!(node.ready, "{} is ready", node.name);
        let volume = node.volume.as_ref().expect("a volume");
        // pw-dump's channelVolumes, on the cubic scale.
        let linear = fx.daemon.dump_channel_volumes(&node.name);
        let cubic: Vec<f32> = linear.iter().map(|value| value.cbrt()).collect();
        assert_volumes(&volume.channel_volumes, &cubic);
        assert_volumes(&volume.channel_volumes, &[1.0, 1.0]);
        assert_eq!(
            volume.channels,
            [AudioChannel::FrontLeft, AudioChannel::FrontRight]
        );
        assert!(!volume.muted);
        assert_eq!(volume.control, VolumeControl::Node);
        let serial = fx.daemon.dump_node(&node.name)["info"]["props"]["object.serial"]
            .as_u64()
            .expect("object.serial");
        assert_eq!(node.serial, Some(serial));
        assert_eq!(fx.audio.node(node.id).as_ref(), Some(node));
    }
    let sink = nodes[0].id;
    let source = nodes[1].id;
    let recorder = nodes[2].id;

    // Volume on the cubic scale: 0.5 is a linear 0.125 in the daemon.
    fx.clear();
    fx.audio.set_volume(sink, 0.5).expect("set_volume");
    assert!(fx.pump(|| fx.saw(&AudioChange::Volume(sink))));
    assert!(fx.pump(|| {
        let volume = fx.audio.node(sink).unwrap().volume.unwrap();
        (volume.volume() - 0.5).abs() < 1e-4
    }));
    let volume = fx.audio.node(sink).unwrap().volume.unwrap();
    assert_volumes(&volume.channel_volumes, &[0.5, 0.5]);
    assert_volumes(
        &fx.daemon.dump_channel_volumes("test-sink"),
        &[0.125, 0.125],
    );
    assert!(!fx.saw(&AudioChange::Volume(source)));

    // Per-channel values keep their balance under set_volume.
    fx.audio
        .set_channel_volumes(sink, &[0.5, 1.0])
        .expect("set_channel_volumes");
    assert!(fx.pump(|| {
        let volume = fx.audio.node(sink).unwrap().volume.unwrap();
        (volume.channel_volumes[1] - 1.0).abs() < 1e-4
    }));
    assert_volumes(&fx.daemon.dump_channel_volumes("test-sink"), &[0.125, 1.0]);
    fx.audio.set_volume(sink, 0.375).expect("set_volume");
    assert!(fx.pump(|| {
        let volume = fx.audio.node(sink).unwrap().volume.unwrap();
        (volume.channel_volumes[1] - 0.5).abs() < 1e-4
    }));
    let volume = fx.audio.node(sink).unwrap().volume.unwrap();
    assert_volumes(&volume.channel_volumes, &[0.25, 0.5]);
    assert_volumes(
        &fx.daemon.dump_channel_volumes("test-sink"),
        &[0.015625, 0.125],
    );

    // Mute.
    fx.clear();
    fx.audio.set_muted(sink, true).expect("set_muted");
    assert!(fx.pump(|| fx.audio.node(sink).unwrap().volume.unwrap().muted));
    assert!(fx.saw(&AudioChange::Volume(sink)));
    assert_eq!(fx.daemon.dump_props("test-sink")["mute"], true);
    fx.audio.set_muted(sink, false).expect("unmute");
    assert!(fx.pump(|| !fx.audio.node(sink).unwrap().volume.unwrap().muted));
    assert_eq!(fx.daemon.dump_props("test-sink")["mute"], false);

    // Errors for unknown nodes.
    assert!(matches!(
        fx.audio.set_volume(9999, 0.5),
        Err(Error::NotFound(9999))
    ));
    assert!(matches!(
        fx.audio.set_muted(9999, true),
        Err(Error::NotFound(9999))
    ));

    // The session manager's default, written with pw-metadata.
    assert_eq!(fx.audio.default_sink(), None);
    fx.clear();
    fx.daemon.tool_ok(
        "pw-metadata",
        &[
            "-n",
            "default",
            "0",
            "default.audio.sink",
            "{\"name\":\"test-sink\"}",
            "Spa:String:JSON",
        ],
    );
    assert!(fx.pump(|| fx.saw(&AudioChange::Defaults)));
    assert_eq!(fx.audio.default_sink().map(|node| node.id), Some(sink));
    assert_eq!(fx.audio.defaults().audio_sink.as_deref(), Some("test-sink"));

    // The user's choice, read back with pw-metadata.
    fx.clear();
    fx.audio
        .set_default_source("test-source")
        .expect("set_default_source");
    assert!(fx.pump(|| fx.saw(&AudioChange::Defaults)));
    assert_eq!(
        fx.audio.configured_source().map(|node| node.id),
        Some(source)
    );
    let lines = fx.daemon.default_metadata();
    assert!(
        lines.iter().any(|line| line
            == "update: id:0 key:'default.configured.audio.source' value:'{\"name\":\"test-source\"}' type:'Spa:String:JSON'"),
        "{lines:?}"
    );
    fx.audio
        .set_default_sink("test-sink")
        .expect("set_default_sink");
    assert!(fx.pump(|| fx.audio.configured_sink().is_some()));
    assert_eq!(fx.audio.configured_sink().map(|node| node.id), Some(sink));

    // A removed default.
    fx.clear();
    fx.daemon.tool_ok(
        "pw-metadata",
        &["-n", "default", "-d", "0", "default.audio.sink"],
    );
    assert!(fx.pump(|| fx.saw(&AudioChange::Defaults)));
    assert_eq!(fx.audio.default_sink(), None);

    // A recording stream linked from the source: the microphone is in use.
    assert!(fx.audio.recording_streams().is_empty());
    fx.clear();
    fx.daemon.tool_ok(
        "pw-link",
        &["test-source:monitor_FL", "test-recorder:input_FL"],
    );
    assert!(fx.pump(|| {
        fx.changes
            .borrow()
            .iter()
            .any(|change| matches!(change, AudioChange::LinkAdded(_)))
    }));
    assert!(fx.pump(|| !fx.audio.capture_streams(source).is_empty()));
    let links = fx.audio.links();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].output_node, source);
    assert_eq!(links[0].input_node, recorder);
    assert_eq!(
        Fixture::names(&fx.audio.capture_streams(source)),
        ["test-recorder"]
    );
    assert_eq!(
        Fixture::names(&fx.audio.recording_streams()),
        ["test-recorder"]
    );
    assert!(fx.audio.capture_streams(sink).is_empty());
    let link = links[0].id;

    fx.daemon.tool_ok(
        "pw-link",
        &["-d", "test-source:monitor_FL", "test-recorder:input_FL"],
    );
    assert!(fx.pump(|| fx.saw(&AudioChange::LinkRemoved(link))));
    assert!(fx.audio.links().is_empty());
    assert!(fx.audio.capture_streams(source).is_empty());
    assert!(fx.audio.recording_streams().is_empty());

    // The daemon goes away.
    fx.clear();
    fx.daemon.stop();
    assert!(fx.pump(|| fx.saw(&AudioChange::Disconnected)));
    assert!(fx.audio.nodes().is_empty());
    assert!(fx.audio.links().is_empty());
    assert_eq!(fx.audio.default_sink(), None);
    assert!(matches!(
        fx.audio.set_volume(sink, 0.5),
        Err(Error::Disconnected)
    ));
    assert!(matches!(
        fx.audio.set_default_sink("test-sink"),
        Err(Error::Disconnected)
    ));
    // Disconnected is reported once.
    fx.event_loop
        .dispatch(Some(Duration::from_millis(50)))
        .expect("dispatch");
    assert_eq!(
        fx.changes
            .borrow()
            .iter()
            .filter(|change| **change == AudioChange::Disconnected)
            .count(),
        1
    );
    drop(fx.core);
}

#[test]
fn peak_meters_are_capture_streams_but_not_recording() {
    let objects = format!("{BASE_OBJECTS}{METER_OBJECT}");
    let Some(fx) = Fixture::start(
        &objects,
        &["test-sink", "test-source", "test-recorder", "test-meter"],
    ) else {
        return;
    };
    let source = fx.node("test-source").id;
    let meter = fx.node("test-meter");
    assert_eq!(meter.kind, NodeKind::AudioInputStream);
    assert!(meter.is_monitor());
    assert_eq!(meter.application_name, "Meter");

    fx.daemon.tool_ok(
        "pw-link",
        &["test-source:monitor_FL", "test-meter:input_FL"],
    );
    assert!(fx.pump(|| !fx.audio.capture_streams(source).is_empty()));
    assert_eq!(
        Fixture::names(&fx.audio.capture_streams(source)),
        ["test-meter"]
    );
    assert!(fx.audio.recording_streams().is_empty());

    fx.daemon.tool_ok(
        "pw-link",
        &["test-source:monitor_FR", "test-recorder:input_FR"],
    );
    assert!(fx.pump(|| fx.audio.capture_streams(source).len() == 2));
    assert_eq!(
        Fixture::names(&fx.audio.capture_streams(source)),
        ["test-recorder", "test-meter"]
    );
    assert_eq!(
        Fixture::names(&fx.audio.recording_streams()),
        ["test-recorder"]
    );
}

#[test]
fn defaults_written_before_the_model_started_are_read() {
    let Some(daemon) = Daemon::start(BASE_OBJECTS) else {
        return;
    };
    daemon.wait_for_nodes(&["test-sink", "test-source", "test-recorder"]);
    daemon.tool_ok(
        "pw-metadata",
        &[
            "-n",
            "default",
            "0",
            "default.audio.source",
            "{\"name\":\"test-source\"}",
            "Spa:String:JSON",
        ],
    );
    // A value that is not a JSON object with a name is no default.
    daemon.tool_ok(
        "pw-metadata",
        &["-n", "default", "0", "default.audio.sink", "test-sink", ""],
    );
    let event_loop = EventLoop::new().expect("event loop");
    let core = Core::connect(&daemon.options()).expect("connect");
    let audio = Audio::new(&core);
    assert!(pump_until(&event_loop, WAIT, || audio.is_ready()));
    // Ready means the metadata's initial properties are in.
    assert_eq!(
        audio.default_source().map(|node| node.name),
        Some("test-source".to_owned())
    );
    assert_eq!(audio.defaults().audio_sink, None);
    assert_eq!(audio.default_sink(), None);
    assert!(audio.nodes().iter().all(|node| node.ready));
    assert!(audio.core().is_connected());
}

#[test]
fn writes_before_the_volume_is_known_fail() {
    let Some(daemon) = Daemon::start(BASE_OBJECTS) else {
        return;
    };
    daemon.wait_for_nodes(&["test-sink"]);
    let _event_loop = EventLoop::new().expect("event loop");
    let core = Core::connect(&daemon.options()).expect("connect");
    let audio = Audio::new(&core);
    // Nothing has been dispatched yet: no node, no metadata.
    assert!(!audio.is_ready());
    assert!(matches!(audio.set_volume(1, 0.5), Err(Error::NotFound(1))));
    assert!(matches!(
        audio.set_default_sink("test-sink"),
        Err(Error::NoMetadata)
    ));
}
