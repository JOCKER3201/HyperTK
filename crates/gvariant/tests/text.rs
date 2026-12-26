// HyperTK, no upstream counterpart.
//
// The text form: round trips of every type, and strings as GLib's tools
// (`gsettings`, `dconf dump`) print them.

use hypertk_gvariant::{FromVariant, ToVariant, Variant, VariantType};
use std::collections::BTreeMap;

mod common;

fn ty(s: &str) -> VariantType {
    VariantType::new(s).unwrap()
}

fn parse(text: &str) -> Variant {
    Variant::parse(text, None).unwrap_or_else(|e| panic!("{text}: {e}"))
}

#[test]
fn round_trip_every_type() {
    for v in common::samples() {
        let printed = v.print(true);
        assert_eq!(parse(&printed), v, "{printed}");
        let plain = v.print(false);
        let t = v.variant_type();
        assert_eq!(
            Variant::parse(&plain, Some(&t)).unwrap(),
            v,
            "{plain} as {t}"
        );
        assert_eq!(v.to_string(), printed);
    }
}

#[test]
fn printed_as_glib_prints() {
    let cases: Vec<(Variant, &str)> = vec![
        (Variant::Boolean(true), "true"),
        (Variant::Uint32(7), "uint32 7"),
        (Variant::Int32(-7), "-7"),
        (Variant::Int64(3), "int64 3"),
        (Variant::Uint64(3), "uint64 3"),
        (Variant::Int16(-3), "int16 -3"),
        (Variant::Uint16(3), "uint16 3"),
        (Variant::Byte(0x11), "byte 0x11"),
        (Variant::Handle(2), "handle 2"),
        (Variant::Double(0.1), "0.10000000000000001"),
        (Variant::Double(0.5), "0.5"),
        (Variant::Double(2.0), "2.0"),
        (Variant::Double(1e20), "1e+20"),
        (Variant::String("it's".into()), "\"it's\""),
        (Variant::String("a\\b\n\u{1}".into()), "'a\\\\b\\n\\u0001'"),
        (Variant::String("say \"hi\"".into()), "'say \"hi\"'"),
        (Variant::ObjectPath("/a".into()), "objectpath '/a'"),
        (Variant::Signature("as".into()), "signature 'as'"),
        (Variant::string_array(&["a", "b"]), "['a', 'b']"),
        (Variant::Array(ty("s"), vec![]), "@as []"),
        (Variant::Array(ty("{sv}"), vec![]), "@a{sv} {}"),
        (
            Variant::Array(ty("u"), vec![Variant::Uint32(1), Variant::Uint32(2)]),
            "[uint32 1, 2]",
        ),
        (Variant::Maybe(ty("i"), None), "@mi nothing"),
        (
            Variant::Maybe(ty("i"), Some(Box::new(Variant::Int32(5)))),
            "@mi 5",
        ),
        (
            Variant::Maybe(ty("mi"), Some(Box::new(Variant::Maybe(ty("i"), None)))),
            "@mmi just nothing",
        ),
        (
            Variant::Array(
                ty("{sv}"),
                vec![Variant::DictEntry(
                    Box::new(Variant::String("k".into())),
                    Box::new(Variant::Variant(Box::new(Variant::Int64(3)))),
                )],
            ),
            "{'k': <int64 3>}",
        ),
        (
            Variant::Variant(Box::new(Variant::Tuple(vec![
                Variant::Int32(1),
                Variant::String("x".into()),
            ]))),
            "<(1, 'x')>",
        ),
        (Variant::Tuple(vec![Variant::Uint32(1)]), "(uint32 1,)"),
        (Variant::Tuple(vec![]), "()"),
        (
            Variant::DictEntry(
                Box::new(Variant::Int32(1)),
                Box::new(Variant::Boolean(false)),
            ),
            "{1, false}",
        ),
        (
            Variant::Array(ty("y"), b"hi\0".iter().map(|&b| Variant::Byte(b)).collect()),
            "b'hi'",
        ),
        (
            Variant::Array(
                ty("y"),
                b"it's\n\xff\0".iter().map(|&b| Variant::Byte(b)).collect(),
            ),
            "b\"it's\\n\\377\"",
        ),
        (
            Variant::Array(ty("y"), vec![Variant::Byte(1), Variant::Byte(2)]),
            "[byte 0x01, 0x02]",
        ),
    ];
    for (v, text) in cases {
        assert_eq!(v.print(true), text);
        assert_eq!(parse(text), v, "{text}");
    }
    assert_eq!(Variant::Uint32(7).print(false), "7");
    assert_eq!(Variant::Byte(1).print(false), "0x01");
}

#[test]
fn parses_glib_forms() {
    assert_eq!(parse("42"), Variant::Int32(42));
    assert_eq!(parse("-0x10"), Variant::Int32(-16));
    assert_eq!(parse("1.5"), Variant::Double(1.5));
    assert_eq!(parse("1e3"), Variant::Double(1000.0));
    assert_eq!(
        parse("[1, 2.5]"),
        Variant::Array(ty("d"), vec![Variant::Double(1.0), Variant::Double(2.5)])
    );
    assert_eq!(
        parse("  [ 'a' ,'b' ]  "),
        Variant::string_array(&["a", "b"])
    );
    assert_eq!(parse("@a{sv} {}"), Variant::Array(ty("{sv}"), vec![]));
    assert_eq!(parse("{'a': 1, 'b': 2}").variant_type(), ty("a{si}"));
    assert_eq!(parse("[just 1, nothing]").variant_type(), ty("ami"));
    assert_eq!(parse("[1, nothing]").variant_type(), ty("ami"));
    assert_eq!(parse("(1, 'a', [true])").variant_type(), ty("(isab)"));
    assert_eq!(parse("(1)").variant_type(), ty("(i)"));
    assert_eq!(parse("<@mi nothing>").variant_type(), ty("v"));
    assert_eq!(parse("'\\u00e9\\U0001F600'"), Variant::String("é😀".into()));
    assert_eq!(
        parse("b'a\\0b'"),
        Variant::Array(
            ty("y"),
            b"a\0b\0".iter().map(|&b| Variant::Byte(b)).collect()
        )
    );
    assert_eq!(
        parse("uint64 18446744073709551615"),
        Variant::Uint64(u64::MAX)
    );
    assert_eq!(parse("double 3"), Variant::Double(3.0));
    assert_eq!(parse("objectpath '/x'"), Variant::ObjectPath("/x".into()));
    assert_eq!(parse("-inf"), Variant::Double(f64::NEG_INFINITY));
    assert!(matches!(parse("nan"), Variant::Double(d) if d.is_nan()));

    // Expected types fill in what the text leaves open.
    assert_eq!(
        Variant::parse("[]", Some(&ty("as"))).unwrap(),
        Variant::Array(ty("s"), vec![])
    );
    assert_eq!(
        Variant::parse("7", Some(&ty("u"))).unwrap(),
        Variant::Uint32(7)
    );
    assert_eq!(
        Variant::parse("7", Some(&ty("d"))).unwrap(),
        Variant::Double(7.0)
    );
    assert_eq!(
        Variant::parse("5", Some(&ty("mu"))).unwrap(),
        Variant::Maybe(ty("u"), Some(Box::new(Variant::Uint32(5))))
    );
    assert_eq!(
        Variant::parse("'/a'", Some(&ty("o"))).unwrap(),
        Variant::ObjectPath("/a".into())
    );
    assert_eq!(
        Variant::parse("[1]", Some(&ty("a*")))
            .unwrap()
            .variant_type(),
        ty("ai")
    );
}

#[test]
fn parse_errors() {
    for (text, t) in [
        ("[]", None),
        ("nothing", None),
        ("{}", None),
        ("[1, 'a']", None),
        ("300", Some("y")),
        ("-1", Some("u")),
        ("1.5", Some("i")),
        ("'a'", Some("i")),
        ("'a/'", Some("o")),
        ("(1, 2", None),
        ("'abc", None),
        ("1 2", None),
        ("frobnicate 1", None),
        ("@z 1", None),
        ("'\\uZZZZ'", None),
        ("", None),
    ] {
        let t = t.map(ty);
        let e = Variant::parse(text, t.as_ref()).expect_err(text);
        assert!(e.position.end <= text.len().max(1), "{text}: {e}");
        assert!(!e.to_string().is_empty());
    }
    let deep = format!("{}1{}", "[".repeat(1000), "]".repeat(1000));
    assert!(Variant::parse(&deep, None).is_err());
}

#[test]
fn conversions() {
    assert_eq!(true.to_variant(), Variant::Boolean(true));
    assert_eq!(<Vec<String>>::static_type(), ty("as"));
    assert_eq!(<Option<u32>>::static_type(), ty("mu"));
    assert_eq!(<BTreeMap<String, Variant>>::static_type(), ty("a{sv}"));
    let mut map = BTreeMap::new();
    map.insert("a".to_owned(), Variant::Int32(1));
    let v = map.to_variant();
    assert_eq!(v.variant_type(), ty("a{sv}"));
    assert_eq!(
        v.lookup("a"),
        Some(&Variant::Variant(Box::new(Variant::Int32(1))))
    );
    assert_eq!(<BTreeMap<String, Variant>>::from_variant(&v), Some(map));
    assert_eq!(vec![1u8, 2].to_variant().get::<Vec<u8>>(), Some(vec![1, 2]));
    assert_eq!(Some(5i64).to_variant().get::<Option<i64>>(), Some(Some(5)));
    assert_eq!("x".to_variant().get::<String>(), Some("x".to_owned()));
    assert_eq!(Variant::Int32(1).get::<u32>(), None);
    assert_eq!(Variant::Uint32(9).as_i64(), Some(9));
    assert_eq!(Variant::Uint64(u64::MAX).as_i64(), None);
    assert_eq!(Variant::Int32(-1).as_u64(), None);
    assert_eq!(Variant::string_array(&["a"]).as_strv(), Some(vec!["a"]));
    assert_eq!(Variant::Double(1.5).as_f64(), Some(1.5));
    assert_eq!(Variant::ObjectPath("/".into()).as_str(), Some("/"));
    assert_eq!(1.5f64.to_variant().as_bool(), None);
}
