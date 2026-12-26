//! HyperTK, no upstream counterpart: unit tests of the audio model's pure
//! parts. Expectations: the module docs' rules, `props.h` and `route.h`
//! keys (PipeWire 1.6.12), Quickshell's documented `PwNodeType` flags and
//! `wpctl`'s JSON values.

use super::*;

fn props(pairs: &[(&str, &str)]) -> Properties {
    Properties::from_pairs(pairs.iter().copied())
}

fn property(key: u32, value: Pod) -> PodProperty {
    PodProperty {
        key,
        flags: 0,
        value,
    }
}

fn float_array(values: &[f32]) -> Pod {
    Pod::Array(PodArray {
        child_type: types::FLOAT,
        child_size: 4,
        items: values.iter().map(|value| Pod::Float(*value)).collect(),
    })
}

fn id_array(values: &[u32]) -> Pod {
    Pod::Array(PodArray {
        child_type: types::ID,
        child_size: 4,
        items: values.iter().map(|value| Pod::Id(*value)).collect(),
    })
}

fn props_object(properties: Vec<PodProperty>) -> PodObject {
    PodObject {
        object_type: types::OBJECT_PROPS,
        object_id: param::PROPS,
        properties,
    }
}

/// A `Route` param as a device sends it (`route.h` keys).
fn route_pod(index: i32, direction: u32, device: i32, props: Option<PodObject>) -> Pod {
    let mut properties = vec![
        property(route::INDEX, Pod::Int(index)),
        property(route::DIRECTION, Pod::Id(direction)),
        property(route::DEVICE, Pod::Int(device)),
        property(route::NAME, Pod::String("analog-output-speaker".into())),
        property(route::PRIORITY, Pod::Int(100)),
    ];
    if let Some(props) = props {
        properties.push(property(route::PROPS, Pod::Object(props)));
    }
    properties.push(property(route::SAVE, Pod::Bool(false)));
    Pod::Object(PodObject {
        object_type: types::OBJECT_PARAM_ROUTE,
        object_id: param::ROUTE,
        properties,
    })
}

fn route(index: i32, direction: Direction, device: i32) -> RouteInfo {
    RouteInfo {
        index,
        device,
        direction,
        props: None,
    }
}

#[test]
fn kinds_from_media_class() {
    let cases = [
        ("Audio/Sink", Some(NodeKind::AudioSink)),
        ("Audio/Source", Some(NodeKind::AudioSource)),
        ("Audio/Source/Virtual", Some(NodeKind::AudioSource)),
        ("Audio/Duplex", Some(NodeKind::AudioDuplex)),
        ("Stream/Output/Audio", Some(NodeKind::AudioOutputStream)),
        ("Stream/Input/Audio", Some(NodeKind::AudioInputStream)),
        ("Video/Source", None),
        ("Midi/Bridge", None),
        ("Audio/SinkX", None),
        ("Stream/Output/Video", None),
        ("", None),
    ];
    for (class, expected) in cases {
        assert_eq!(NodeKind::from_media_class(class), expected, "{class}");
    }
}

#[test]
fn sink_and_stream_flags_follow_quickshell() {
    // PwNodeType: AudioSink = Audio|Sink, AudioSource = Audio|Source,
    // AudioDuplex = Audio|Sink|Source, AudioOutStream = Audio|Sink|Stream,
    // AudioInStream = Audio|Source|Stream.
    let expected = [
        (NodeKind::AudioSink, true, false),
        (NodeKind::AudioSource, false, false),
        (NodeKind::AudioDuplex, true, false),
        (NodeKind::AudioOutputStream, true, true),
        (NodeKind::AudioInputStream, false, true),
    ];
    for (kind, sink, stream) in expected {
        assert_eq!(kind.is_sink(), sink, "{kind:?}");
        assert_eq!(kind.is_stream(), stream, "{kind:?}");
    }
}

#[test]
fn props_param_shapes() {
    assert_eq!(
        props_param(Some(&[0.125, 0.125]), None),
        Pod::Object(PodObject {
            object_type: 0x40002,
            object_id: 2,
            properties: vec![PodProperty {
                key: 0x10008,
                flags: 0,
                value: Pod::Array(PodArray {
                    child_type: 6,
                    child_size: 4,
                    items: vec![Pod::Float(0.125), Pod::Float(0.125)],
                }),
            }],
        })
    );
    assert_eq!(
        props_param(None, Some(true)),
        Pod::Object(PodObject {
            object_type: 0x40002,
            object_id: 2,
            properties: vec![PodProperty {
                key: 0x10004,
                flags: 0,
                value: Pod::Bool(true),
            }],
        })
    );
    assert_eq!(
        props_param(Some(&[0.5]), Some(false)),
        Pod::Object(props_object(vec![
            property(prop::CHANNEL_VOLUMES, float_array(&[0.5])),
            property(prop::MUTE, Pod::Bool(false)),
        ]))
    );
    assert_eq!(props_param(None, None), Pod::Object(props_object(vec![])));
}

#[test]
fn route_param_shape() {
    let inner = props_param(Some(&[0.125, 0.125]), None);
    let pod = route_param(1, 4, inner.clone());
    let Pod::Object(object) = pod else {
        panic!("not an object");
    };
    assert_eq!(object.object_type, 0x40009);
    assert_eq!(object.object_id, 13);
    let keys: Vec<u32> = object.properties.iter().map(|p| p.key).collect();
    assert_eq!(keys, vec![1, 3, 10, 13]);
    assert!(object.properties.iter().all(|p| p.flags == 0));
    assert_eq!(object.properties[0].value, Pod::Int(1));
    assert_eq!(object.properties[1].value, Pod::Int(4));
    assert_eq!(object.properties[2].value, inner);
    assert_eq!(object.properties[3].value, Pod::Bool(true));
}

#[test]
fn route_info_from_pod() {
    let route_props = props_object(vec![
        property(prop::CHANNEL_VOLUMES, float_array(&[0.125, 0.125])),
        property(prop::MUTE, Pod::Bool(false)),
    ]);
    let info = RouteInfo::from_pod(&route_pod(2, 1, 4, Some(route_props.clone()))).unwrap();
    assert_eq!(
        info,
        RouteInfo {
            index: 2,
            device: 4,
            direction: Direction::Output,
            props: Some(route_props),
        }
    );
    let capture = RouteInfo::from_pod(&route_pod(0, 0, 3, None)).unwrap();
    assert_eq!(capture.direction, Direction::Input);
    assert_eq!(capture.props, None);

    // Missing index, device or direction; not a Route object.
    for missing in [route::INDEX, route::DEVICE, route::DIRECTION] {
        let Pod::Object(mut object) = route_pod(0, 1, 4, None) else {
            unreachable!()
        };
        object.properties.retain(|p| p.key != missing);
        assert_eq!(RouteInfo::from_pod(&Pod::Object(object)), None, "{missing}");
    }
    assert_eq!(RouteInfo::from_pod(&Pod::Int(3)), None);
    assert_eq!(
        RouteInfo::from_pod(&Pod::Object(props_object(vec![
            property(route::INDEX, Pod::Int(0)),
            property(route::DIRECTION, Pod::Id(1)),
            property(route::DEVICE, Pod::Int(4)),
        ]))),
        None
    );
}

#[test]
fn volume_control_rule() {
    let sink = props(&[("device.id", "42"), ("card.profile.device", "4")]);
    let output = [route(1, Direction::Output, 4)];
    assert_eq!(
        volume_control(&sink, NodeKind::AudioSink, Some(42), &output),
        VolumeControl::Route {
            device: 42,
            route_index: 1,
            route_device: 4,
        }
    );
    // No card.profile.device.
    let no_profile = props(&[("device.id", "42")]);
    assert_eq!(
        volume_control(&no_profile, NodeKind::AudioSink, Some(42), &output),
        VolumeControl::Node
    );
    // No route with that device.
    assert_eq!(
        volume_control(
            &sink,
            NodeKind::AudioSink,
            Some(42),
            &[route(1, Direction::Output, 5)]
        ),
        VolumeControl::Node
    );
    // Only an Input route for a sink.
    assert_eq!(
        volume_control(
            &sink,
            NodeKind::AudioSink,
            Some(42),
            &[route(0, Direction::Input, 4)]
        ),
        VolumeControl::Node
    );
    // The Input route serves a source; duplex takes either.
    assert_eq!(
        volume_control(
            &sink,
            NodeKind::AudioSource,
            Some(42),
            &[route(0, Direction::Input, 4)]
        ),
        VolumeControl::Route {
            device: 42,
            route_index: 0,
            route_device: 4,
        }
    );
    assert_eq!(
        volume_control(
            &sink,
            NodeKind::AudioDuplex,
            Some(42),
            &[route(0, Direction::Input, 4)]
        ),
        VolumeControl::Route {
            device: 42,
            route_index: 0,
            route_device: 4,
        }
    );
    // device.id that is not the given device, or no device.
    assert_eq!(
        volume_control(&sink, NodeKind::AudioSink, Some(41), &output),
        VolumeControl::Node
    );
    assert_eq!(
        volume_control(&sink, NodeKind::AudioSink, None, &output),
        VolumeControl::Node
    );
    // No routes at all.
    assert_eq!(
        volume_control(&sink, NodeKind::AudioSink, Some(42), &[]),
        VolumeControl::Node
    );
}

#[test]
fn volume_from_props_reads_cubic_values() {
    let object = props_object(vec![
        property(prop::CHANNEL_VOLUMES, float_array(&[0.125, 1.0])),
        property(prop::MUTE, Pod::Bool(true)),
    ]);
    let volume = volume_from_props(&object, VolumeControl::Node).unwrap();
    assert_eq!(volume.channel_volumes, vec![0.5, 1.0]);
    assert_eq!(volume.volume(), 0.75);
    assert!(volume.muted);
    assert_eq!(
        volume.channels,
        vec![AudioChannel::FrontLeft, AudioChannel::FrontRight]
    );
    assert_eq!(volume.volume_step, None);
    assert_eq!(volume.control, VolumeControl::Node);
}

#[test]
fn volume_from_props_channel_map_step_and_control() {
    let control = VolumeControl::Route {
        device: 7,
        route_index: 2,
        route_device: 1,
    };
    let object = props_object(vec![
        property(prop::VOLUME, Pod::Float(1.0)),
        property(prop::MUTE, Pod::Bool(false)),
        property(prop::CHANNEL_VOLUMES, float_array(&[1.0, 0.0, 0.125])),
        property(prop::VOLUME_STEP, Pod::Float(0.01)),
        property(prop::CHANNEL_MAP, id_array(&[5, 3, 4])),
    ]);
    let volume = volume_from_props(&object, control).unwrap();
    assert_eq!(volume.channel_volumes, vec![1.0, 0.0, 0.5]);
    assert_eq!(
        volume.channels,
        vec![
            AudioChannel::FrontCenter,
            AudioChannel::FrontLeft,
            AudioChannel::FrontRight
        ]
    );
    assert!(!volume.muted);
    assert_eq!(volume.volume_step, Some(0.01));
    assert_eq!(volume.control, control);

    // A channel map of another length falls back to the default map.
    let mismatched = props_object(vec![
        property(prop::CHANNEL_VOLUMES, float_array(&[1.0])),
        property(prop::CHANNEL_MAP, id_array(&[3, 4])),
    ]);
    let volume = volume_from_props(&mismatched, VolumeControl::Node).unwrap();
    assert_eq!(volume.channels, vec![AudioChannel::Mono]);
    assert!(!volume.muted);

    // No channelVolumes: no volume.
    let only_mute = props_object(vec![property(prop::MUTE, Pod::Bool(true))]);
    assert_eq!(volume_from_props(&only_mute, VolumeControl::Node), None);
}

#[test]
fn default_metadata_values() {
    assert_eq!(default_name("{\"name\": \"x\"}"), Some("x".to_owned()));
    assert_eq!(
        default_name("{ \"name\": \"alsa_output.pci-0000_00_1f.3.analog-stereo\" }"),
        Some("alsa_output.pci-0000_00_1f.3.analog-stereo".to_owned())
    );
    assert_eq!(default_name("not json"), None);
    assert_eq!(default_name("{\"name\": 3}"), None);
    assert_eq!(default_name("\"x\""), None);
    assert_eq!(default_name(""), None);
    assert_eq!(default_value("a\"b"), "{\"name\":\"a\\\"b\"}");
    assert_eq!(default_value("test-sink"), "{\"name\":\"test-sink\"}");
    assert_eq!(
        default_name(&default_value("a\"b\\c")),
        Some("a\"b\\c".to_owned())
    );
}

#[test]
fn default_slots_and_names() {
    let mut defaults = DefaultNodes::default();
    *defaults.slot("default.audio.sink").unwrap() = Some("a".into());
    *defaults.slot("default.configured.audio.source").unwrap() = Some("b".into());
    assert!(defaults.slot("default.video.source").is_none());
    assert_eq!(defaults.audio_sink.as_deref(), Some("a"));
    assert_eq!(defaults.configured_audio_source.as_deref(), Some("b"));
    assert!(defaults.names("a"));
    assert!(defaults.names("b"));
    assert!(!defaults.names("c"));
}

#[test]
fn monitor_detection() {
    let mut node = placeholder_snapshot(1, NodeKind::AudioInputStream);
    assert!(!node.is_monitor());
    node.properties = props(&[("stream.monitor", "true")]);
    assert!(node.is_monitor());
    node.properties = Properties::new();
    node.name = "alsa_output.x.monitor".into();
    assert!(node.is_monitor());
}

#[test]
fn choice_none_values_are_unwrapped() {
    let object = props_object(vec![property(
        prop::MUTE,
        Pod::Choice(crate::pod::PodChoice {
            choice_type: crate::spa::choice::NONE,
            flags: 0,
            child_type: types::BOOL,
            child_size: 4,
            items: vec![Pod::Bool(true)],
        }),
    )]);
    assert_eq!(object_value(&object, prop::MUTE), Some(&Pod::Bool(true)));
}
