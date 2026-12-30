//! Value conversions: GVariant round trips per value type (feature
//! `gvariant`) and editor literals (feature `edit`). HyperTK, no upstream
//! counterpart.

#![cfg(any(feature = "gvariant", feature = "edit"))]

use std::collections::BTreeMap;

use hypertk_luaconf::catalogue::ValueType;
use hypertk_luaconf::value::Value;

fn int(min: i64, max: i64) -> ValueType {
    ValueType::Int { min, max }
}

fn double() -> ValueType {
    ValueType::Double {
        min: f64::MIN,
        max: f64::MAX,
    }
}

fn s(text: &str) -> Value {
    Value::Str(text.to_owned())
}

fn map(pairs: &[(&str, Value)]) -> Value {
    Value::Map(
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect::<BTreeMap<_, _>>(),
    )
}

#[cfg(feature = "gvariant")]
mod gvariant {
    use super::*;
    use hypertk_gvariant::{Variant, VariantType};

    fn ty(text: &str) -> VariantType {
        VariantType::new(text).unwrap()
    }

    /// to_variant gives `text` (GLib text form with types); from_variant of
    /// that gives the value back.
    fn round_trip(value: Value, value_type: ValueType, text: &str) {
        let variant = value.to_variant(&value_type).unwrap();
        assert_eq!(variant.print(true), text, "{value:?} as {value_type:?}");
        let back = Value::from_variant(&variant, &value_type).unwrap();
        assert_eq!(back, value, "{text}");
        // The text form parses to the same variant.
        let parsed = Variant::parse(text, Some(&variant.variant_type())).unwrap();
        assert_eq!(parsed, variant);
    }

    #[test]
    fn round_trips_per_value_type() {
        round_trip(Value::Bool(true), ValueType::Bool, "true");
        round_trip(Value::Int(-5), int(-100, 100), "-5");
        round_trip(Value::Int(1 << 40), int(0, i64::MAX), "int64 1099511627776");
        round_trip(Value::Float(0.5), double(), "0.5");
        round_trip(s("it's"), ValueType::Str, "\"it's\"");
        round_trip(
            s("dark"),
            ValueType::Enum(vec!["light".into(), "dark".into()]),
            "'dark'",
        );
        round_trip(
            Value::List(vec![s("a"), s("b")]),
            ValueType::Array(Box::new(ValueType::Str)),
            "['a', 'b']",
        );
        round_trip(
            Value::List(Vec::new()),
            ValueType::Array(Box::new(ValueType::Str)),
            "@as []",
        );
        round_trip(
            Value::List(vec![Value::Float(1.0), Value::Float(2.5)]),
            ValueType::Tuple(vec![double(), double()]),
            "(1.0, 2.5)",
        );
        round_trip(
            map(&[("enable", Value::Bool(false)), ("sound", s("bell"))]),
            ValueType::Struct(vec![
                ("sound".into(), ValueType::Str),
                ("enable".into(), ValueType::Bool),
            ]),
            "{'sound': <'bell'>, 'enable': <false>}",
        );
        round_trip(
            map(&[("org.example.App", Value::Int(3))]),
            ValueType::Map(Box::new(int(0, 10))),
            "{'org.example.App': 3}",
        );
        round_trip(
            Value::List(vec![
                Value::List(vec![Value::Int(1), Value::Int(2)]),
                Value::List(vec![Value::Int(3), Value::Int(4)]),
            ]),
            ValueType::Array(Box::new(ValueType::Tuple(vec![int(0, 9), int(0, 9)]))),
            "[(1, 2), (3, 4)]",
        );
    }

    #[test]
    fn any_uses_the_natural_types() {
        round_trip(Value::Int(7), ValueType::Any, "int64 7");
        round_trip(
            Value::List(vec![Value::Int(1), s("x")]),
            ValueType::Any,
            "[<int64 1>, <'x'>]",
        );
        round_trip(
            map(&[("a", Value::Bool(true))]),
            ValueType::Any,
            "{'a': <true>}",
        );
        round_trip(
            Value::List(vec![Value::Float(1.5), Value::Bool(false)]),
            ValueType::Tuple(vec![double(), ValueType::Any]),
            "(1.5, <false>)",
        );
        assert!(Value::Nil.to_variant(&ValueType::Any).is_err());
        assert!(Value::Function(3).to_variant(&ValueType::Any).is_err());
    }

    #[test]
    fn integers_of_any_width_that_fit() {
        let small = int(0, 1000);
        for variant in [
            Variant::Byte(7),
            Variant::Int16(7),
            Variant::Uint16(7),
            Variant::Int32(7),
            Variant::Uint32(7),
            Variant::Int64(7),
            Variant::Uint64(7),
            Variant::Variant(Box::new(Variant::Int32(7))),
            Variant::Maybe(ty("i"), Some(Box::new(Variant::Int32(7)))),
        ] {
            assert_eq!(
                Value::from_variant(&variant, &small).unwrap(),
                Value::Int(7),
                "{variant:?}"
            );
        }
        // Out of the key's range, or of i64.
        assert!(Value::from_variant(&Variant::Int32(2000), &small).is_err());
        assert!(Value::from_variant(&Variant::Uint64(u64::MAX), &int(i64::MIN, i64::MAX)).is_err());
        assert!(Value::from_variant(&Variant::Double(1.0), &small).is_err());
        // A value too large for an int32 key type is refused, not truncated.
        assert!(Value::Int(1 << 33).to_variant(&small).is_err());
        // A number key accepts integers.
        assert_eq!(
            Value::from_variant(&Variant::Int32(2), &double()).unwrap(),
            Value::Float(2.0)
        );
        assert_eq!(
            Value::Int(2).to_variant(&double()).unwrap(),
            Variant::Double(2.0)
        );
    }

    #[test]
    fn representations_and_checks() {
        // A tuple key from an array of the right length.
        let pair = ValueType::Tuple(vec![double(), double()]);
        let array = Variant::parse("[1.0, 2.0]", None).unwrap();
        assert_eq!(
            Value::from_variant(&array, &pair).unwrap(),
            Value::List(vec![Value::Float(1.0), Value::Float(2.0)])
        );
        assert!(Value::from_variant(&Variant::parse("[1.0]", None).unwrap(), &pair).is_err());

        // A struct key from a tuple with one item per field.
        let point = ValueType::Struct(vec![("x".into(), int(0, 9)), ("y".into(), int(0, 9))]);
        let tuple = Variant::parse("(1, 2)", None).unwrap();
        assert_eq!(
            Value::from_variant(&tuple, &point).unwrap(),
            map(&[("x", Value::Int(1)), ("y", Value::Int(2))])
        );
        // Unknown struct fields and bad enum choices are refused.
        let unknown = Variant::parse("{'z': <1>}", Some(&ty("a{sv}"))).unwrap();
        assert!(Value::from_variant(&unknown, &point).is_err());
        let choice = ValueType::Enum(vec!["a".into()]);
        assert!(Value::from_variant(&Variant::String("b".into()), &choice).is_err());
        assert!(s("b").to_variant(&choice).is_err());
        // Strings come from s, o and g.
        assert_eq!(
            Value::from_variant(&Variant::ObjectPath("/a".into()), &ValueType::Str).unwrap(),
            s("/a")
        );
        // An empty dictionary for a map key.
        let empty = Variant::parse("@a{sb} []", None).unwrap();
        assert_eq!(
            Value::from_variant(&empty, &ValueType::Map(Box::new(ValueType::Bool))).unwrap(),
            Value::Map(BTreeMap::new())
        );
        // Type mismatches are errors, never panics.
        assert!(Value::from_variant(&Variant::Boolean(true), &ValueType::Str).is_err());
        assert!(Value::Bool(true).to_variant(&ValueType::Str).is_err());
    }
}

#[cfg(feature = "edit")]
mod edit {
    use super::*;
    use hypertk_luaedit::{Literal, Style};

    fn render(value: Value, ty: ValueType) -> String {
        value.to_literal(&ty).unwrap().render(&Style::default())
    }

    #[test]
    fn scalars() {
        assert_eq!(render(Value::Int(42), int(0, 100)), "42");
        assert_eq!(render(Value::Int(-7), ValueType::Any), "-7");
        // A number key prints a fraction, also for an integral value.
        assert_eq!(render(Value::Int(2), double()), "2.0");
        assert_eq!(render(Value::Float(0.25), double()), "0.25");
        assert_eq!(render(Value::Float(3.0), ValueType::Any), "3.0");
        assert_eq!(render(Value::Bool(true), ValueType::Bool), "true");
        assert_eq!(render(s("a \"b\""), ValueType::Str), "\"a \\\"b\\\"\"");
        assert_eq!(
            Value::Int(5).to_literal(&int(0, 100)).unwrap(),
            Literal::Int(5)
        );
    }

    #[test]
    fn lists_and_tables() {
        assert_eq!(
            render(
                Value::List(vec![Value::Int(1), Value::Int(2)]),
                ValueType::Tuple(vec![double(), double()])
            ),
            "{ 1.0, 2.0 }"
        );
        assert_eq!(
            Value::List(vec![s("a")])
                .to_literal(&ValueType::Array(Box::new(ValueType::Str)))
                .unwrap(),
            Literal::Array(vec![Literal::Str("a".into())])
        );
        // A struct in the type's field order.
        let ty = ValueType::Struct(vec![
            ("sound".into(), ValueType::Str),
            ("enable".into(), ValueType::Bool),
        ]);
        assert_eq!(
            map(&[("enable", Value::Bool(true)), ("sound", s("bell"))])
                .to_literal(&ty)
                .unwrap(),
            Literal::Table(vec![
                ("sound".into(), Literal::Str("bell".into())),
                ("enable".into(), Literal::Bool(true)),
            ])
        );
        // A map in key order, keys that are not identifiers bracketed.
        let apps = ValueType::Map(Box::new(ValueType::Bool));
        assert_eq!(
            render(
                map(&[
                    ("org.example.B", Value::Bool(false)),
                    ("a", Value::Bool(true))
                ]),
                apps
            ),
            "{\n  a = true,\n  [\"org.example.B\"] = false,\n}"
        );
        // An empty table for an empty list.
        assert_eq!(
            render(
                Value::Map(BTreeMap::new()),
                ValueType::Array(Box::new(ValueType::Str))
            ),
            "{}"
        );
    }

    #[test]
    fn refusals() {
        assert!(Value::Function(1).to_literal(&ValueType::Any).is_err());
        assert!(
            Value::List(vec![Value::Int(1), Value::Nil])
                .to_literal(&ValueType::Any)
                .is_err()
        );
        assert!(Value::Int(500).to_literal(&int(0, 100)).is_err());
        assert!(s("x").to_literal(&ValueType::Bool).is_err());
        assert!(
            map(&[("f", Value::Function(2))])
                .to_literal(&ValueType::Any)
                .is_err()
        );
    }
}
