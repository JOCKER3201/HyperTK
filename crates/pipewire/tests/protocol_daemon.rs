//! HyperTK, no upstream counterpart: the protocol layer against a private
//! PipeWire daemon (the installed `pipewire` with the configuration of
//! `docs/api/hypertk-pipewire.md` section 7; never the user's daemon).
//! Expectations come from the configuration itself and from the system's
//! own tools run against the same daemon (`pw-dump`, `pw-metadata`,
//! `pw-link`). When `pipewire` or the tools are missing the tests print
//! "skipped" and pass.

mod protocol_support;

use std::cell::RefCell;
use std::rc::Rc;

use hypertk_core::EventLoop;
use hypertk_pipewire::spa::{Direction, param, prop, types};
use hypertk_pipewire::{
    Core, CoreEvent, Error, Global, MetadataEvent, MetadataProperty, NodeEvent, ObjectType, Pod,
    PodObject, PodProperty, PortEvent, Registry, RegistryEvent,
};
use protocol_support::{Daemon, block_on, wait_for};

/// A loop, a private daemon and a core connected to it with a synced
/// registry; `None` when PipeWire is not installed.
fn connect(tag: &str) -> Option<(EventLoop, Daemon, Core, Registry)> {
    let event_loop = EventLoop::new().expect("loop");
    let Some(daemon) = Daemon::start(tag) else {
        println!("skipped: pipewire or its tools are not installed");
        return None;
    };
    let core = Core::connect(&daemon.options()).expect("connect to the private daemon");
    let registry = core.registry();
    wait_for(&event_loop, "the registry sync", || registry.is_synced());
    Some((event_loop, daemon, core, registry))
}

/// The node global named `name`.
fn node_global(registry: &Registry, name: &str) -> Global {
    registry
        .globals()
        .into_iter()
        .find(|global| {
            global.object_type == ObjectType::Node && global.props.get("node.name") == Some(name)
        })
        .unwrap_or_else(|| panic!("no node {name}"))
}

/// The `Props` param of node `id` as `pw-dump` prints it.
fn dumped_props(daemon: &Daemon, id: u32) -> serde_json::Value {
    let dump = daemon.dump();
    let node = dump
        .as_array()
        .expect("pw-dump prints an array")
        .iter()
        .find(|object| object["id"] == id)
        .unwrap_or_else(|| panic!("pw-dump has no object {id}"));
    node["info"]["params"]["Props"][0].clone()
}

#[test]
fn core_registry_and_node_params() {
    let Some((event_loop, daemon, core, registry)) = connect("pwcore") else {
        return;
    };

    // The core's name and a sync.
    wait_for(&event_loop, "the core info", || core.info().is_some());
    assert_eq!(core.info().unwrap().name, "pipewire-0");
    let seq = block_on(&event_loop, "a sync", core.sync()).expect("sync");
    assert_eq!(seq as u32 & 0x4000_0000, 0x4000_0000);

    // The globals of the configuration.
    let globals = registry.globals();
    let classes: Vec<(String, String)> = globals
        .iter()
        .filter(|global| global.object_type == ObjectType::Node)
        .map(|global| {
            (
                global
                    .props
                    .get("node.name")
                    .unwrap_or_default()
                    .to_string(),
                global
                    .props
                    .get("media.class")
                    .unwrap_or_default()
                    .to_string(),
            )
        })
        .collect();
    assert_eq!(
        classes,
        vec![
            ("test-sink".to_string(), "Audio/Sink".to_string()),
            ("test-source".to_string(), "Audio/Source".to_string()),
            (
                "test-recorder".to_string(),
                "Stream/Input/Audio".to_string()
            ),
        ]
    );
    let mut metadata_names: Vec<&str> = globals
        .iter()
        .filter(|global| global.object_type == ObjectType::Metadata)
        .filter_map(|global| global.props.get("metadata.name"))
        .collect();
    metadata_names.sort_unstable();
    assert_eq!(metadata_names, ["default", "settings"]);
    assert!(
        globals
            .iter()
            .any(|global| global.id == 0 && global.object_type == ObjectType::Core)
    );
    assert!(
        globals
            .iter()
            .any(|global| global.object_type == ObjectType::Client)
    );
    assert!(
        globals
            .iter()
            .any(|global| global.object_type == ObjectType::Factory)
    );
    assert!(
        globals
            .iter()
            .any(|global| global.object_type == ObjectType::Port)
    );

    // The sink's info and its Props param.
    let sink_id = node_global(&registry, "test-sink").id;
    let sink = registry.bind_node(sink_id).expect("bind the sink");
    let params = Rc::new(RefCell::new(Vec::new()));
    let seen = params.clone();
    let _subscription = sink.subscribe(move |event| {
        if let NodeEvent::Param { id, param, .. } = event {
            seen.borrow_mut().push((*id, param.clone()));
        }
    });
    wait_for(&event_loop, "the sink's info", || sink.info().is_some());
    let info = sink.info().unwrap();
    assert_eq!(info.id, sink_id);
    assert_eq!(info.props.get("node.name"), Some("test-sink"));
    let props_info = info
        .params
        .iter()
        .find(|info| info.id == param::PROPS)
        .expect("the sink lists Props");
    let read_write = param::INFO_READ | param::INFO_WRITE;
    assert_eq!(props_info.flags & read_write, read_write);

    sink.subscribe_params(&[param::PROPS]).unwrap();
    wait_for(&event_loop, "the sink's Props", || {
        !params.borrow().is_empty()
    });
    let (id, first) = params.borrow()[0].clone();
    assert_eq!(id, param::PROPS);
    let object = first.as_object().expect("Props is an object");
    assert_eq!(object.object_type, types::OBJECT_PROPS);
    assert_eq!(object.object_id, param::PROPS);
    let dumped = dumped_props(&daemon, sink_id);
    let dumped_volumes: Vec<f32> = dumped["channelVolumes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_f64().unwrap() as f32)
        .collect();
    assert_eq!(dumped_volumes, [1.0, 1.0]);
    assert_eq!(
        object
            .get(prop::CHANNEL_VOLUMES)
            .and_then(Pod::as_f32_array),
        Some(dumped_volumes)
    );
    // channelMap FL, FR (SPA_AUDIO_CHANNEL_FL 3, FR 4 in raw.h).
    assert_eq!(dumped["channelMap"], serde_json::json!(["FL", "FR"]));
    assert_eq!(
        object.get(prop::CHANNEL_MAP).and_then(Pod::as_id_array),
        Some(vec![3, 4])
    );
    assert_eq!(dumped["mute"], serde_json::json!(false));
    assert_eq!(object.get(prop::MUTE).and_then(Pod::as_bool), Some(false));

    // Setting channelVolumes comes back as a new Props and in pw-dump.
    let quiet = Pod::Object(PodObject {
        object_type: types::OBJECT_PROPS,
        object_id: param::PROPS,
        properties: vec![PodProperty {
            key: prop::CHANNEL_VOLUMES,
            flags: 0,
            value: Pod::float_array(&[0.125, 0.125]),
        }],
    });
    sink.set_param(param::PROPS, 0, &quiet).unwrap();
    wait_for(&event_loop, "the new Props", || {
        params.borrow().iter().any(|(_, param)| {
            param
                .as_object()
                .and_then(|object| object.get(prop::CHANNEL_VOLUMES))
                .and_then(Pod::as_f32_array)
                == Some(vec![0.125, 0.125])
        })
    });
    let dumped = dumped_props(&daemon, sink_id);
    assert_eq!(dumped["channelVolumes"], serde_json::json!([0.125, 0.125]));

    // enum_params with our own seq.
    let replies = Rc::new(RefCell::new(Vec::new()));
    let seen = replies.clone();
    let _enum_subscription = sink.subscribe(move |event| {
        if let NodeEvent::Param { seq, id, .. } = event {
            seen.borrow_mut().push((*seq, *id));
        }
    });
    sink.enum_params(77, param::PROPS, 0, 1, None).unwrap();
    block_on(&event_loop, "a sync after enum_params", core.sync()).unwrap();
    assert!(
        replies.borrow().contains(&(77, param::PROPS)),
        "{:?}",
        replies.borrow()
    );
}

/// The `default` metadata's lines as `pw-metadata -n default` prints them.
fn metadata_lines(daemon: &Daemon) -> Vec<String> {
    let (text, ok) = daemon.tool("pw-metadata", &["-n", "default"]);
    assert!(ok, "pw-metadata failed");
    text.lines()
        .filter(|line| line.starts_with("update:"))
        .map(str::to_string)
        .collect()
}

#[test]
fn default_metadata() {
    let Some((event_loop, daemon, core, registry)) = connect("pwmeta") else {
        return;
    };
    let global = registry
        .globals()
        .into_iter()
        .find(|global| global.props.get("metadata.name") == Some("default"))
        .expect("the default metadata");
    let metadata = registry.bind_metadata(global.id).unwrap();
    assert_eq!(metadata.name(), "default");
    let events = Rc::new(RefCell::new(Vec::new()));
    let seen = events.clone();
    let _subscription = metadata.subscribe(move |event| seen.borrow_mut().push(event.clone()));
    block_on(&event_loop, "the initial properties", core.sync()).unwrap();
    assert!(
        metadata.properties().is_empty(),
        "{:?}",
        metadata.properties()
    );

    // Written here, read by pw-metadata.
    metadata
        .set_property(
            0,
            "default.configured.audio.sink",
            Some("Spa:String:JSON"),
            Some("{\"name\":\"test-sink\"}"),
        )
        .unwrap();
    let configured = MetadataProperty {
        subject: 0,
        key: "default.configured.audio.sink".into(),
        value_type: "Spa:String:JSON".into(),
        value: "{\"name\":\"test-sink\"}".into(),
    };
    wait_for(&event_loop, "the echo of our write", || {
        events
            .borrow()
            .contains(&MetadataEvent::Set(configured.clone()))
    });
    assert_eq!(
        metadata.property(0, "default.configured.audio.sink"),
        Some(configured)
    );
    assert_eq!(
        metadata_lines(&daemon),
        [
            "update: id:0 key:'default.configured.audio.sink' value:'{\"name\":\"test-sink\"}' type:'Spa:String:JSON'"
        ]
    );

    // Written by pw-metadata, read here.
    let (_, ok) = daemon.tool(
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
    assert!(ok);
    let current = MetadataProperty {
        subject: 0,
        key: "default.audio.sink".into(),
        value_type: "Spa:String:JSON".into(),
        value: "{\"name\":\"test-sink\"}".into(),
    };
    wait_for(&event_loop, "pw-metadata's write", || {
        events
            .borrow()
            .contains(&MetadataEvent::Set(current.clone()))
    });
    assert_eq!(metadata.properties().len(), 2);

    // Deleted by pw-metadata.
    let (_, ok) = daemon.tool(
        "pw-metadata",
        &["-n", "default", "-d", "0", "default.audio.sink"],
    );
    assert!(ok);
    wait_for(&event_loop, "pw-metadata's delete", || {
        events.borrow().contains(&MetadataEvent::Removed {
            subject: 0,
            key: "default.audio.sink".into(),
        })
    });
    assert_eq!(metadata.property(0, "default.audio.sink"), None);

    // Removing our key with a NULL value.
    metadata
        .set_property(0, "default.configured.audio.sink", None, None)
        .unwrap();
    wait_for(&event_loop, "the removal", || {
        metadata.properties().is_empty()
    });
    assert!(metadata_lines(&daemon).is_empty());
}

#[test]
fn links_and_disconnect() {
    let Some((event_loop, mut daemon, core, registry)) = connect("pwlink") else {
        return;
    };
    let source_id = node_global(&registry, "test-source").id;
    let recorder_id = node_global(&registry, "test-recorder").id;
    let events = Rc::new(RefCell::new(Vec::new()));
    let seen = events.clone();
    let _subscription = registry.subscribe(move |event| seen.borrow_mut().push(event.clone()));

    let (_, ok) = daemon.tool(
        "pw-link",
        &["test-source:monitor_FL", "test-recorder:input_FL"],
    );
    assert!(ok, "pw-link failed");
    let link_global = || {
        events.borrow().iter().find_map(|event| match event {
            RegistryEvent::Added(global) if global.object_type == ObjectType::Link => {
                Some(global.clone())
            }
            _ => None,
        })
    };
    wait_for(&event_loop, "the link's global", || link_global().is_some());
    let link_id = link_global().unwrap().id;
    let link = registry.bind_link(link_id).unwrap();
    wait_for(&event_loop, "the link's info", || link.info().is_some());
    let info = link.info().unwrap();
    assert_eq!(info.id, link_id);
    assert_eq!(info.output_node_id, source_id);
    assert_eq!(info.input_node_id, recorder_id);

    let (_, ok) = daemon.tool(
        "pw-link",
        &["-d", "test-source:monitor_FL", "test-recorder:input_FL"],
    );
    assert!(ok, "pw-link -d failed");
    wait_for(&event_loop, "the link's removal", || {
        events.borrow().contains(&RegistryEvent::Removed(link_id))
    });
    assert!(registry.global(link_id).is_none());

    // Stopping the daemon ends the connection.
    let core_events = Rc::new(RefCell::new(Vec::new()));
    let seen = core_events.clone();
    let _core_subscription = core.subscribe(move |event| seen.borrow_mut().push(event.clone()));
    daemon.stop();
    wait_for(&event_loop, "the disconnect", || !core.is_connected());
    assert_eq!(*core_events.borrow(), vec![CoreEvent::Disconnected]);
    assert!(matches!(
        block_on(&event_loop, "a sync after the end", core.sync()),
        Err(Error::Disconnected)
    ));
    assert!(registry.globals().is_empty());
}

/// The object `id` of a `pw-dump` listing.
fn dumped_object(daemon: &Daemon, id: u32) -> serde_json::Value {
    daemon
        .dump()
        .as_array()
        .expect("pw-dump prints an array")
        .iter()
        .find(|object| object["id"] == id)
        .unwrap_or_else(|| panic!("pw-dump has no object {id}"))
        .clone()
}

#[test]
fn ports_have_a_direction_and_params() {
    let Some((event_loop, daemon, _core, registry)) = connect("pwport") else {
        return;
    };
    let port_id = |node: &str, name: &str| {
        let node_id = node_global(&registry, node).id;
        registry
            .globals()
            .into_iter()
            .find(|global| {
                global.object_type == ObjectType::Port
                    && global.props.get("port.name") == Some(name)
                    && global.props.get_i64("node.id") == Some(i64::from(node_id))
            })
            .unwrap_or_else(|| panic!("no port {node}:{name}"))
            .id
    };
    // A sink's playback port takes input; a source's monitor port gives
    // output (`pw-dump`: `info.direction`).
    let playback_id = port_id("test-sink", "playback_FL");
    let monitor_id = port_id("test-source", "monitor_FL");
    let playback = registry
        .bind_port(playback_id)
        .expect("bind the playback port");
    let monitor = registry
        .bind_port(monitor_id)
        .expect("bind the monitor port");
    let formats = Rc::new(RefCell::new(Vec::new()));
    let seen = formats.clone();
    let _subscription = playback.subscribe(move |event| {
        if let PortEvent::Param { id, param, .. } = event {
            seen.borrow_mut().push((*id, param.clone()));
        }
    });
    playback.subscribe_params(&[param::ENUM_FORMAT]).unwrap();
    wait_for(&event_loop, "the port infos", || {
        playback.info().is_some() && monitor.info().is_some()
    });
    wait_for(&event_loop, "the formats", || !formats.borrow().is_empty());

    for (port, id, direction, name) in [
        (&playback, playback_id, Direction::Input, "input"),
        (&monitor, monitor_id, Direction::Output, "output"),
    ] {
        let info = port.info().unwrap();
        let dumped = dumped_object(&daemon, id);
        assert_eq!(dumped["info"]["direction"], name);
        assert_eq!(info.id, id);
        assert_eq!(info.direction, direction);
        assert_eq!(
            info.props.get("port.name"),
            dumped["info"]["props"]["port.name"].as_str()
        );
        assert!(
            info.params
                .iter()
                .any(|entry| entry.id == param::ENUM_FORMAT),
            "{:?}",
            info.params
        );
    }
    // The enumerated formats are `Format` objects with the `EnumFormat` id
    // (`pw-dump` lists them under `info.params.EnumFormat`).
    let dumped = dumped_object(&daemon, playback_id);
    let dumped_formats = dumped["info"]["params"]["EnumFormat"]
        .as_array()
        .map_or(0, Vec::len);
    let formats = formats.borrow();
    assert!(!formats.is_empty());
    if dumped_formats > 0 {
        assert_eq!(formats.len(), dumped_formats);
    }
    for (id, pod) in formats.iter() {
        assert_eq!(*id, param::ENUM_FORMAT);
        let object = pod.as_object().expect("a format object");
        assert_eq!(object.object_type, types::OBJECT_FORMAT);
        assert_eq!(object.object_id, param::ENUM_FORMAT);
    }
}

#[test]
fn the_own_client_is_described() {
    let Some((event_loop, daemon, _core, registry)) = connect("pwclient") else {
        return;
    };
    // The client's global has the credentials the daemon read from the
    // socket; the application's own properties come with the client's info.
    let own_pid = i64::from(std::process::id());
    let global = registry
        .globals()
        .into_iter()
        .find(|global| {
            global.object_type == ObjectType::Client
                && global.props.get_i64("pipewire.sec.pid") == Some(own_pid)
        })
        .expect("the daemon lists this client");
    let client = registry.bind_client(global.id).expect("bind the client");
    wait_for(&event_loop, "the client's info", || client.info().is_some());
    let info = client.info().unwrap();
    assert_eq!(info.id, global.id);
    let dumped = dumped_object(&daemon, global.id);
    assert_eq!(dumped["type"], "PipeWire:Interface:Client");
    for key in ["application.process.id", "application.process.binary"] {
        assert_eq!(
            info.props.get(key),
            dumped["info"]["props"][key]
                .as_str()
                .map(str::to_owned)
                .or_else(|| dumped["info"]["props"][key].as_i64().map(|n| n.to_string()))
                .as_deref(),
            "{key}"
        );
    }
    assert_eq!(info.props.get_i64("application.process.id"), Some(own_pid));
}
