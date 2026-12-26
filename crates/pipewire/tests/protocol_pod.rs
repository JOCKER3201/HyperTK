//! HyperTK, no upstream counterpart: tests of the SPA POD layer. Expected
//! bytes follow the layout of PipeWire 1.6.12's `spa/include/spa/pod/pod.h`
//! and `builder.h` with the type values of `spa/utils/type.h` (written out
//! by hand below, little endian: the test machine's byte order); the
//! builder offsets are those of PipeWire's own `test/test-spa-pod.c`
//! (`pod_build`).

#![cfg(target_endian = "little")]

use hypertk_pipewire::pod::MAX_DEPTH;
use hypertk_pipewire::spa::{choice, param, prop, types};
use hypertk_pipewire::{
    Pod, PodArray, PodBuilder, PodChoice, PodControl, PodError, PodObject, PodParser, PodProperty,
    PodSequence,
};

/// `bytes`, parsed back, is `pod`, and `pod` encodes to `bytes`.
fn check(pod: Pod, bytes: &[u8]) {
    assert_eq!(pod.to_bytes(), bytes, "encoding of {pod:?}");
    assert_eq!(Pod::parse(bytes), Ok((pod, bytes.len())));
}

#[test]
fn scalars_have_the_upstream_layout() {
    check(Pod::None, &[0, 0, 0, 0, 1, 0, 0, 0]);
    check(
        Pod::Bool(true),
        &[4, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0],
    );
    check(
        Pod::Id(3),
        &[4, 0, 0, 0, 3, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0],
    );
    check(
        Pod::Int(5),
        &[4, 0, 0, 0, 4, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0],
    );
    check(
        Pod::Long(-1),
        &[
            8, 0, 0, 0, 5, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        ],
    );
    check(
        Pod::Float(0.125),
        &[4, 0, 0, 0, 6, 0, 0, 0, 0x00, 0x00, 0x00, 0x3e, 0, 0, 0, 0],
    );
    check(
        Pod::Double(1.5),
        &[8, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xf8, 0x3f],
    );
    check(
        Pod::String("ab".into()),
        &[3, 0, 0, 0, 8, 0, 0, 0, 0x61, 0x62, 0, 0, 0, 0, 0, 0],
    );
    check(
        Pod::Bytes(vec![1, 2, 3]),
        &[3, 0, 0, 0, 9, 0, 0, 0, 1, 2, 3, 0, 0, 0, 0, 0],
    );
    check(
        Pod::Rectangle {
            width: 320,
            height: 240,
        },
        &[8, 0, 0, 0, 10, 0, 0, 0, 0x40, 0x01, 0, 0, 0xf0, 0, 0, 0],
    );
    check(
        Pod::Fraction { num: 25, denom: 1 },
        &[8, 0, 0, 0, 11, 0, 0, 0, 25, 0, 0, 0, 1, 0, 0, 0],
    );
    check(
        Pod::Fd(4),
        &[8, 0, 0, 0, 18, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0],
    );
    check(
        Pod::Pointer {
            pointer_type: types::OBJECT,
            value: 0x1234,
        },
        &[
            16, 0, 0, 0, 17, 0, 0, 0, 15, 0, 0, 0, 0, 0, 0, 0, 0x34, 0x12, 0, 0, 0, 0, 0, 0,
        ],
    );
}

#[test]
fn float_array_is_packed_without_padding() {
    check(
        Pod::float_array(&[0.5, 0.25]),
        &[
            16, 0, 0, 0, 13, 0, 0, 0, // header: size 16, Array
            4, 0, 0, 0, 6, 0, 0, 0, // child: size 4, Float
            0x00, 0x00, 0x00, 0x3f, // 0.5
            0x00, 0x00, 0x80, 0x3e, // 0.25
        ],
    );
    // Three ids: 8 + 12 bytes of body, padded to 32.
    check(
        Pod::id_array(&[3, 4, 5]),
        &[
            20, 0, 0, 0, 13, 0, 0, 0, 4, 0, 0, 0, 3, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0, 5, 0, 0, 0,
            0, 0, 0, 0,
        ],
    );
}

#[test]
fn struct_of_int_and_string() {
    check(
        Pod::Struct(vec![Pod::Int(1), Pod::String("x".into())]),
        &[
            32, 0, 0, 0, 14, 0, 0, 0, // Struct, 32 bytes
            4, 0, 0, 0, 4, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, // Int 1
            2, 0, 0, 0, 8, 0, 0, 0, b'x', 0, 0, 0, 0, 0, 0, 0, // "x"
        ],
    );
}

/// `Props { channelVolumes: [0.125, 0.125], mute: false }`.
fn props_object() -> Pod {
    Pod::Object(PodObject {
        object_type: types::OBJECT_PROPS,
        object_id: param::PROPS,
        properties: vec![
            PodProperty {
                key: prop::CHANNEL_VOLUMES,
                flags: 0,
                value: Pod::float_array(&[0.125, 0.125]),
            },
            PodProperty {
                key: prop::MUTE,
                flags: 0,
                value: Pod::Bool(false),
            },
        ],
    })
}

const PROPS_BYTES: [u8; 72] = [
    64, 0, 0, 0, 15, 0, 0, 0, // Object, 64 bytes
    0x02, 0x00, 0x04, 0x00, 2, 0, 0, 0, // SPA_TYPE_OBJECT_Props, SPA_PARAM_Props
    0x08, 0x00, 0x01, 0x00, 0, 0, 0, 0, // channelVolumes, flags 0
    16, 0, 0, 0, 13, 0, 0, 0, 4, 0, 0, 0, 6, 0, 0, 0, // Array of Float
    0x00, 0x00, 0x00, 0x3e, 0x00, 0x00, 0x00, 0x3e, // 0.125, 0.125
    0x04, 0x00, 0x01, 0x00, 0, 0, 0, 0, // mute, flags 0
    4, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // Bool false
];

#[test]
fn props_object_bytes() {
    check(props_object(), &PROPS_BYTES);
}

#[test]
fn builder_frames_give_the_tree_bytes() {
    let mut builder = PodBuilder::new();
    let object = builder.push_object(types::OBJECT_PROPS, param::PROPS);
    builder.prop(prop::CHANNEL_VOLUMES, 0);
    let array = builder.push_array();
    builder.float(0.125);
    builder.float(0.125);
    builder.pop(array);
    builder.prop(prop::MUTE, 0);
    builder.bool(false);
    builder.pop(object);
    assert_eq!(builder.finish(), PROPS_BYTES);

    let mut builder = PodBuilder::new();
    let frame = builder.push_struct();
    builder.int(1);
    builder.string(Some("x"));
    builder.string(None);
    builder.pop(frame);
    assert_eq!(
        builder.finish(),
        Pod::Struct(vec![Pod::Int(1), Pod::String("x".into()), Pod::None]).to_bytes()
    );
}

#[test]
fn choice_range_of_int() {
    let pod = Pod::Choice(PodChoice {
        choice_type: choice::RANGE,
        flags: 0,
        child_type: types::INT,
        child_size: 4,
        items: vec![Pod::Int(5), Pod::Int(0), Pod::Int(10)],
    });
    check(
        pod.clone(),
        &[
            28, 0, 0, 0, 19, 0, 0, 0, // Choice, 28 bytes
            1, 0, 0, 0, 0, 0, 0, 0, // Range, flags 0
            4, 0, 0, 0, 4, 0, 0, 0, // child: size 4, Int
            5, 0, 0, 0, 0, 0, 0, 0, 10, 0, 0, 0, // 5, 0, 10
            0, 0, 0, 0, // padding
        ],
    );
    let mut builder = PodBuilder::new();
    let frame = builder.push_choice(choice::RANGE, 0);
    builder.int(5);
    builder.int(0);
    builder.int(10);
    builder.pop(frame);
    assert_eq!(builder.finish(), pod.to_bytes());
    assert_eq!(pod.as_i32(), Some(5));
}

#[test]
fn sequence_of_controls() {
    let pod = Pod::Sequence(PodSequence {
        unit: 0,
        controls: vec![PodControl {
            offset: 12,
            control_type: 1,
            value: Pod::Int(7),
        }],
    });
    check(
        pod.clone(),
        &[
            32, 0, 0, 0, 16, 0, 0, 0, // Sequence, 32 bytes
            0, 0, 0, 0, 0, 0, 0, 0, // unit 0, pad
            12, 0, 0, 0, 1, 0, 0, 0, // offset 12, type 1
            4, 0, 0, 0, 4, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0, // Int 7
        ],
    );
    let mut builder = PodBuilder::new();
    let frame = builder.push_sequence(0);
    builder.control(12, 1);
    builder.int(7);
    builder.pop(frame);
    assert_eq!(builder.finish(), pod.to_bytes());
}

#[test]
fn builder_offsets_follow_upstream_pod_build() {
    // test-spa-pod.c, pod_build: the offset after each call.
    let mut b = PodBuilder::new();
    let at = |b: &PodBuilder| b.bytes().len();
    b.none();
    assert_eq!(at(&b), 8);
    b.bool(true);
    assert_eq!(at(&b), 24);
    b.id(types::OBJECT);
    assert_eq!(at(&b), 40);
    b.int(21);
    assert_eq!(at(&b), 56);
    b.float(0.8);
    assert_eq!(at(&b), 72);
    b.double(-1.56);
    assert_eq!(at(&b), 88);
    b.string(Some("test"));
    assert_eq!(at(&b), 104);
    b.bytes_pod(b"PipeWire");
    assert_eq!(at(&b), 120);
    b.pod(&Pod::Pointer {
        pointer_type: types::OBJECT,
        value: 1,
    });
    assert_eq!(at(&b), 144);
    b.fd(4);
    assert_eq!(at(&b), 160);
    b.rectangle(320, 240);
    assert_eq!(at(&b), 176);
    b.fraction(25, 1);
    assert_eq!(at(&b), 192);
    let frame = b.push_array();
    assert_eq!(at(&b), 200);
    b.int(1);
    assert_eq!(at(&b), 212);
    b.int(2);
    assert_eq!(at(&b), 216);
    b.int(3);
    b.pop(frame);
    assert_eq!(at(&b), 224);
    b.pod(&Pod::Array(PodArray {
        child_type: types::LONG,
        child_size: 8,
        items: [5i64, 7, 11, 13, 17]
            .iter()
            .map(|v| Pod::Long(*v))
            .collect(),
    }));
    assert_eq!(at(&b), 280);
    let frame = b.push_choice(choice::ENUM, 0);
    assert_eq!(at(&b), 296);
    b.long(1);
    assert_eq!(at(&b), 312);
    b.long(2);
    assert_eq!(at(&b), 320);
    b.long(3);
    b.pop(frame);
    assert_eq!(at(&b), 328);
    let frame = b.push_struct();
    assert_eq!(at(&b), 336);
    b.int(21);
    assert_eq!(at(&b), 352);
    b.float(0.8);
    assert_eq!(at(&b), 368);
    b.double(-1.56);
    b.pop(frame);
    assert_eq!(at(&b), 384);
    let frame = b.push_object(types::OBJECT_PROPS, 0);
    assert_eq!(at(&b), 400);
    b.prop(1, 0);
    assert_eq!(at(&b), 408);
    b.int(21);
    assert_eq!(at(&b), 424);
    b.prop(2, 0);
    assert_eq!(at(&b), 432);
    b.long(42);
    assert_eq!(at(&b), 448);
    b.prop(3, 0);
    assert_eq!(at(&b), 456);
    b.string(Some("test123"));
    b.pop(frame);
    assert_eq!(at(&b), 472);
    let frame = b.push_sequence(0);
    assert_eq!(at(&b), 488);
    b.control(0, 0);
    assert_eq!(at(&b), 496);
    b.float(0.667);
    assert_eq!(at(&b), 512);
    b.control(12, 0);
    assert_eq!(at(&b), 520);
    b.double(1.22);
    b.pop(frame);
    assert_eq!(at(&b), 536);

    // The stream parses back value by value, as the upstream test walks it.
    let bytes = b.finish();
    let mut parser = PodParser::new(&bytes);
    assert_eq!(parser.pod(), Ok(Pod::None));
    assert_eq!(parser.bool(), Ok(true));
    assert_eq!(parser.id(), Ok(types::OBJECT));
    assert_eq!(parser.int(), Ok(21));
    assert_eq!(parser.float(), Ok(0.8));
    assert_eq!(parser.double(), Ok(-1.56));
    assert_eq!(parser.string(), Ok(Some("test".to_string())));
    assert_eq!(parser.bytes(), Ok(b"PipeWire".to_vec()));
    assert_eq!(
        parser.pod(),
        Ok(Pod::Pointer {
            pointer_type: types::OBJECT,
            value: 1
        })
    );
    assert_eq!(parser.fd(), Ok(4));
    assert_eq!(
        parser.pod(),
        Ok(Pod::Rectangle {
            width: 320,
            height: 240
        })
    );
    assert_eq!(parser.pod(), Ok(Pod::Fraction { num: 25, denom: 1 }));
    let array = parser.pod().unwrap();
    assert_eq!(
        array,
        Pod::Array(PodArray {
            child_type: types::INT,
            child_size: 4,
            items: vec![Pod::Int(1), Pod::Int(2), Pod::Int(3)],
        })
    );
    assert_eq!(array.as_id_array(), Some(vec![1, 2, 3]));
    assert!(matches!(parser.pod(), Ok(Pod::Array(a)) if a.items.len() == 5));
    assert!(
        matches!(parser.pod(), Ok(Pod::Choice(c)) if c.items == vec![Pod::Long(1), Pod::Long(2), Pod::Long(3)])
    );
    let mut fields = parser.push_struct().unwrap();
    assert_eq!(fields.int(), Ok(21));
    assert_eq!(fields.float(), Ok(0.8));
    assert_eq!(fields.double(), Ok(-1.56));
    assert!(fields.at_end());
    let object = parser.pod().unwrap();
    let object = object.as_object().unwrap();
    assert_eq!(object.get(1), Some(&Pod::Int(21)));
    assert_eq!(object.get(2), Some(&Pod::Long(42)));
    assert_eq!(object.get(3), Some(&Pod::String("test123".into())));
    assert!(
        matches!(parser.pod(), Ok(Pod::Sequence(s)) if s.controls.len() == 2 && s.controls[1].offset == 12)
    );
    assert!(parser.at_end());
}

#[test]
fn empty_array_gets_a_none_child() {
    let mut builder = PodBuilder::new();
    let frame = builder.push_array();
    builder.pop(frame);
    let bytes = builder.finish();
    assert_eq!(bytes, [8, 0, 0, 0, 13, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]);
    let (pod, used) = Pod::parse(&bytes).unwrap();
    assert_eq!(used, 16);
    assert_eq!(
        pod,
        Pod::Array(PodArray {
            child_type: types::NONE,
            child_size: 0,
            items: Vec::new(),
        })
    );
    // An empty array of floats keeps its child header.
    check(
        Pod::float_array(&[]),
        &[8, 0, 0, 0, 13, 0, 0, 0, 4, 0, 0, 0, 6, 0, 0, 0],
    );
}

#[test]
fn every_value_round_trips() {
    let values = vec![
        Pod::None,
        Pod::Bool(false),
        Pod::Id(u32::MAX),
        Pod::Int(i32::MIN),
        Pod::Long(i64::MAX),
        Pod::Float(-0.5),
        Pod::Double(f64::MIN_POSITIVE),
        Pod::String(String::new()),
        Pod::String("PipeWire ünïcode".into()),
        Pod::Bytes(Vec::new()),
        Pod::Bytes((0..=255).collect()),
        Pod::Rectangle {
            width: 1,
            height: 2,
        },
        Pod::Fraction {
            num: 1,
            denom: 48000,
        },
        Pod::Bitmap(vec![1, 2, 3, 4, 5]),
        Pod::float_array(&[1.0, 0.5, 0.25]),
        Pod::id_array(&[]),
        Pod::Array(PodArray {
            child_type: types::LONG,
            child_size: 8,
            items: vec![Pod::Long(1), Pod::Long(-2)],
        }),
        Pod::Struct(Vec::new()),
        Pod::Struct(vec![
            Pod::Struct(vec![Pod::Int(1)]),
            props_object(),
            Pod::String("nested".into()),
        ]),
        props_object(),
        Pod::Object(PodObject {
            object_type: types::OBJECT_PARAM_ROUTE,
            object_id: param::ROUTE,
            properties: Vec::new(),
        }),
        Pod::Sequence(PodSequence {
            unit: 0,
            controls: Vec::new(),
        }),
        Pod::Pointer {
            pointer_type: 0,
            value: u64::MAX,
        },
        Pod::Fd(-1),
        Pod::Choice(PodChoice {
            choice_type: choice::ENUM,
            flags: 0,
            child_type: types::ID,
            child_size: 4,
            items: vec![Pod::Id(1), Pod::Id(1), Pod::Id(2)],
        }),
        Pod::Choice(PodChoice {
            choice_type: choice::STEP,
            flags: 0,
            child_type: types::FLOAT,
            child_size: 4,
            items: vec![
                Pod::Float(1.0),
                Pod::Float(0.0),
                Pod::Float(10.0),
                Pod::Float(0.5),
            ],
        }),
    ];
    for value in values {
        let bytes = value.to_bytes();
        assert_eq!(bytes.len() % 8, 0, "padding of {value:?}");
        assert_eq!(Pod::parse(&bytes), Ok((value.clone(), bytes.len())));
        let mut builder = PodBuilder::new();
        builder.pod(&value);
        assert_eq!(builder.finish(), bytes);
    }
}

#[test]
fn truncated_input_is_reported() {
    let bytes = Pod::Int(5).to_bytes();
    for cut in 0..12 {
        assert_eq!(
            Pod::parse(&bytes[..cut]),
            Err(PodError::Truncated),
            "{cut} bytes"
        );
    }
    // The body is complete without the padding: accepted.
    assert_eq!(Pod::parse(&bytes[..12]), Ok((Pod::Int(5), 12)));
    let props = props_object().to_bytes();
    for cut in 0..props.len() - 4 {
        assert!(Pod::parse(&props[..cut]).is_err(), "{cut} bytes");
    }
    // An object body that ends inside its second property.
    let mut broken = props.clone();
    broken[0] = 52;
    assert!(Pod::parse(&broken).is_err());
}

#[test]
fn invalid_bodies_are_rejected() {
    // A String without NUL.
    let bytes = [2, 0, 0, 0, 8, 0, 0, 0, b'a', b'b', 0, 0, 0, 0, 0, 0];
    assert!(matches!(Pod::parse(&bytes), Err(PodError::Invalid(_))));
    // A Bool of 2 bytes.
    let bytes = [2, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0];
    assert!(matches!(Pod::parse(&bytes), Err(PodError::Invalid(_))));
    // An Array whose elements have size 0 but bytes follow.
    let bytes = [
        12, 0, 0, 0, 13, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0,
    ];
    assert!(matches!(Pod::parse(&bytes), Err(PodError::Invalid(_))));
    // An Array of Int with 2-byte elements.
    let bytes = [
        12, 0, 0, 0, 13, 0, 0, 0, 2, 0, 0, 0, 4, 0, 0, 0, 1, 0, 2, 0, 0, 0, 0, 0,
    ];
    assert!(matches!(Pod::parse(&bytes), Err(PodError::Invalid(_))));
    // A body of 1 MiB (SPA_POD_MAX_SIZE).
    let mut bytes = vec![0u8; 16];
    bytes[0..4].copy_from_slice(&(1u32 << 20).to_le_bytes());
    bytes[4] = 9;
    assert!(matches!(Pod::parse(&bytes), Err(PodError::Invalid(_))));
    // An unknown type.
    let bytes = [0, 0, 0, 0, 0x99, 0, 0, 0];
    assert!(matches!(Pod::parse(&bytes), Err(PodError::Invalid(_))));
}

/// `depth` structs, each holding the next, the innermost holding an Int.
fn nested(depth: usize) -> Pod {
    let mut pod = Pod::Int(1);
    for _ in 0..depth {
        pod = Pod::Struct(vec![pod]);
    }
    pod
}

#[test]
fn nesting_is_bounded() {
    assert_eq!(MAX_DEPTH, 64);
    let bytes = nested(64).to_bytes();
    assert_eq!(Pod::parse(&bytes), Ok((nested(64), bytes.len())));
    let bytes = nested(65).to_bytes();
    assert_eq!(Pod::parse(&bytes), Err(PodError::TooDeep));
    let mut parser = PodParser::new(&bytes);
    let mut result = Ok(());
    for _ in 0..65 {
        match parser.push_struct() {
            Ok(inner) => parser = inner,
            Err(error) => {
                result = Err(error);
                break;
            }
        }
    }
    assert_eq!(result, Err(PodError::TooDeep));
}

#[test]
fn parser_checks_types_and_does_not_consume_on_error() {
    let bytes = Pod::Struct(vec![Pod::String("x".into()), Pod::Int(3), Pod::None]).to_bytes();
    let mut outer = PodParser::new(&bytes);
    assert_eq!(outer.peek_type(), Some(types::STRUCT));
    assert_eq!(
        outer.int(),
        Err(PodError::UnexpectedType {
            expected: types::INT,
            found: types::STRUCT
        })
    );
    let mut fields = outer.push_struct().unwrap();
    assert!(outer.at_end());
    assert_eq!(
        fields.int(),
        Err(PodError::UnexpectedType {
            expected: types::INT,
            found: types::STRING
        })
    );
    assert_eq!(fields.string(), Ok(Some("x".into())));
    assert_eq!(fields.int(), Ok(3));
    assert_eq!(fields.string(), Ok(None));
    assert!(fields.at_end());
    assert_eq!(fields.peek_type(), None);
    assert_eq!(fields.int(), Err(PodError::Truncated));
}

#[test]
fn accessors() {
    let choice = Pod::Choice(PodChoice {
        choice_type: choice::ENUM,
        flags: 0,
        child_type: types::BOOL,
        child_size: 4,
        items: vec![Pod::Bool(true), Pod::Bool(false)],
    });
    assert_eq!(choice.as_bool(), Some(true));
    assert_eq!(Pod::Id(7).as_i32(), Some(7));
    assert_eq!(Pod::Int(-1).as_id(), None);
    assert_eq!(Pod::Int(9).as_id(), Some(9));
    assert_eq!(Pod::Double(0.5).as_f32(), Some(0.5));
    assert_eq!(Pod::Int(1).as_f32(), None);
    assert_eq!(Pod::float_array(&[0.5]).as_f32_array(), Some(vec![0.5]));
    assert_eq!(Pod::id_array(&[1]).as_f32_array(), None);
    let ints = Pod::Array(PodArray {
        child_type: types::INT,
        child_size: 4,
        items: vec![Pod::Int(3), Pod::Int(4)],
    });
    assert_eq!(ints.as_id_array(), Some(vec![3, 4]));
    assert_eq!(Pod::String("s".into()).as_str(), Some("s"));
    assert_eq!(props_object().type_id(), types::OBJECT);
    assert_eq!(Pod::Fd(0).type_id(), types::FD);
}

/// A small deterministic generator (xorshift64*).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
}

#[test]
fn hostile_input_never_panics() {
    let seeds = [
        props_object().to_bytes(),
        nested(10).to_bytes(),
        Pod::id_array(&[1, 2, 3]).to_bytes(),
        Pod::Sequence(PodSequence {
            unit: 0,
            controls: vec![PodControl {
                offset: 0,
                control_type: 1,
                value: Pod::Int(1),
            }],
        })
        .to_bytes(),
    ];
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for round in 0..20_000 {
        let mut bytes = seeds[round % seeds.len()].clone();
        for _ in 0..(rng.next() % 4 + 1) {
            let at = (rng.next() as usize) % bytes.len();
            bytes[at] = rng.next() as u8;
        }
        if rng.next().is_multiple_of(4) {
            let cut = (rng.next() as usize) % bytes.len();
            bytes.truncate(cut);
        }
        let _ = Pod::parse(&bytes);
        let mut parser = PodParser::new(&bytes);
        if let Ok(mut inner) = parser.push_struct() {
            let _ = inner.pod();
            let _ = inner.string();
        }
    }
    // Random garbage of every small length.
    for len in 0..64 {
        let bytes: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        let _ = Pod::parse(&bytes);
    }
}

#[test]
fn many_tiny_elements_are_bounded() {
    // An array of 1-byte Bitmap elements filling almost 1 MiB.
    let count = (1usize << 20) - 64;
    let mut bytes = Vec::with_capacity(count + 16);
    bytes.extend_from_slice(&((count + 8) as u32).to_le_bytes());
    bytes.extend_from_slice(&types::ARRAY.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&types::BITMAP.to_le_bytes());
    bytes.resize(16 + count, 0);
    assert!(matches!(Pod::parse(&bytes), Err(PodError::Invalid(_))));
}
