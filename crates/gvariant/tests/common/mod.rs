// HyperTK, no upstream counterpart.
//
// Values shared by the integration tests.

#![allow(dead_code)]

use hypertk_gvariant::{Variant, VariantType};

pub fn ty(s: &str) -> VariantType {
    VariantType::new(s).unwrap()
}

pub fn s(x: &str) -> Variant {
    Variant::String(x.to_owned())
}

pub fn arr(t: &str, items: Vec<Variant>) -> Variant {
    Variant::Array(ty(t), items)
}

pub fn maybe(t: &str, v: Option<Variant>) -> Variant {
    Variant::Maybe(ty(t), v.map(Box::new))
}

pub fn entry(k: Variant, v: Variant) -> Variant {
    Variant::DictEntry(Box::new(k), Box::new(v))
}

pub fn var(v: Variant) -> Variant {
    Variant::Variant(Box::new(v))
}

/// One value of every kind of type, nested in the ways that exercise
/// alignment and framing.
pub fn samples() -> Vec<Variant> {
    let long: String = "x".repeat(300);
    let huge: String = "y".repeat(70_000);
    vec![
        Variant::Boolean(true),
        Variant::Boolean(false),
        Variant::Byte(0xa5),
        Variant::Int16(-12345),
        Variant::Uint16(54321),
        Variant::Int32(i32::MIN),
        Variant::Uint32(u32::MAX),
        Variant::Int64(i64::MIN + 7),
        Variant::Uint64(u64::MAX - 3),
        Variant::Handle(3),
        Variant::Double(0.1),
        Variant::Double(-1.5e300),
        Variant::Double(f64::INFINITY),
        s(""),
        s("hello world"),
        s("it's \"quoted\"\n\t\u{1} ż \u{1f600} \u{200b}"),
        Variant::ObjectPath("/".to_owned()),
        Variant::ObjectPath("/org/example/Object_1".to_owned()),
        Variant::Signature("".to_owned()),
        Variant::Signature("a{sv}(ii)".to_owned()),
        var(Variant::Int32(42)),
        var(var(s("nested"))),
        var(Variant::Tuple(vec![])),
        maybe("i", Some(Variant::Int32(5))),
        maybe("i", None),
        maybe("s", Some(s("hello world"))),
        maybe("s", None),
        maybe("mi", Some(maybe("i", None))),
        maybe("mi", Some(maybe("i", Some(Variant::Int32(-1))))),
        maybe("mi", None),
        maybe("as", Some(arr("s", vec![]))),
        maybe(
            "(yi)",
            Some(Variant::Tuple(vec![Variant::Byte(1), Variant::Int32(2)])),
        ),
        arr("b", vec![Variant::Boolean(true), Variant::Boolean(false)]),
        arr(
            "y",
            vec![Variant::Byte(b'h'), Variant::Byte(b'i'), Variant::Byte(0)],
        ),
        arr(
            "y",
            vec![Variant::Byte(1), Variant::Byte(0), Variant::Byte(2)],
        ),
        arr("y", vec![]),
        arr("s", vec![]),
        Variant::string_array(&["i", "can", "has", "strings?"]),
        Variant::string_array(&[long.as_str(), "short"]),
        Variant::string_array(&[huge.as_str()]),
        arr(
            "ai",
            vec![
                arr("i", vec![Variant::Int32(1)]),
                arr("i", vec![]),
                arr("i", vec![Variant::Int32(2), Variant::Int32(3)]),
            ],
        ),
        arr(
            "(si)",
            vec![
                Variant::Tuple(vec![s("hi"), Variant::Int32(-2)]),
                Variant::Tuple(vec![s("bye"), Variant::Int32(-1)]),
            ],
        ),
        arr(
            "(yd)",
            vec![Variant::Tuple(vec![Variant::Byte(1), Variant::Double(2.0)])],
        ),
        arr("()", vec![Variant::Tuple(vec![]), Variant::Tuple(vec![])]),
        arr(
            "v",
            vec![
                var(Variant::Byte(1)),
                var(s("two")),
                var(arr("x", vec![Variant::Int64(3)])),
            ],
        ),
        arr(
            "mi",
            vec![maybe("i", Some(Variant::Int32(5))), maybe("i", None)],
        ),
        arr("ms", vec![maybe("s", None), maybe("s", Some(s("")))]),
        arr(
            "{sv}",
            vec![
                entry(s("a"), var(Variant::Int32(1))),
                entry(s("b"), var(Variant::string_array(&["x"]))),
            ],
        ),
        arr("{sv}", vec![]),
        arr("{ys}", vec![entry(Variant::Byte(1), s("one"))]),
        arr(
            "{ud}",
            vec![entry(Variant::Uint32(1), Variant::Double(0.5))],
        ),
        Variant::Tuple(vec![]),
        Variant::Tuple(vec![s("foo"), Variant::Int32(-1)]),
        Variant::Tuple(vec![Variant::Byte(1)]),
        Variant::Tuple(vec![Variant::Byte(1), Variant::Int64(2), Variant::Byte(3)]),
        Variant::Tuple(vec![s("a"), s("b"), Variant::Int16(1), s("c")]),
        Variant::Tuple(vec![arr("s", vec![]), arr("i", vec![]), maybe("s", None)]),
        Variant::Tuple(vec![
            Variant::Tuple(vec![]),
            Variant::Tuple(vec![s(&long)]),
            Variant::Byte(9),
        ]),
        entry(s("a key"), Variant::Int32(514)),
        entry(Variant::Uint64(1), var(maybe("v", None))),
    ]
}
