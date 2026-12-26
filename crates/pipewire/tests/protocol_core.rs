//! HyperTK, no upstream counterpart: the core, the registry and the
//! proxies against a daemon played by the test over a `socketpair` (no
//! PipeWire involved). Expectations: the message layouts of PipeWire
//! 1.6.12's `protocol-native.c` and `module-metadata/protocol-native.c`,
//! the order of `context.c`/`core.c` (hello, then the client's properties),
//! `core.c`'s ping/pong and `proxy.c`'s destroy and id reuse, the footer of
//! `protocol-footer.c`.

#![cfg(target_endian = "little")]

mod protocol_support;

use std::cell::RefCell;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::time::{Duration, Instant};

use hypertk_core::EventLoop;
use hypertk_pipewire::connection::{Connection, Message, encode_header};
use hypertk_pipewire::spa::{interface, param, prop, types};
use hypertk_pipewire::{
    Core, CoreEvent, Error, MetadataEvent, MetadataProperty, NodeEvent, NodeState, ObjectType,
    ParamInfo, Pod, PodBuilder, PodObject, PodParser, PodProperty, Properties, RegistryEvent,
};
use protocol_support::{block_on, wait_for};

/// The daemon's end: a `Connection` and the `seq` of its next event.
struct FakeDaemon {
    connection: Connection,
    seq: u32,
}

impl FakeDaemon {
    /// Sends an event of object `id`.
    fn event(&mut self, id: u32, opcode: u8, body: Vec<u8>) {
        self.connection
            .send(Message {
                id,
                opcode,
                seq: self.seq,
                body,
                fds: Vec::new(),
            })
            .expect("send event");
        self.seq += 1;
    }

    /// The next `count` messages of the client (dispatching the loop).
    fn receive(&mut self, event_loop: &EventLoop, count: usize) -> Vec<Message> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut messages = Vec::new();
        while messages.len() < count {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for the client"
            );
            event_loop.dispatch(Some(Duration::from_millis(5))).unwrap();
            messages.extend(self.connection.receive().expect("receive"));
        }
        messages
    }

    fn receive_one(&mut self, event_loop: &EventLoop) -> Message {
        let mut messages = self.receive(event_loop, 1);
        assert_eq!(messages.len(), 1, "one message expected: {messages:?}");
        messages.remove(0)
    }

    /// Answers the client's sync message with `done`; returns its seq.
    fn answer_sync(&mut self, message: &Message) -> i32 {
        assert_eq!((message.id, message.opcode), (0, 2), "a core.sync");
        let mut args = PodParser::new(&message.body).push_struct().unwrap();
        assert_eq!(args.int(), Ok(0));
        let seq = args.int().unwrap();
        self.event(
            0,
            1,
            structure(|b| {
                b.int(0);
                b.int(seq);
            }),
        );
        seq
    }
}

/// A message body: one struct built by `build`.
fn structure(build: impl FnOnce(&mut PodBuilder)) -> Vec<u8> {
    let mut builder = PodBuilder::new();
    let frame = builder.push_struct();
    build(&mut builder);
    builder.pop(frame);
    builder.finish()
}

/// A dict as `push_dict` writes it.
fn dict(builder: &mut PodBuilder, pairs: &[(&str, &str)]) {
    let frame = builder.push_struct();
    builder.int(pairs.len() as i32);
    for (key, value) in pairs {
        builder.string(Some(key));
        builder.string(Some(value));
    }
    builder.pop(frame);
}

/// A dict read back.
fn read_dict(parser: &mut PodParser<'_>) -> Properties {
    let mut dict = parser.push_struct().unwrap();
    let count = dict.int().unwrap();
    let mut properties = Properties::new();
    for _ in 0..count {
        let key = dict.string().unwrap().unwrap();
        let value = dict.string().unwrap().unwrap_or_default();
        properties.insert(key, value);
    }
    properties
}

/// A loop, a core over a socketpair and the daemon's end, with the hello
/// and the client properties already read.
fn setup(properties: Properties) -> (EventLoop, Core, FakeDaemon, Vec<Message>) {
    let event_loop = EventLoop::new().expect("loop");
    let (ours, theirs) = UnixStream::pair().expect("socketpair");
    let core = Core::from_fd(OwnedFd::from(ours), properties).expect("core");
    let mut daemon = FakeDaemon {
        connection: Connection::new(OwnedFd::from(theirs)).unwrap(),
        seq: 0,
    };
    let hello = daemon.receive(&event_loop, 2);
    (event_loop, core, daemon, hello)
}

#[test]
fn hello_comes_first_then_the_client_properties() {
    let (_event_loop, core, _daemon, messages) = setup(Properties::from_pairs([(
        "application.name",
        "protocol test",
    )]));
    assert!(core.is_connected());
    assert_eq!(core.info(), None);
    let hello = &messages[0];
    assert_eq!((hello.id, hello.opcode, hello.seq), (0, 1, 0));
    let mut bytes = encode_header(
        hello.id,
        hello.opcode,
        hello.body.len() as u32,
        hello.seq,
        0,
    )
    .to_vec();
    bytes.extend_from_slice(&hello.body);
    assert_eq!(
        bytes,
        [
            0x00, 0x00, 0x00, 0x00, 0x18, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, // header
            0x10, 0x00, 0x00, 0x00, 0x0e, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x04, 0x00,
            0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // Struct { Int 4 }
        ]
    );
    let update = &messages[1];
    assert_eq!((update.id, update.opcode, update.seq), (1, 2, 1));
    let mut args = PodParser::new(&update.body).push_struct().unwrap();
    let props = read_dict(&mut args);
    assert!(args.at_end());
    assert_eq!(props.get("application.name"), Some("protocol test"));
    let pid = std::process::id().to_string();
    assert_eq!(props.get("application.process.id"), Some(pid.as_str()));
    assert!(props.get("application.process.binary").is_some());
}

#[test]
fn core_from_fd_needs_a_loop() {
    let (ours, _theirs) = UnixStream::pair().expect("socketpair");
    match Core::from_fd(OwnedFd::from(ours), Properties::new()) {
        Err(Error::Io(error)) => assert_eq!(error.kind(), std::io::ErrorKind::Other),
        Err(other) => panic!("unexpected error {other}"),
        Ok(_) => panic!("a core without a loop"),
    }
}

#[test]
fn ping_is_answered_with_pong() {
    let (event_loop, _core, mut daemon, _) = setup(Properties::new());
    daemon.event(
        0,
        2,
        structure(|b| {
            b.int(0);
            b.int(7);
        }),
    );
    let pong = daemon.receive_one(&event_loop);
    assert_eq!((pong.id, pong.opcode), (0, 3));
    assert_eq!(pong.seq, 2);
    let mut args = PodParser::new(&pong.body).push_struct().unwrap();
    assert_eq!(args.int(), Ok(0));
    assert_eq!(args.int(), Ok(7));
}

#[test]
fn done_resolves_the_matching_sync() {
    let (event_loop, core, mut daemon, _) = setup(Properties::new());
    let first = core.sync();
    let second = core.sync();
    let messages = daemon.receive(&event_loop, 2);
    // core_method_marshal_sync: SPA_RESULT_RETURN_ASYNC(message seq).
    for message in &messages {
        let mut args = PodParser::new(&message.body).push_struct().unwrap();
        assert_eq!(args.int(), Ok(0));
        assert_eq!(args.int(), Ok((0x4000_0000 | message.seq) as i32));
    }
    let second_seq = daemon.answer_sync(&messages[1]);
    assert_eq!(
        block_on(&event_loop, "second sync", second).unwrap(),
        second_seq
    );
    let first_seq = daemon.answer_sync(&messages[0]);
    assert_eq!(
        block_on(&event_loop, "first sync", first).unwrap(),
        first_seq
    );
    assert_eq!(first_seq, 0x4000_0002);
}

#[test]
fn info_is_merged() {
    let (event_loop, core, mut daemon, _) = setup(Properties::new());
    let events = Rc::new(RefCell::new(Vec::new()));
    let seen = events.clone();
    let _subscription = core.subscribe(move |event| seen.borrow_mut().push(event.clone()));
    let info = |mask: i64, props: &[(&str, &str)], name: &str| {
        let props: Vec<(String, String)> = props
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let name = name.to_string();
        structure(move |b| {
            b.int(0);
            b.int(1234);
            b.string(Some("user"));
            b.string(Some("host"));
            b.string(Some("1.6.12"));
            b.string(Some(&name));
            b.long(mask);
            let pairs: Vec<(&str, &str)> = props
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            dict(b, &pairs);
        })
    };
    daemon.event(0, 0, info(1, &[("core.name", "pipewire-0")], "pipewire-0"));
    wait_for(&event_loop, "the core info", || core.info().is_some());
    let first = core.info().unwrap();
    assert_eq!(first.name, "pipewire-0");
    assert_eq!(first.cookie, 1234);
    assert_eq!(first.props.get("core.name"), Some("pipewire-0"));
    // Without the props bit the props stay; the names are set once.
    daemon.event(0, 0, info(0, &[], "other"));
    wait_for(&event_loop, "the second info", || {
        events.borrow().len() == 2
    });
    let second = core.info().unwrap();
    assert_eq!(second.name, "pipewire-0");
    assert_eq!(second.props.get("core.name"), Some("pipewire-0"));
    assert_eq!(
        *events.borrow(),
        vec![CoreEvent::Info(1), CoreEvent::Info(0)]
    );
}

#[test]
fn error_with_epipe_on_the_core_disconnects() {
    let (event_loop, core, mut daemon, _) = setup(Properties::new());
    let events = Rc::new(RefCell::new(Vec::new()));
    let seen = events.clone();
    let _subscription = core.subscribe(move |event| seen.borrow_mut().push(event.clone()));
    let pending = core.sync();
    daemon.event(
        0,
        3,
        structure(|b| {
            b.int(0);
            b.int(2);
            b.int(-32);
            b.string(Some("x"));
        }),
    );
    wait_for(&event_loop, "the disconnect", || !core.is_connected());
    assert_eq!(
        *events.borrow(),
        vec![
            CoreEvent::Error {
                id: 0,
                seq: 2,
                res: -32,
                message: "x".into()
            },
            CoreEvent::Disconnected
        ]
    );
    assert!(matches!(
        block_on(&event_loop, "the pending sync", pending),
        Err(Error::Disconnected)
    ));
    assert!(matches!(
        block_on(&event_loop, "a new sync", core.sync()),
        Err(Error::Disconnected)
    ));
}

#[test]
fn other_errors_keep_the_connection() {
    let (event_loop, core, mut daemon, _) = setup(Properties::new());
    let events = Rc::new(RefCell::new(Vec::new()));
    let seen = events.clone();
    let _subscription = core.subscribe(move |event| seen.borrow_mut().push(event.clone()));
    daemon.event(
        0,
        3,
        structure(|b| {
            b.int(5);
            b.int(1);
            b.int(-22);
            b.string(None);
        }),
    );
    wait_for(&event_loop, "the error", || !events.borrow().is_empty());
    assert!(core.is_connected());
    assert_eq!(
        events.borrow()[0],
        CoreEvent::Error {
            id: 5,
            seq: 1,
            res: -22,
            message: String::new()
        }
    );
}

/// `registry.global(id, permissions, type, version, props)`.
fn global(id: u32, type_name: &str, version: u32, props: &[(&str, &str)]) -> Vec<u8> {
    let type_name = type_name.to_string();
    let props: Vec<(String, String)> = props
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    structure(move |b| {
        b.int(id as i32);
        b.int(0o710);
        b.string(Some(&type_name));
        b.int(version as i32);
        let pairs: Vec<(&str, &str)> = props
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        dict(b, &pairs);
    })
}

/// Gets the registry (id 2), announces a node (10), a metadata (11) and a
/// link (12), and completes the initial sync.
fn with_registry(
    event_loop: &EventLoop,
    core: &Core,
    daemon: &mut FakeDaemon,
) -> (hypertk_pipewire::Registry, Rc<RefCell<Vec<RegistryEvent>>>) {
    let registry = core.registry();
    let events = Rc::new(RefCell::new(Vec::new()));
    let seen = events.clone();
    registry
        .subscribe(move |event| seen.borrow_mut().push(event.clone()))
        .detach();
    let messages = daemon.receive(event_loop, 2);
    assert_eq!((messages[0].id, messages[0].opcode), (0, 5));
    let mut args = PodParser::new(&messages[0].body).push_struct().unwrap();
    assert_eq!(args.int(), Ok(3));
    assert_eq!(args.int(), Ok(2));
    daemon.event(
        2,
        0,
        global(
            10,
            interface::NODE,
            3,
            &[("node.name", "sink"), ("media.class", "Audio/Sink")],
        ),
    );
    daemon.event(
        2,
        0,
        global(11, interface::METADATA, 3, &[("metadata.name", "default")]),
    );
    daemon.event(2, 0, global(12, interface::LINK, 3, &[]));
    assert!(!registry.is_synced());
    daemon.answer_sync(&messages[1]);
    wait_for(event_loop, "the registry sync", || registry.is_synced());
    (registry, events)
}

/// The client's `registry.bind`: `(global id, type, version, new id)`.
fn read_bind(message: &Message) -> (u32, String, u32, u32) {
    assert_eq!((message.id, message.opcode), (2, 1), "a registry.bind");
    let mut args = PodParser::new(&message.body).push_struct().unwrap();
    (
        args.int().unwrap() as u32,
        args.string().unwrap().unwrap(),
        args.int().unwrap() as u32,
        args.int().unwrap() as u32,
    )
}

#[test]
fn registry_lists_globals_and_binds() {
    let (event_loop, core, mut daemon, _) = setup(Properties::new());
    let (registry, events) = with_registry(&event_loop, &core, &mut daemon);
    let globals = registry.globals();
    assert_eq!(globals.len(), 3);
    assert_eq!(globals[0].id, 10);
    assert_eq!(globals[0].object_type, ObjectType::Node);
    assert_eq!(globals[0].permissions, 0o710);
    assert_eq!(globals[0].props.get("media.class"), Some("Audio/Sink"));
    assert_eq!(globals[1].object_type, ObjectType::Metadata);
    assert_eq!(registry.global(12).unwrap().object_type, ObjectType::Link);
    assert_eq!(events.borrow().len(), 4);
    assert_eq!(events.borrow()[3], RegistryEvent::Synced);

    // Wrong type and unknown ids.
    assert!(matches!(registry.bind_node(11), Err(Error::NotFound(11))));
    assert!(matches!(registry.bind_device(10), Err(Error::NotFound(10))));
    assert!(matches!(registry.bind_node(99), Err(Error::NotFound(99))));

    let node = registry.bind_node(10).expect("bind");
    assert_eq!(node.id(), 10);
    let bind = daemon.receive_one(&event_loop);
    assert_eq!(read_bind(&bind), (10, interface::NODE.to_string(), 3, 3));
    assert_eq!(node.info(), None);

    // A node info with every bit, then one with the state only.
    let node_events = Rc::new(RefCell::new(Vec::new()));
    let seen = node_events.clone();
    let _subscription = node.subscribe(move |event| seen.borrow_mut().push(event.clone()));
    let info = |mask: i64, state: u32, error: Option<&'static str>| {
        structure(move |b| {
            b.int(10);
            b.int(1);
            b.int(2);
            b.long(mask);
            b.int(1);
            b.int(2);
            b.id(state);
            b.string(error);
            dict(b, &[("node.name", "sink")]);
            let frame = b.push_struct();
            b.int(1);
            b.id(param::PROPS);
            b.int(6);
            b.pop(frame);
        })
    };
    daemon.event(3, 0, info(0x1f, 2, None));
    wait_for(&event_loop, "the node info", || node.info().is_some());
    let first = node.info().unwrap();
    assert_eq!(first.id, 10);
    assert_eq!((first.max_input_ports, first.max_output_ports), (1, 2));
    assert_eq!((first.n_input_ports, first.n_output_ports), (1, 2));
    assert_eq!(first.state, NodeState::Idle);
    assert_eq!(first.props.get("node.name"), Some("sink"));
    assert_eq!(
        first.params,
        vec![ParamInfo {
            id: param::PROPS,
            flags: param::INFO_READ | param::INFO_WRITE
        }]
    );
    daemon.event(3, 0, info(0x4, u32::MAX, Some("failed")));
    wait_for(&event_loop, "the second info", || {
        node_events.borrow().len() == 2
    });
    let second = node.info().unwrap();
    assert_eq!(second.state, NodeState::Error);
    assert_eq!(second.error.as_deref(), Some("failed"));
    assert_eq!(second.props.get("node.name"), Some("sink"));
    assert_eq!(second.params.len(), 1);

    // A param.
    let props = Pod::Object(PodObject {
        object_type: types::OBJECT_PROPS,
        object_id: param::PROPS,
        properties: vec![PodProperty {
            key: prop::MUTE,
            flags: 0,
            value: Pod::Bool(true),
        }],
    });
    let param_pod = props.clone();
    daemon.event(
        3,
        1,
        structure(move |b| {
            b.int(9);
            b.id(param::PROPS);
            b.int(0);
            b.int(1);
            b.pod(&param_pod);
        }),
    );
    wait_for(&event_loop, "the param", || node_events.borrow().len() == 3);
    assert_eq!(
        *node_events.borrow(),
        vec![
            NodeEvent::Info(0x1f),
            NodeEvent::Info(0x4),
            NodeEvent::Param {
                seq: 9,
                id: param::PROPS,
                index: 0,
                next: 1,
                param: props.clone()
            }
        ]
    );

    // Methods on the node.
    node.subscribe_params(&[param::PROPS]).unwrap();
    node.set_param(param::PROPS, 0, &props).unwrap();
    node.enum_params(4, param::ROUTE, 0, 10, None).unwrap();
    let methods = daemon.receive(&event_loop, 3);
    assert_eq!((methods[0].id, methods[0].opcode), (3, 1));
    let mut args = PodParser::new(&methods[0].body).push_struct().unwrap();
    assert_eq!(args.pod(), Ok(Pod::id_array(&[param::PROPS])));
    assert_eq!((methods[1].id, methods[1].opcode), (3, 3));
    let mut args = PodParser::new(&methods[1].body).push_struct().unwrap();
    assert_eq!(args.id(), Ok(param::PROPS));
    assert_eq!(args.int(), Ok(0));
    assert_eq!(args.pod(), Ok(props));
    assert_eq!((methods[2].id, methods[2].opcode), (3, 2));
    let mut args = PodParser::new(&methods[2].body).push_struct().unwrap();
    assert_eq!(args.int(), Ok(4));
    assert_eq!(args.id(), Ok(param::ROUTE));
    assert_eq!(args.int(), Ok(0));
    assert_eq!(args.int(), Ok(10));
    assert_eq!(args.pod(), Ok(Pod::None));
}

#[test]
fn ids_are_reused_only_after_remove_id() {
    let (event_loop, core, mut daemon, _) = setup(Properties::new());
    let (registry, _) = with_registry(&event_loop, &core, &mut daemon);
    let node = registry.bind_node(10).unwrap();
    assert_eq!(read_bind(&daemon.receive_one(&event_loop)).3, 3);
    drop(node);
    // pw_proxy_destroy: core.destroy(3).
    let destroy = daemon.receive_one(&event_loop);
    assert_eq!((destroy.id, destroy.opcode), (0, 7));
    assert_eq!(
        PodParser::new(&destroy.body).push_struct().unwrap().int(),
        Ok(3)
    );
    // 3 is a zombie until remove_id: the next proxy gets 4.
    let link = registry.bind_link(12).unwrap();
    assert_eq!(read_bind(&daemon.receive_one(&event_loop)).3, 4);
    daemon.event(0, 4, structure(|b| b.int(3)));
    // An event for the zombie is dropped silently.
    daemon.event(3, 0, structure(|b| b.int(0)));
    let sync = core.sync();
    let message = daemon.receive_one(&event_loop);
    daemon.answer_sync(&message);
    block_on(&event_loop, "the sync", sync).unwrap();
    let metadata = registry.bind_metadata(11).unwrap();
    assert_eq!(read_bind(&daemon.receive_one(&event_loop)).3, 3);
    assert_eq!(metadata.name(), "default");
    assert_eq!(link.id(), 12);
}

#[test]
fn global_remove_then_remove_id_kills_the_proxy() {
    let (event_loop, core, mut daemon, _) = setup(Properties::new());
    let (registry, events) = with_registry(&event_loop, &core, &mut daemon);
    let node = registry.bind_node(10).unwrap();
    daemon.receive_one(&event_loop);
    let node_events = Rc::new(RefCell::new(Vec::new()));
    let seen = node_events.clone();
    let _subscription = node.subscribe(move |event| seen.borrow_mut().push(event.clone()));
    daemon.event(2, 1, structure(|b| b.int(10)));
    wait_for(&event_loop, "the global removal", || {
        registry.global(10).is_none()
    });
    assert_eq!(events.borrow().last(), Some(&RegistryEvent::Removed(10)));
    assert!(matches!(
        node.subscribe_params(&[2]),
        Err(Error::NotFound(10))
    ));
    daemon.event(0, 4, structure(|b| b.int(3)));
    wait_for(&event_loop, "the proxy removal", || {
        !node_events.borrow().is_empty()
    });
    assert_eq!(*node_events.borrow(), vec![NodeEvent::Removed]);
    // Dropping a removed proxy sends nothing; the id is free.
    drop(node);
    let link = registry.bind_link(12).unwrap();
    assert_eq!(read_bind(&daemon.receive_one(&event_loop)).3, 3);
    drop(link);
}

/// `metadata.property(subject, key, type, value)`.
fn property(
    subject: u32,
    key: Option<&'static str>,
    value_type: Option<&'static str>,
    value: Option<&'static str>,
) -> Vec<u8> {
    structure(move |b| {
        b.int(subject as i32);
        b.string(key);
        b.string(value_type);
        b.string(value);
    })
}

#[test]
fn metadata_properties_follow_impl_metadata() {
    let (event_loop, core, mut daemon, _) = setup(Properties::new());
    let (registry, _) = with_registry(&event_loop, &core, &mut daemon);
    let metadata = registry.bind_metadata(11).unwrap();
    let id = read_bind(&daemon.receive_one(&event_loop)).3;
    let events = Rc::new(RefCell::new(Vec::new()));
    let seen = events.clone();
    let _subscription = metadata.subscribe(move |event| seen.borrow_mut().push(event.clone()));
    let json = Some("Spa:String:JSON");
    daemon.event(
        id,
        0,
        property(
            0,
            Some("default.audio.sink"),
            json,
            Some("{\"name\":\"a\"}"),
        ),
    );
    daemon.event(
        id,
        0,
        property(
            0,
            Some("default.audio.sink"),
            json,
            Some("{\"name\":\"b\"}"),
        ),
    );
    daemon.event(id, 0, property(5, Some("x"), None, Some("1")));
    daemon.event(id, 0, property(5, Some("y"), None, Some("2")));
    daemon.event(id, 0, property(0, Some("other"), json, Some("{}")));
    daemon.event(id, 0, property(0, Some("other"), None, None));
    daemon.event(id, 0, property(5, None, None, None));
    wait_for(&event_loop, "the metadata events", || {
        events.borrow().len() == 7
    });
    let sink = MetadataProperty {
        subject: 0,
        key: "default.audio.sink".into(),
        value_type: "Spa:String:JSON".into(),
        value: "{\"name\":\"b\"}".into(),
    };
    assert_eq!(metadata.properties(), vec![sink.clone()]);
    assert_eq!(
        metadata.property(0, "default.audio.sink"),
        Some(sink.clone())
    );
    assert_eq!(metadata.property(5, "x"), None);
    let events = events.borrow();
    assert_eq!(events[1], MetadataEvent::Set(sink));
    assert_eq!(
        events[2],
        MetadataEvent::Set(MetadataProperty {
            subject: 5,
            key: "x".into(),
            value_type: String::new(),
            value: "1".into()
        })
    );
    assert_eq!(
        events[5],
        MetadataEvent::Removed {
            subject: 0,
            key: "other".into()
        }
    );
    assert_eq!(events[6], MetadataEvent::Cleared { subject: 5 });

    // Methods.
    metadata
        .set_property(
            0,
            "default.configured.audio.sink",
            json,
            Some("{\"name\":\"a\"}"),
        )
        .unwrap();
    metadata.set_property(0, "k", json, None).unwrap();
    metadata.clear().unwrap();
    let methods = daemon.receive(&event_loop, 3);
    assert_eq!((methods[0].id, methods[0].opcode), (id, 1));
    let mut args = PodParser::new(&methods[0].body).push_struct().unwrap();
    assert_eq!(args.int(), Ok(0));
    assert_eq!(
        args.string(),
        Ok(Some("default.configured.audio.sink".into()))
    );
    assert_eq!(args.string(), Ok(Some("Spa:String:JSON".into())));
    assert_eq!(args.string(), Ok(Some("{\"name\":\"a\"}".into())));
    let mut args = PodParser::new(&methods[1].body).push_struct().unwrap();
    assert_eq!(args.int(), Ok(0));
    assert_eq!(args.string(), Ok(Some("k".into())));
    assert_eq!(args.string(), Ok(None));
    assert_eq!(args.string(), Ok(None));
    assert_eq!((methods[2].id, methods[2].opcode), (id, 2));
    let mut args = PodParser::new(&methods[2].body).push_struct().unwrap();
    assert_eq!(args.pod(), Ok(Pod::None));
}

#[test]
fn generation_footer_is_echoed_once() {
    let (event_loop, core, mut daemon, _) = setup(Properties::new());
    // A ping carrying FOOTER_CORE_OPCODE_GENERATION 5 and an unknown
    // footer opcode.
    let mut body = structure(|b| {
        b.int(0);
        b.int(1);
    });
    let mut footer = PodBuilder::new();
    let outer = footer.push_struct();
    footer.id(7);
    let inner = footer.push_struct();
    footer.string(Some("future"));
    footer.pop(inner);
    footer.id(0);
    let inner = footer.push_struct();
    footer.long(5);
    footer.pop(inner);
    footer.pop(outer);
    body.extend(footer.finish());
    daemon.event(0, 2, body);
    let pong = daemon.receive_one(&event_loop);
    assert_eq!((pong.id, pong.opcode), (0, 3));
    // The pong carries FOOTER_CLIENT_OPCODE_GENERATION 5.
    let mut parser = PodParser::new(&pong.body);
    parser.push_struct().unwrap();
    let mut footer = parser.push_struct().expect("a footer");
    assert_eq!(footer.id(), Ok(0));
    let mut args = footer.push_struct().unwrap();
    assert_eq!(args.long(), Ok(5));
    assert!(footer.at_end());
    // The next message has none.
    let _sync = core.sync();
    let sync = daemon.receive_one(&event_loop);
    let mut parser = PodParser::new(&sync.body);
    parser.push_struct().unwrap();
    assert!(parser.at_end());
}

#[test]
fn malformed_messages_are_skipped() {
    let (event_loop, core, mut daemon, _) = setup(Properties::new());
    let sync = core.sync();
    let message = daemon.receive_one(&event_loop);
    // A done whose body is not a struct, an unknown core opcode, an event
    // for an unknown object, a done of a wrong shape.
    daemon.event(0, 1, vec![1, 2, 3]);
    daemon.event(0, 42, structure(|b| b.int(1)));
    daemon.event(77, 0, structure(|b| b.int(1)));
    daemon.event(0, 1, structure(|b| b.string(Some("x"))));
    let seq = daemon.answer_sync(&message);
    assert_eq!(block_on(&event_loop, "the sync", sync).unwrap(), seq);
    assert!(core.is_connected());
}

#[test]
fn broken_framing_disconnects_and_kills_proxies() {
    let (event_loop, core, mut daemon, _) = setup(Properties::new());
    let (registry, _) = with_registry(&event_loop, &core, &mut daemon);
    let node = registry.bind_node(10).unwrap();
    daemon.receive_one(&event_loop);
    let node_events = Rc::new(RefCell::new(Vec::new()));
    let seen = node_events.clone();
    let _subscription = node.subscribe(move |event| seen.borrow_mut().push(event.clone()));
    // A header that announces an fd that never comes.
    send_raw(&mut daemon, &encode_header(0, 1, 0, 100, 1));
    wait_for(&event_loop, "the disconnect", || !core.is_connected());
    assert_eq!(*node_events.borrow(), vec![NodeEvent::Removed]);
    assert!(registry.globals().is_empty());
    assert!(matches!(
        node.subscribe_params(&[2]),
        Err(Error::Disconnected)
    ));
    assert!(matches!(registry.bind_node(10), Err(Error::Disconnected)));
}

/// Writes raw bytes on the daemon's socket.
fn send_raw(daemon: &mut FakeDaemon, bytes: &[u8]) {
    use std::io::Write;
    let fd = daemon.connection.fd().try_clone_to_owned().unwrap();
    let mut stream = UnixStream::from(fd);
    stream.write_all(bytes).unwrap();
}

#[test]
fn daemon_closing_disconnects_once() {
    let (event_loop, core, daemon, _) = setup(Properties::new());
    let events = Rc::new(RefCell::new(Vec::new()));
    let seen = events.clone();
    let _subscription = core.subscribe(move |event| seen.borrow_mut().push(event.clone()));
    drop(daemon);
    wait_for(&event_loop, "the disconnect", || !core.is_connected());
    core.disconnect();
    for _ in 0..3 {
        event_loop.dispatch(Some(Duration::from_millis(5))).unwrap();
    }
    assert_eq!(*events.borrow(), vec![CoreEvent::Disconnected]);
}

#[test]
fn callbacks_may_drop_proxies_and_disconnect() {
    let (event_loop, core, mut daemon, _) = setup(Properties::new());
    let (registry, _) = with_registry(&event_loop, &core, &mut daemon);
    let node = Rc::new(RefCell::new(Some(registry.bind_node(10).unwrap())));
    daemon.receive_one(&event_loop);
    let holder = node.clone();
    let subscription = node.borrow().as_ref().unwrap().subscribe(move |_| {
        // Drop the only handle from inside its own callback.
        holder.borrow_mut().take();
    });
    daemon.event(
        3,
        1,
        structure(|b| {
            b.int(0);
            b.id(2);
            b.int(0);
            b.int(0);
            b.none();
        }),
    );
    let destroy = daemon.receive_one(&event_loop);
    assert_eq!((destroy.id, destroy.opcode), (0, 7));
    assert!(node.borrow().is_none());
    drop(subscription);

    let disconnecting = core.clone();
    let events = Rc::new(RefCell::new(Vec::new()));
    let seen = events.clone();
    let _subscription = core.subscribe(move |event| {
        seen.borrow_mut().push(event.clone());
        if matches!(event, CoreEvent::Error { .. }) {
            disconnecting.disconnect();
        }
    });
    daemon.event(
        0,
        3,
        structure(|b| {
            b.int(1);
            b.int(0);
            b.int(-5);
            b.string(Some("io"));
        }),
    );
    wait_for(&event_loop, "the disconnect", || !core.is_connected());
    assert_eq!(events.borrow().len(), 2);
    assert_eq!(events.borrow()[1], CoreEvent::Disconnected);
}

#[test]
fn a_flooding_daemon_does_not_hold_the_loop() {
    // A daemon (or the clients it relays) that sends faster than the client
    // reads: one readiness of the socket reads a bounded batch
    // (`Connection::receive`: at most 64 reads of 32 KiB) and returns to the
    // loop; the rest is read on the next turns. Reading until the socket is
    // empty would keep the loop in one dispatch for as long as the flood
    // lasts.
    let (event_loop, core, daemon, _) = setup(Properties::new());
    let fd = daemon.connection.fd().try_clone_to_owned().unwrap();
    let ping = {
        let body = structure(|b| {
            b.int(0);
            b.int(7);
        });
        let mut bytes = encode_header(0, 2, body.len() as u32, 0, 0).to_vec();
        bytes.extend_from_slice(&body);
        // 64 pings per write.
        bytes.repeat(64)
    };
    let flood = Duration::from_millis(1500);
    let writer = std::thread::spawn(move || {
        let end = Instant::now() + flood;
        let mut written = 0usize;
        let mut pending: &[u8] = &[];
        while Instant::now() < end {
            if pending.is_empty() {
                pending = &ping;
            }
            match rustix::io::write(&fd, pending) {
                Ok(count) => {
                    written += count;
                    pending = &pending[count..];
                }
                Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => {
                    std::thread::yield_now();
                }
                Err(error) => panic!("flood write failed: {error}"),
            }
        }
        // Complete the last message so that the stream stays framed (the
        // client keeps reading until this thread has ended).
        while !pending.is_empty() {
            match rustix::io::write(&fd, pending) {
                Ok(count) => pending = &pending[count..],
                Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => {
                    std::thread::yield_now();
                }
                Err(error) => panic!("flood write failed: {error}"),
            }
        }
        written
    });
    let start = Instant::now();
    let mut longest = Duration::ZERO;
    let mut turns = 0u32;
    while !writer.is_finished() {
        assert!(
            start.elapsed() < flood + Duration::from_secs(20),
            "the flood did not end"
        );
        let in_flood = start.elapsed() < flood;
        let turn = Instant::now();
        event_loop
            .dispatch(Some(Duration::from_millis(5)))
            .expect("dispatch");
        if in_flood {
            longest = longest.max(turn.elapsed());
            turns += 1;
        }
    }
    let written = writer.join().unwrap();
    assert!(written > 2 << 20, "the flood wrote only {written} bytes");
    assert!(core.is_connected());
    // Many turns, none of them anywhere near the flood's length.
    assert!(
        longest < Duration::from_millis(700) && turns >= 3,
        "longest turn {longest:?}, {turns} turns during a {flood:?} flood"
    );
    drop(daemon);
}
