//! HyperTK, no upstream counterpart: the device, port and client proxies
//! against a daemon played by the test over a `socketpair` (no PipeWire
//! involved). Expectations: the message layouts of PipeWire 1.6.12's
//! `protocol-native.c` (`device_marshal_info`, `port_marshal_info`,
//! `client_marshal_info`, `client_marshal_permissions`,
//! `{device,port}_marshal_param`, `device_demarshal_set_param`,
//! `{device,port}_demarshal_{subscribe,enum}_params`), the opcodes of
//! `device.h`, `port.h` and `client.h`, the change masks of `device.h`,
//! `port.h` and `client.h`, and the merge rules of `introspect.c`.

#![cfg(target_endian = "little")]

#[path = "protocol_support/fake_daemon.rs"]
mod fake_daemon;

use std::cell::RefCell;
use std::rc::Rc;

use fake_daemon::{Announce, FakeDaemon, announce, params, setup, structure};
use hypertk_core::EventLoop;
use hypertk_pipewire::spa::{Direction, interface, param, prop, route, types};
use hypertk_pipewire::{
    Client, ClientEvent, Device, DeviceEvent, Error, ParamInfo, Pod, PodObject, PodParser,
    PodProperty, Port, PortEvent, Registry,
};

type Events<T> = Rc<RefCell<Vec<T>>>;

fn recorder<T: Clone + 'static>() -> (Events<T>, impl FnMut(&T) + 'static) {
    let list = Rc::new(RefCell::new(Vec::new()));
    let sink = list.clone();
    (list, move |value: &T| sink.borrow_mut().push(value.clone()))
}

/// A registry with the given globals announced and synced.
fn registry_with(
    globals: &[Announce<'_>],
) -> (EventLoop, hypertk_pipewire::Core, FakeDaemon, Registry) {
    let (event_loop, core, mut daemon) = setup();
    let registry = core.registry();
    announce(&event_loop, &mut daemon, &registry, globals);
    (event_loop, core, daemon, registry)
}

/// A `Route` param as `param/route.h` lays it out (`index`, `direction`,
/// `device`, `name`, `props`).
fn route_pod(index: i32, direction: u32, device: i32, volumes: &[f32]) -> Pod {
    let property = |key, value| PodProperty {
        key,
        flags: 0,
        value,
    };
    Pod::Object(PodObject {
        object_type: types::OBJECT_PARAM_ROUTE,
        object_id: param::ROUTE,
        properties: vec![
            property(route::INDEX, Pod::Int(index)),
            property(route::DIRECTION, Pod::Id(direction)),
            property(route::DEVICE, Pod::Int(device)),
            property(route::NAME, Pod::String(String::from("analog-output"))),
            property(
                route::PROPS,
                Pod::Object(PodObject {
                    object_type: types::OBJECT_PROPS,
                    object_id: param::PROPS,
                    properties: vec![
                        property(prop::MUTE, Pod::Bool(false)),
                        property(prop::CHANNEL_VOLUMES, Pod::float_array(volumes)),
                    ],
                }),
            ),
        ],
    })
}

/// `{device,port}_marshal_param`.
fn param_event(seq: i32, id: u32, index: u32, next: u32, pod: &Pod) -> Vec<u8> {
    structure(|b| {
        b.int(seq);
        b.id(id);
        b.int(index as i32);
        b.int(next as i32);
        b.pod(pod);
    })
}

#[test]
fn a_device_is_bound_described_and_controlled() {
    let (event_loop, _core, mut daemon, registry) = registry_with(&[
        Announce {
            id: 20,
            type_name: interface::DEVICE,
            version: 3,
            props: &[
                ("device.name", "alsa_card.test"),
                ("media.class", "Audio/Device"),
            ],
        },
        Announce {
            id: 21,
            type_name: interface::NODE,
            version: 3,
            props: &[("node.name", "not-a-device")],
        },
    ]);
    // A node is not a device.
    assert!(matches!(registry.bind_device(21), Err(Error::NotFound(21))));

    let device: Device = registry.bind_device(20).expect("bind the device");
    assert_eq!(device.id(), 20);
    assert!(device.info().is_none());
    daemon.wait(&event_loop, "the bind", |d| d.bound.contains_key(&20));
    // registry.bind(global, type, version, new id): the first id after the
    // core, the client and the registry is 3.
    assert_eq!(daemon.binds.len(), 1);
    let bind = &daemon.binds[0];
    assert_eq!(
        (
            bind.global,
            bind.type_name.as_str(),
            bind.version,
            bind.new_id
        ),
        (20, interface::DEVICE, 3, 3)
    );
    let proxy = daemon.bound[&20];
    let (events, callback) = recorder();
    let _subscription = device.subscribe(callback);

    // device.info with props and params; the serial flag is a param flag.
    let info = |mask: i64, props: &[(&str, &str)], entries: &[(u32, u32)]| {
        structure(|b| {
            b.int(20);
            b.long(mask);
            fake_daemon::dict(b, props);
            params(b, entries);
        })
    };
    daemon.event(
        proxy,
        0,
        info(
            0x3,
            &[
                ("device.name", "alsa_card.test"),
                ("device.nick", "Test Card"),
            ],
            &[
                (param::ENUM_ROUTE, param::INFO_READ),
                (param::ROUTE, param::INFO_READ | param::INFO_WRITE),
            ],
        ),
    );
    daemon.wait(&event_loop, "the device info", |_| device.info().is_some());
    let first = device.info().unwrap();
    assert_eq!(first.id, 20);
    assert_eq!(first.props.get("device.nick"), Some("Test Card"));
    assert_eq!(
        first.params,
        [
            ParamInfo {
                id: param::ENUM_ROUTE,
                flags: param::INFO_READ
            },
            ParamInfo {
                id: param::ROUTE,
                flags: param::INFO_READ | param::INFO_WRITE
            },
        ]
    );
    // A second info with only the params bit: the props of the event are
    // ignored, the params are replaced as a whole.
    daemon.event(
        proxy,
        0,
        info(
            0x2,
            &[("device.name", "ignored")],
            &[(
                param::ROUTE,
                param::INFO_READ | param::INFO_WRITE | param::INFO_SERIAL,
            )],
        ),
    );
    daemon.wait(&event_loop, "the second info", |_| {
        events.borrow().len() == 2
    });
    let second = device.info().unwrap();
    assert_eq!(second.props.get("device.name"), Some("alsa_card.test"));
    assert_eq!(
        second.params,
        [ParamInfo {
            id: param::ROUTE,
            flags: param::INFO_READ | param::INFO_WRITE | param::INFO_SERIAL
        }]
    );
    // A third with the props bit only: the params stay.
    daemon.event(proxy, 0, info(0x1, &[("device.name", "renamed")], &[]));
    daemon.wait(&event_loop, "the third info", |_| {
        events.borrow().len() == 3
    });
    let third = device.info().unwrap();
    assert_eq!(third.props.get("device.name"), Some("renamed"));
    assert_eq!(third.params.len(), 1);

    // A param event: (seq, id, index, next, param).
    let current = route_pod(3, 1, 1, &[0.125, 0.125]);
    daemon.event(proxy, 1, param_event(4, param::ROUTE, 2, 3, &current));
    daemon.wait(&event_loop, "the param", |_| events.borrow().len() == 4);
    assert_eq!(
        *events.borrow(),
        [
            DeviceEvent::Info(0x3),
            DeviceEvent::Info(0x2),
            DeviceEvent::Info(0x1),
            DeviceEvent::Param {
                seq: 4,
                id: param::ROUTE,
                index: 2,
                next: 3,
                param: current.clone(),
            },
        ]
    );

    // The methods: subscribe_params = 1, enum_params = 2, set_param = 3.
    let filter = Pod::Object(PodObject {
        object_type: types::OBJECT_PARAM_ROUTE,
        object_id: param::ROUTE,
        properties: vec![PodProperty {
            key: route::INDEX,
            flags: 0,
            value: Pod::Int(3),
        }],
    });
    let written = route_pod(3, 1, 1, &[0.015625, 0.015625]);
    device
        .subscribe_params(&[param::ROUTE, param::PROFILE])
        .unwrap();
    device
        .enum_params(11, param::ENUM_ROUTE, 5, 2, Some(&filter))
        .unwrap();
    device
        .enum_params(12, param::ROUTE, 0, u32::MAX, None)
        .unwrap();
    device.set_param(param::ROUTE, 0, &written).unwrap();
    daemon.wait(&event_loop, "the methods", |d| d.calls_to(proxy).len() == 4);
    let calls = daemon.calls_to(proxy);
    assert_eq!(calls[0].opcode, 1);
    let mut args = PodParser::new(&calls[0].body).push_struct().unwrap();
    assert_eq!(
        args.pod(),
        Ok(Pod::id_array(&[param::ROUTE, param::PROFILE]))
    );
    assert_eq!(calls[1].opcode, 2);
    let mut args = PodParser::new(&calls[1].body).push_struct().unwrap();
    assert_eq!(args.int(), Ok(11));
    assert_eq!(args.id(), Ok(param::ENUM_ROUTE));
    assert_eq!(args.int(), Ok(5));
    assert_eq!(args.int(), Ok(2));
    assert_eq!(args.pod(), Ok(filter));
    assert_eq!(calls[2].opcode, 2);
    let mut args = PodParser::new(&calls[2].body).push_struct().unwrap();
    assert_eq!(args.int(), Ok(12));
    assert_eq!(args.id(), Ok(param::ROUTE));
    assert_eq!(args.int(), Ok(0));
    assert_eq!(args.int(), Ok(-1));
    assert_eq!(args.pod(), Ok(Pod::None));
    assert_eq!(calls[3].opcode, 3);
    let mut args = PodParser::new(&calls[3].body).push_struct().unwrap();
    assert_eq!(args.id(), Ok(param::ROUTE));
    assert_eq!(args.int(), Ok(0));
    assert_eq!(args.pod(), Ok(written));
    assert!(args.at_end());

    // global_remove: the methods fail with NotFound; remove_id ends it.
    daemon.global_remove(20);
    daemon.wait(&event_loop, "the global's removal", |_| {
        registry.global(20).is_none()
    });
    assert!(matches!(
        device.set_param(param::ROUTE, 0, &current),
        Err(Error::NotFound(20))
    ));
    assert!(matches!(
        device.subscribe_params(&[param::ROUTE]),
        Err(Error::NotFound(20))
    ));
    daemon.remove_id(proxy);
    daemon.wait(&event_loop, "remove_id", |_| events.borrow().len() == 5);
    assert_eq!(events.borrow()[4], DeviceEvent::Removed);
}

#[test]
fn a_port_has_a_direction_params_and_methods() {
    let (event_loop, _core, mut daemon, registry) = registry_with(&[
        Announce {
            id: 30,
            type_name: interface::PORT,
            version: 3,
            props: &[("port.name", "playback_FL")],
        },
        Announce {
            id: 31,
            type_name: interface::PORT,
            version: 2,
            props: &[("port.name", "capture_FL")],
        },
    ]);
    let input: Port = registry.bind_port(30).expect("bind the input port");
    // The client speaks version 3; a daemon that announces 2 gets 2.
    let output: Port = registry.bind_port(31).expect("bind the output port");
    daemon.wait(&event_loop, "the binds", |d| d.binds.len() == 2);
    assert_eq!((daemon.binds[0].version, daemon.binds[0].new_id), (3, 3));
    assert_eq!(
        (
            daemon.binds[1].type_name.as_str(),
            daemon.binds[1].version,
            daemon.binds[1].new_id
        ),
        (interface::PORT, 2, 4)
    );
    let (input_events, callback) = recorder();
    let _input_subscription = input.subscribe(callback);
    let (output_events, callback) = recorder();
    let _output_subscription = output.subscribe(callback);

    // port.info: (id, direction, change_mask, props, params); SPA_DIRECTION
    // input = 0, output = 1.
    let info =
        |id: i32, direction: i32, mask: i64, props: &[(&str, &str)], entries: &[(u32, u32)]| {
            structure(|b| {
                b.int(id);
                b.int(direction);
                b.long(mask);
                fake_daemon::dict(b, props);
                params(b, entries);
            })
        };
    daemon.event(
        3,
        0,
        info(
            30,
            0,
            0x3,
            &[("port.name", "playback_FL"), ("port.direction", "in")],
            &[
                (param::ENUM_FORMAT, param::INFO_READ),
                (param::FORMAT, param::INFO_WRITE),
            ],
        ),
    );
    daemon.event(4, 0, info(31, 1, 0x1, &[("port.name", "capture_FL")], &[]));
    daemon.wait(&event_loop, "the port infos", |_| {
        input.info().is_some() && output.info().is_some()
    });
    let input_info = input.info().unwrap();
    assert_eq!(input_info.id, 30);
    assert_eq!(input_info.direction, Direction::Input);
    assert_eq!(input_info.props.get("port.direction"), Some("in"));
    assert_eq!(
        input_info.params,
        [
            ParamInfo {
                id: param::ENUM_FORMAT,
                flags: param::INFO_READ
            },
            ParamInfo {
                id: param::FORMAT,
                flags: param::INFO_WRITE
            },
        ]
    );
    let output_info = output.info().unwrap();
    assert_eq!(output_info.direction, Direction::Output);
    assert_eq!(output_info.props.get("port.name"), Some("capture_FL"));
    assert!(output_info.params.is_empty());

    // A later info keeps the direction of the first and replaces only what
    // its mask names.
    daemon.event(3, 0, info(30, 1, 0x2, &[("port.name", "ignored")], &[]));
    daemon.wait(&event_loop, "the second info", |_| {
        input_events.borrow().len() == 2
    });
    let merged = input.info().unwrap();
    assert_eq!(merged.direction, Direction::Input);
    assert_eq!(merged.props.get("port.name"), Some("playback_FL"));
    assert!(merged.params.is_empty());

    // A param event.
    let format = Pod::Object(PodObject {
        object_type: types::OBJECT_FORMAT,
        object_id: param::ENUM_FORMAT,
        properties: vec![PodProperty {
            key: 1,
            flags: 0,
            value: Pod::Id(1),
        }],
    });
    daemon.event(3, 1, param_event(7, param::ENUM_FORMAT, 0, 1, &format));
    daemon.wait(&event_loop, "the param", |_| {
        input_events.borrow().len() == 3
    });
    assert_eq!(
        input_events.borrow()[2],
        hypertk_pipewire::PortEvent::Param {
            seq: 7,
            id: param::ENUM_FORMAT,
            index: 0,
            next: 1,
            param: format,
        }
    );
    assert_eq!(
        output_events.borrow().len(),
        1,
        "the other port is not told"
    );

    // Methods: subscribe_params = 1, enum_params = 2.
    input.subscribe_params(&[param::ENUM_FORMAT]).unwrap();
    input.enum_params(8, param::FORMAT, 1, 3, None).unwrap();
    daemon.wait(&event_loop, "the methods", |d| d.calls_to(3).len() == 2);
    let calls = daemon.calls_to(3);
    assert_eq!(calls[0].opcode, 1);
    let mut args = PodParser::new(&calls[0].body).push_struct().unwrap();
    assert_eq!(args.pod(), Ok(Pod::id_array(&[param::ENUM_FORMAT])));
    assert_eq!(calls[1].opcode, 2);
    let mut args = PodParser::new(&calls[1].body).push_struct().unwrap();
    assert_eq!(args.int(), Ok(8));
    assert_eq!(args.id(), Ok(param::FORMAT));
    assert_eq!(args.int(), Ok(1));
    assert_eq!(args.int(), Ok(3));
    assert_eq!(args.pod(), Ok(Pod::None));

    // The port goes away.
    daemon.remove_id(3);
    daemon.wait(&event_loop, "remove_id", |_| {
        input_events.borrow().len() == 4
    });
    assert_eq!(input_events.borrow()[3], PortEvent::Removed);
}

#[test]
fn a_client_has_info_and_permissions() {
    let (event_loop, _core, mut daemon, registry) = registry_with(&[Announce {
        id: 40,
        type_name: interface::CLIENT,
        version: 2,
        props: &[("application.name", "tool")],
    }]);
    let client: Client = registry.bind_client(40).expect("bind the client");
    assert_eq!(client.id(), 40);
    daemon.wait(&event_loop, "the bind", |d| d.bound.contains_key(&40));
    // Version 2 is announced, the client speaks 3.
    assert_eq!(
        (daemon.binds[0].type_name.as_str(), daemon.binds[0].version),
        (interface::CLIENT, 2)
    );
    let proxy = daemon.bound[&40];
    let (events, callback) = recorder();
    let _subscription = client.subscribe(callback);

    // client.info: (id, change_mask, props).
    let info = |mask: i64, props: &[(&str, &str)]| {
        structure(|b| {
            b.int(40);
            b.long(mask);
            fake_daemon::dict(b, props);
        })
    };
    daemon.event(
        proxy,
        0,
        info(
            0x1,
            &[
                ("application.name", "tool"),
                ("pipewire.access", "unrestricted"),
            ],
        ),
    );
    daemon.wait(&event_loop, "the info", |_| client.info().is_some());
    let first = client.info().unwrap();
    assert_eq!(first.id, 40);
    assert_eq!(first.props.get("application.name"), Some("tool"));
    assert_eq!(first.props.get("pipewire.access"), Some("unrestricted"));
    // An info whose mask has no props bit changes nothing.
    daemon.event(proxy, 0, info(0x0, &[("application.name", "other")]));
    daemon.wait(&event_loop, "the second info", |_| {
        events.borrow().len() == 2
    });
    assert_eq!(
        client.info().unwrap().props.get("application.name"),
        Some("tool")
    );

    // client.permissions: (index, struct (n, (id, permissions)*)); the
    // permission bits are PW_PERM_R = 0o400, W = 0o200, X = 0o100,
    // M = 0o010.
    let permissions = |index: i32, entries: &[(i32, i32)]| {
        structure(|b| {
            b.int(index);
            let list = b.push_struct();
            b.int(entries.len() as i32);
            for (id, bits) in entries {
                b.int(*id);
                b.int(*bits);
            }
            b.pop(list);
        })
    };
    daemon.event(proxy, 1, permissions(2, &[(0, 0o700), (5, 0o710), (9, 0)]));
    daemon.wait(&event_loop, "the permissions", |_| {
        events.borrow().len() == 3
    });
    assert_eq!(
        events.borrow()[2],
        ClientEvent::Permissions {
            index: 2,
            permissions: vec![(0, 0o700), (5, 0o710), (9, 0)],
        }
    );
    // An empty list is an event too.
    daemon.event(proxy, 1, permissions(0, &[]));
    daemon.wait(&event_loop, "the empty permissions", |_| {
        events.borrow().len() == 4
    });
    assert_eq!(
        events.borrow()[3],
        ClientEvent::Permissions {
            index: 0,
            permissions: Vec::new(),
        }
    );
    daemon.remove_id(proxy);
    daemon.wait(&event_loop, "remove_id", |_| events.borrow().len() == 5);
    assert_eq!(events.borrow()[4], ClientEvent::Removed);
}

#[test]
fn malformed_device_port_and_client_events_are_dropped() {
    let (event_loop, core, mut daemon, registry) = registry_with(&[
        Announce {
            id: 20,
            type_name: interface::DEVICE,
            version: 3,
            props: &[],
        },
        Announce {
            id: 30,
            type_name: interface::PORT,
            version: 3,
            props: &[],
        },
        Announce {
            id: 40,
            type_name: interface::CLIENT,
            version: 3,
            props: &[],
        },
    ]);
    let device = registry.bind_device(20).unwrap();
    let port = registry.bind_port(30).unwrap();
    let client = registry.bind_client(40).unwrap();
    daemon.wait(&event_loop, "the binds", |d| d.binds.len() == 3);
    let (devices, callback) = recorder();
    let _device_subscription = device.subscribe(callback);
    let (ports, callback) = recorder();
    let _port_subscription = port.subscribe(callback);
    let (clients, callback) = recorder();
    let _client_subscription = client.subscribe(callback);

    // Truncated infos, a negative number of permissions, a param event
    // without its POD, unknown opcodes: all skipped, none delivered.
    daemon.event(3, 0, structure(|b| b.int(20)));
    daemon.event(4, 0, structure(|b| b.int(30)));
    daemon.event(5, 0, structure(|b| b.int(40)));
    daemon.event(
        5,
        1,
        structure(|b| {
            b.int(0);
            let list = b.push_struct();
            b.int(-1);
            b.pop(list);
        }),
    );
    daemon.event(3, 1, structure(|b| b.int(1)));
    daemon.event(4, 1, structure(|b| b.int(1)));
    daemon.event(3, 9, structure(|b| b.int(1)));
    daemon.event(5, 9, structure(|b| b.int(1)));
    // The connection and the proxies are still fine: a good event of each
    // proxy arrives after the bad ones, and is the first delivered.
    daemon.event(
        3,
        0,
        structure(|b| {
            b.int(20);
            b.long(0x1);
            fake_daemon::dict(b, &[("device.name", "ok")]);
            params(b, &[]);
        }),
    );
    daemon.event(
        4,
        0,
        structure(|b| {
            b.int(30);
            b.int(1);
            b.long(0x1);
            fake_daemon::dict(b, &[("port.name", "ok")]);
            params(b, &[]);
        }),
    );
    daemon.event(
        5,
        0,
        structure(|b| {
            b.int(40);
            b.long(0x1);
            fake_daemon::dict(b, &[("application.name", "ok")]);
        }),
    );
    daemon.wait(&event_loop, "the good events", |_| {
        !devices.borrow().is_empty() && !ports.borrow().is_empty() && !clients.borrow().is_empty()
    });
    assert_eq!(*devices.borrow(), [DeviceEvent::Info(0x1)]);
    assert_eq!(*ports.borrow(), [PortEvent::Info(0x1)]);
    assert_eq!(*clients.borrow(), [ClientEvent::Info(0x1)]);
    assert!(core.is_connected());
}
