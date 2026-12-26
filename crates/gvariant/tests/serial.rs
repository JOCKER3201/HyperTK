// HyperTK, no upstream counterpart.
//
// The serialised form: round trips of every type in both byte orders, byte
// sequences from the GVariant specification's examples, and malformed input.

use hypertk_gvariant::{ByteOrder, Variant, VariantType};

mod common;

use common::*;

#[test]
fn round_trip_every_type_both_orders() {
    for v in samples() {
        let t = v.variant_type();
        assert!(t.is_definite());
        for order in [ByteOrder::Little, ByteOrder::Big] {
            let bytes = v.to_bytes(order);
            if let Some(size) = t.fixed_size() {
                assert_eq!(bytes.len(), size, "{t}");
            }
            assert_eq!(Variant::from_bytes(&t, &bytes, order), v, "{t} {order:?}");
            assert!(Variant::is_normal_form(&t, &bytes, order), "{t} {order:?}");
        }
    }
}

#[test]
fn specification_examples() {
    let cases: Vec<(Variant, &[u8])> = vec![
        (s("hello world"), b"hello world\0"),
        (maybe("s", Some(s("hello world"))), b"hello world\0\0"),
        (
            arr("b", vec![Variant::Boolean(true), Variant::Boolean(false)]),
            &[1, 0],
        ),
        (
            Variant::Tuple(vec![s("foo"), Variant::Int32(-1)]),
            &[0x66, 0x6f, 0x6f, 0x00, 0xff, 0xff, 0xff, 0xff, 0x04],
        ),
        (
            arr(
                "(si)",
                vec![
                    Variant::Tuple(vec![s("hi"), Variant::Int32(-2)]),
                    Variant::Tuple(vec![s("bye"), Variant::Int32(-1)]),
                ],
            ),
            &[
                0x68, 0x69, 0x00, 0x00, 0xfe, 0xff, 0xff, 0xff, 0x03, 0x00, 0x00, 0x00, 0x62, 0x79,
                0x65, 0x00, 0xff, 0xff, 0xff, 0xff, 0x04, 0x09, 0x15,
            ],
        ),
        (
            Variant::string_array(&["i", "can", "has", "strings?"]),
            &[
                0x69, 0x00, 0x63, 0x61, 0x6e, 0x00, 0x68, 0x61, 0x73, 0x00, 0x73, 0x74, 0x72, 0x69,
                0x6e, 0x67, 0x73, 0x3f, 0x00, 0x02, 0x06, 0x0a, 0x13,
            ],
        ),
        (
            entry(s("a key"), Variant::Int32(514)),
            &[
                0x61, 0x20, 0x6b, 0x65, 0x79, 0x00, 0x00, 0x00, 0x02, 0x02, 0x00, 0x00, 0x06,
            ],
        ),
        (var(Variant::Int32(42)), &[0x2a, 0, 0, 0, 0, b'i']),
        (maybe("i", Some(Variant::Int32(5))), &[5, 0, 0, 0]),
        (maybe("i", None), &[]),
        (maybe("as", Some(arr("s", vec![]))), &[0]),
        (Variant::Tuple(vec![]), &[0]),
        (
            arr("()", vec![Variant::Tuple(vec![]), Variant::Tuple(vec![])]),
            &[0, 0],
        ),
        (
            Variant::Tuple(vec![Variant::Byte(1), Variant::Int32(2)]),
            &[1, 0, 0, 0, 2, 0, 0, 0],
        ),
        (
            Variant::Tuple(vec![Variant::Int32(2), Variant::Byte(1)]),
            &[2, 0, 0, 0, 1, 0, 0, 0],
        ),
        (
            arr(
                "ai",
                vec![
                    arr("i", vec![Variant::Int32(1)]),
                    arr("i", vec![Variant::Int32(2), Variant::Int32(3)]),
                ],
            ),
            &[1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 4, 12],
        ),
        (
            Variant::Tuple(vec![s("a"), Variant::Int16(1)]),
            &[0x61, 0, 1, 0, 2],
        ),
        // Variable-size last item: no framing offset for it.
        (
            Variant::Tuple(vec![Variant::Int16(1), s("a")]),
            &[1, 0, 0x61, 0],
        ),
        (Variant::Double(1.0), &[0, 0, 0, 0, 0, 0, 0xf0, 0x3f]),
    ];
    for (v, bytes) in cases {
        assert_eq!(v.to_bytes(ByteOrder::Little), bytes, "{}", v.print(true));
        assert_eq!(
            Variant::from_bytes(&v.variant_type(), bytes, ByteOrder::Little),
            v
        );
    }
}

#[test]
fn big_endian_bytes() {
    let v = Variant::Tuple(vec![s("a"), Variant::Int16(1)]);
    // Framing offsets stay little endian; only the numbers are swapped.
    assert_eq!(v.to_bytes(ByteOrder::Big), [0x61, 0, 0, 1, 2]);
    assert_eq!(
        Variant::Uint32(0x0102_0304).to_bytes(ByteOrder::Big),
        [1, 2, 3, 4]
    );
    assert_eq!(
        Variant::Double(1.0).to_bytes(ByteOrder::Big),
        [0x3f, 0xf0, 0, 0, 0, 0, 0, 0]
    );
    let long = "z".repeat(300);
    let bytes = Variant::string_array(&[long.as_str()]).to_bytes(ByteOrder::Big);
    assert_eq!(&bytes[301..], &[0x2d, 0x01]);
}

#[test]
fn framing_offset_widths() {
    // 1 byte up to 255 in total, then 2, then 4.
    let a = "a".repeat(252);
    let bytes = Variant::string_array(&[a.as_str()]).to_bytes(ByteOrder::Little);
    assert_eq!(bytes.len(), 254);
    assert_eq!(bytes[253], 253);
    let a = "a".repeat(254);
    let bytes = Variant::string_array(&[a.as_str()]).to_bytes(ByteOrder::Little);
    assert_eq!(bytes.len(), 257);
    assert_eq!(&bytes[255..], &[255, 0]);
    let a = "a".repeat(70_000);
    let bytes = Variant::string_array(&[a.as_str()]).to_bytes(ByteOrder::Little);
    assert_eq!(bytes.len(), 70_005);
    assert_eq!(&bytes[70_001..], &70_001u32.to_le_bytes());
}

#[test]
fn malformed_input_reads_as_defaults() {
    let le = ByteOrder::Little;
    assert_eq!(
        Variant::from_bytes(&ty("i"), &[1, 2, 3], le),
        Variant::Int32(0)
    );
    assert_eq!(Variant::from_bytes(&ty("s"), b"abc", le), s(""));
    assert_eq!(Variant::from_bytes(&ty("s"), b"a\0c\0", le), s(""));
    assert_eq!(Variant::from_bytes(&ty("s"), b"\xff\0", le), s(""));
    assert_eq!(
        Variant::from_bytes(&ty("o"), b"a/b\0", le),
        Variant::ObjectPath("/".into())
    );
    assert_eq!(
        Variant::from_bytes(&ty("g"), b"m\0", le),
        Variant::Signature("".into())
    );
    assert_eq!(
        Variant::from_bytes(&ty("v"), b"\x01\0zz", le),
        var(Variant::Tuple(vec![]))
    );
    assert_eq!(
        Variant::from_bytes(&ty("v"), b"\x01\0*", le),
        var(Variant::Tuple(vec![]))
    );
    assert_eq!(
        Variant::from_bytes(&ty("v"), b"", le),
        var(Variant::Tuple(vec![]))
    );
    // A fixed-size child of the wrong size: the variant holds `()`, not
    // the child type's default (GLib: `<()>`).
    assert_eq!(
        Variant::from_bytes(&ty("v"), b"\x01\x02\0u", le),
        var(Variant::Tuple(vec![]))
    );
    assert_eq!(
        Variant::from_bytes(&ty("v"), b"\x01\x02\x03\x04\0u", le),
        var(Variant::Uint32(0x0403_0201))
    );
    assert_eq!(
        Variant::from_bytes(&ty("ai"), &[1, 0, 0], le),
        arr("i", vec![])
    );
    assert_eq!(
        Variant::from_bytes(&ty("as"), &[b'a', 0, 9], le),
        arr("s", vec![])
    );
    assert_eq!(
        Variant::from_bytes(&ty("(yi)"), &[1, 0, 0], le),
        Variant::Tuple(vec![Variant::Byte(0), Variant::Int32(0)])
    );
    assert_eq!(
        Variant::from_bytes(&ty("mi"), &[1, 2], le),
        maybe("i", None)
    );
    // A framing offset past the end: the item reads as its default.
    assert_eq!(
        Variant::from_bytes(
            &ty("(si)"),
            &[0x66, 0x6f, 0x6f, 0x00, 0xff, 0xff, 0xff, 0xff, 0x20],
            le
        ),
        Variant::Tuple(vec![s(""), Variant::Int32(0)])
    );
    // Offsets out of order or out of range end the ordered part of an
    // array or tuple: that item and every later one read as defaults.
    // Expected values are what GLib 2.90 reads (g_variant_get_normal_form).
    let ay = |v: &[u8]| arr("y", v.iter().map(|&b| Variant::Byte(b)).collect());
    assert_eq!(
        Variant::from_bytes(&ty("aay"), &[1, 2, 3, 1, 0, 3], le),
        arr("ay", vec![ay(&[1]), ay(&[]), ay(&[])])
    );
    assert_eq!(
        Variant::from_bytes(&ty("aay"), &[1, 2, 3, 1, 1, 3], le),
        arr("ay", vec![ay(&[1]), ay(&[]), ay(&[2, 3])])
    );
    assert_eq!(
        Variant::from_bytes(&ty("aay"), &[1, 2, 3, 9, 2, 3], le),
        arr("ay", vec![ay(&[]), ay(&[]), ay(&[])])
    );
    assert_eq!(
        Variant::from_bytes(
            &ty("as"),
            b"\xb9\xbc\x0ab\0\x01\xc5\xbc\x01\x01\xc3\xa9\0\xc5\xbc\\\xc3\xa9\0\xc5\x0d\x13",
            le
        ),
        arr("s", vec![s(""), s(""), s("")])
    );
    assert_eq!(
        Variant::from_bytes(&ty("(ayayay)"), &[1, 2, 1, 2], le),
        Variant::Tuple(vec![ay(&[1, 2]), ay(&[]), ay(&[])])
    );
    assert_eq!(
        Variant::from_bytes(&ty("(ayayy)"), &[0xf9, 5, 0, 1], le),
        Variant::Tuple(vec![ay(&[0xf9]), ay(&[]), Variant::Byte(0)])
    );
    assert_eq!(
        Variant::from_bytes(&ty("(ayay)"), &[1, 2, 3], le),
        Variant::Tuple(vec![ay(&[]), ay(&[])])
    );
    // A framing offset table longer than the tuple: the offsets that are
    // there still count.
    assert_eq!(
        Variant::from_bytes(&ty("(abmsgb)"), &[1, 0], le),
        Variant::Tuple(vec![
            arr("b", vec![]),
            maybe("s", Some(s(""))),
            Variant::Signature("".into()),
            Variant::Boolean(false),
        ])
    );
    assert!(!Variant::is_normal_form(&ty("b"), &[2], le));
    assert!(!Variant::is_normal_form(
        &ty("(yi)"),
        &[1, 9, 9, 9, 2, 0, 0, 0],
        le
    ));
    assert!(Variant::is_normal_form(
        &ty("(yi)"),
        &[1, 0, 0, 0, 2, 0, 0, 0],
        le
    ));
    assert!(!Variant::is_normal_form(&ty("ms"), b"a\x01", le));
}

#[test]
fn deep_nesting_is_bounded() {
    let mut data = vec![1, 0, 0, 0, 0, b'i'];
    for _ in 0..10_000 {
        data.extend_from_slice(b"\0v");
    }
    let v = Variant::from_bytes(&ty("v"), &data, ByteOrder::Little);
    let mut depth = 0;
    let mut cur = &v;
    while let Variant::Variant(inner) = cur {
        depth += 1;
        cur = inner;
    }
    assert!(depth <= 200, "{depth}");
    assert!(!Variant::is_normal_form(&ty("v"), &data, ByteOrder::Little));
    assert!(VariantType::new(&format!("{}i", "a".repeat(10_000))).is_err());
}

#[test]
fn random_input_never_panics() {
    let types = [
        "b", "i", "d", "s", "o", "g", "v", "ms", "mi", "as", "ai", "a{sv}", "(si)", "(ysai)",
        "a(sv)", "aav", "m(sv)", "(vvv)", "a{s(iv)}", "amv",
    ];
    let mut seed = 0x1234_5678_9abc_def0u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..4000 {
        let len = (next() % 64) as usize;
        let data: Vec<u8> = (0..len)
            .map(|_| {
                let r = next();
                // Bias towards zeros and type characters to reach deeper paths.
                match r % 4 {
                    0 => 0,
                    1 => b"vsaiy(){}m"[(r >> 8) as usize % 10],
                    _ => (r >> 16) as u8,
                }
            })
            .collect();
        for t in types {
            let t = ty(t);
            for order in [ByteOrder::Little, ByteOrder::Big] {
                let v = Variant::from_bytes(&t, &data, order);
                assert_eq!(v.variant_type(), t);
                let _ = Variant::is_normal_form(&t, &data, order);
            }
        }
    }
}

#[test]
fn type_strings() {
    for good in [
        "b",
        "a{sv}",
        "(iu)",
        "mas",
        "*",
        "?",
        "r",
        "()",
        "a{?*}",
        "(a(ii)m{yv})",
    ] {
        assert!(VariantType::new(good).is_ok(), "{good}");
    }
    for bad in [
        "", "z", "a", "(i", "{vs}", "{s}", "{sii}", "ii", "m", "a{", "(()",
    ] {
        assert!(VariantType::new(bad).is_err(), "{bad}");
    }
    let t = ty("a{sv}");
    assert_eq!(t.element(), Some(ty("{sv}")));
    assert_eq!(t.element().unwrap().items(), Some(vec![ty("s"), ty("v")]));
    assert_eq!(ty("(yi)").fixed_size(), Some(8));
    assert_eq!(ty("(ty)").alignment(), 8);
    assert_eq!(ty("*").fixed_size(), None);
    assert!(ty("a{s*}").matches(&ty("a{sv}")));
    assert!(!ty("a{s*}").matches(&ty("a{iv}")));
    assert!(ty("s").is_basic());
    assert!(!ty("v").is_basic());
    assert!(!ty("a*").is_definite());
    assert_eq!(
        Variant::default_for(&ty("(sa{sv}mo)")),
        Variant::Tuple(vec![s(""), arr("{sv}", vec![]), maybe("o", None)])
    );
}
