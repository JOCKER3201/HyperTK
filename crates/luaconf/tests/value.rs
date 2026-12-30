//! Key paths, plain values and the Lua conversions. HyperTK, no upstream
//! counterpart.

use std::collections::BTreeMap;

use hypertk_luaconf::value::{KeyPath, Value};

fn kp(segments: &[&str]) -> KeyPath {
    KeyPath(segments.iter().map(|s| (*s).to_owned()).collect())
}

#[test]
fn parse_dotted_splits_on_dots_and_colons() {
    assert_eq!(
        KeyPath::parse_dotted("general.gaps_in"),
        kp(&["general", "gaps_in"])
    );
    assert_eq!(
        KeyPath::parse_dotted("decoration:blur:passes"),
        kp(&["decoration", "blur", "passes"])
    );
    assert_eq!(KeyPath::parse_dotted("a:b.c"), kp(&["a", "b", "c"]));
    assert_eq!(KeyPath::parse_dotted("a..b."), kp(&["a", "b"]));
    assert_eq!(KeyPath::parse_dotted(""), kp(&[]));
}

#[test]
fn display_quotes_non_identifiers() {
    assert_eq!(kp(&["general", "gaps_in"]).to_string(), "general.gaps_in");
    assert_eq!(
        kp(&["notifications", "apps", "org.example.App", "enable"]).to_string(),
        "notifications.apps[\"org.example.App\"].enable"
    );
    assert_eq!(
        kp(&["a", "with \"quote\" \\", "_b2"]).to_string(),
        "a[\"with \\\"quote\\\" \\\\\"]._b2"
    );
    assert_eq!(kp(&["1st", "x"]).to_string(), "[\"1st\"].x");
    assert_eq!(kp(&["*"]).to_string(), "[\"*\"]");
    assert_eq!(kp(&[]).to_string(), "");
}

#[test]
fn plain_values() {
    assert!(Value::Int(1).is_plain());
    assert!(Value::Nil.is_plain());
    assert!(!Value::Function(3).is_plain());
    let nested = Value::Map(BTreeMap::from([(
        "on".to_owned(),
        Value::List(vec![Value::Bool(true), Value::Function(1)]),
    )]));
    assert!(!nested.is_plain());
    let plain = Value::Map(BTreeMap::from([(
        "on".to_owned(),
        Value::List(vec![Value::Float(1.0)]),
    )]));
    assert!(plain.is_plain());
}

#[cfg(feature = "eval")]
mod lua {
    use super::*;

    fn eval(code: &str) -> Result<Value, String> {
        let lua = mlua::Lua::new();
        let value: mlua::Value = lua.load(code).eval().expect("valid test code");
        Value::from_lua(&value).map_err(|e| e.message)
    }

    #[test]
    fn scalars() {
        assert_eq!(eval("return nil"), Ok(Value::Nil));
        assert_eq!(eval("return true"), Ok(Value::Bool(true)));
        assert_eq!(eval("return 3"), Ok(Value::Int(3)));
        assert_eq!(eval("return 3.0"), Ok(Value::Float(3.0)));
        assert_eq!(eval("return 10 / 2"), Ok(Value::Float(5.0)));
        assert_eq!(eval("return 'x'"), Ok(Value::Str("x".to_owned())));
    }

    #[test]
    fn tables() {
        assert_eq!(
            eval("return { 1, 'two', 3.5 }"),
            Ok(Value::List(vec![
                Value::Int(1),
                Value::Str("two".into()),
                Value::Float(3.5)
            ]))
        );
        assert_eq!(
            eval("return { a = 1, ['org.x'] = { enable = false } }"),
            Ok(Value::Map(BTreeMap::from([
                ("a".to_owned(), Value::Int(1)),
                (
                    "org.x".to_owned(),
                    Value::Map(BTreeMap::from([("enable".to_owned(), Value::Bool(false))]))
                ),
            ])))
        );
        assert_eq!(
            eval("return {}"),
            Ok(Value::Map(BTreeMap::new())),
            "an empty table is a map"
        );
        assert_eq!(
            eval("return { [1] = 'a', [2] = 'b' }"),
            Ok(Value::List(vec![
                Value::Str("a".into()),
                Value::Str("b".into())
            ]))
        );
    }

    #[test]
    fn errors() {
        assert!(eval("return { 1, a = 2 }").unwrap_err().contains("mixes"));
        assert!(
            eval("return { [1] = 'a', [3] = 'c' }")
                .unwrap_err()
                .contains("without holes")
        );
        assert!(
            eval("return { [0] = 'a' }")
                .unwrap_err()
                .contains("without holes")
        );
        assert!(eval("return { [true] = 1 }").unwrap_err().contains("keys"));
        assert!(
            eval("return function() end")
                .unwrap_err()
                .contains("function")
        );
        assert!(eval("return { cb = print }").unwrap_err().contains("cb: "));
        assert!(eval("return '\\xff'").unwrap_err().contains("UTF-8"));
        assert!(eval("return coroutine.create(function() end)").is_err());
        assert!(
            eval("local t = {} t.self = t return t")
                .unwrap_err()
                .contains("nested too deeply")
        );
    }

    #[test]
    fn shared_sub_tables_cannot_blow_up() {
        // Following every reference gives 3 * 2^19 - 1 values, more than the
        // budget of 2^20; Lua builds the table in a few instructions.
        let error = eval("local t = { 1 } for _ = 1, 19 do t = { t, t } end return t").unwrap_err();
        assert!(error.contains("too large"), "{error}");
        // A table shared a few times is fine and converted for every use.
        let one = Value::List(vec![Value::Int(1)]);
        assert_eq!(
            eval("local p = { 1 } return { p, p }"),
            Ok(Value::List(vec![one.clone(), one]))
        );
    }

    #[test]
    fn to_lua_round_trips() {
        let lua = mlua::Lua::new();
        let value = Value::Map(BTreeMap::from([
            (
                "list".to_owned(),
                Value::List(vec![Value::Int(1), Value::Float(2.0), Value::Nil]),
            ),
            ("text".to_owned(), Value::Str("é".to_owned())),
            ("on".to_owned(), Value::Bool(true)),
        ]));
        let converted = value.to_lua(&lua).unwrap();
        let mlua::Value::Table(table) = &converted else {
            panic!("{converted:?}")
        };
        let list: mlua::Table = table.get("list").unwrap();
        assert_eq!(list.raw_len(), 2, "a trailing nil ends the sequence");
        assert!(matches!(list.get::<mlua::Value>(2).unwrap(), mlua::Value::Number(x) if x == 2.0));
        let simple = Value::Map(BTreeMap::from([
            (
                "list".to_owned(),
                Value::List(vec![Value::Int(1), Value::Float(2.0)]),
            ),
            ("text".to_owned(), Value::Str("é".to_owned())),
        ]));
        let back = Value::from_lua(&simple.to_lua(&lua).unwrap()).unwrap();
        assert_eq!(back, simple);
        assert!(Value::Function(1).to_lua(&lua).is_err());
    }
}
