//! Values as Lua code wrote them, and key paths. HyperTK, no upstream
//! counterpart.
//!
//! A [`KeyPath`] is a list of segments, because map keys contain dots
//! (`notifications.apps["org.example.App"].enable`). Its `Display` writes
//! identifier segments with dots and quotes every other segment.
//!
//! With feature `eval`, `Value::from_lua` and `Value::to_lua` convert
//! to and from Lua values:
//! - a table whose keys are exactly `1..=n` becomes [`Value::List`];
//! - a table whose keys are all strings becomes [`Value::Map`];
//! - an empty table becomes an empty [`Value::Map`]
//!   ([`crate::catalogue::Catalogue::check`] turns it into an empty list
//!   where the key's type is a list);
//! - mixed keys, other key types, holes, non-UTF-8 strings, functions,
//!   userdata and threads are errors, and so are values of more than 2^20
//!   items (a shared sub-table counts every time it is reached) or nested
//!   deeper than 64 tables (cycles included). A Lua function never becomes
//!   [`Value::Function`] here: the callback id belongs to the program that
//!   keeps the function (HyperWM), which maps its callbacks itself.

use std::collections::BTreeMap;
use std::fmt;

/// A key path as segments: ["notifications", "apps", "org.example.App", "enable"].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyPath(pub Vec<String>);

impl KeyPath {
    /// Splits on '.' and ':' (no map keys). Empty segments are dropped, so
    /// the empty string gives the empty path.
    pub fn parse_dotted(s: &str) -> KeyPath {
        KeyPath(
            s.split(['.', ':'])
                .filter(|segment| !segment.is_empty())
                .map(str::to_owned)
                .collect(),
        )
    }
}

/// True for a Lua-style identifier: `[A-Za-z_][A-Za-z0-9_]*`.
pub(crate) fn is_identifier(s: &str) -> bool {
    let mut bytes = s.bytes();
    match bytes.next() {
        Some(b) if b.is_ascii_alphabetic() || b == b'_' => {}
        _ => return false,
    }
    bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

impl fmt::Display for KeyPath {
    /// `a.b["org.example.App"].c`: identifiers joined with dots, every other
    /// segment quoted in brackets (with `\` and `"` escaped).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, segment) in self.0.iter().enumerate() {
            if is_identifier(segment) {
                if index > 0 {
                    f.write_str(".")?;
                }
                f.write_str(segment)?;
            } else {
                f.write_str("[\"")?;
                for c in segment.chars() {
                    match c {
                        '"' => f.write_str("\\\"")?,
                        '\\' => f.write_str("\\\\")?,
                        '\n' => f.write_str("\\n")?,
                        c => write!(f, "{c}")?,
                    }
                }
                f.write_str("\"]")?;
            }
        }
        Ok(())
    }
}

/// A value as Lua code wrote it.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// `nil`.
    Nil,
    /// A boolean.
    Bool(bool),
    /// An integer.
    Int(i64),
    /// A float.
    Float(f64),
    /// A UTF-8 string.
    Str(String),
    /// A sequence.
    List(Vec<Value>),
    /// A table with string keys.
    Map(BTreeMap<String, Value>),
    /// A Lua function (HyperWM callback id); never plain, serialised as null.
    Function(u64),
}

impl Value {
    /// No Function anywhere inside.
    pub fn is_plain(&self) -> bool {
        match self {
            Value::Function(_) => false,
            Value::List(items) => items.iter().all(Value::is_plain),
            Value::Map(map) => map.values().all(Value::is_plain),
            _ => true,
        }
    }

    /// A short description of the value's type for messages ("a string").
    pub(crate) fn type_name(&self) -> &'static str {
        match self {
            Value::Nil => "nil",
            Value::Bool(_) => "a boolean",
            Value::Int(_) => "an integer",
            Value::Float(_) => "a number",
            Value::Str(_) => "a string",
            Value::List(_) => "a list",
            Value::Map(_) => "a table",
            Value::Function(_) => "a function",
        }
    }
}

/// A value that cannot be converted.
#[derive(Debug)]
pub struct ValueError {
    /// What went wrong.
    pub message: String,
}

impl ValueError {
    #[cfg_attr(
        not(any(feature = "eval", feature = "gvariant", feature = "edit")),
        allow(dead_code)
    )]
    pub(crate) fn new(message: impl Into<String>) -> ValueError {
        ValueError {
            message: message.into(),
        }
    }
}

impl fmt::Display for ValueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ValueError {}

#[cfg(feature = "eval")]
mod lua_conv {
    use super::{Value, ValueError};
    use std::collections::BTreeMap;

    /// Tables nested deeper than this are refused (and so are cycles).
    const MAX_DEPTH: usize = 64;

    /// At most this many values are converted in one call. A table reached
    /// through several fields counts every time, so a few lines of Lua that
    /// share sub-tables (`t = { t, t }` in a loop) cannot make the
    /// conversion exponential.
    const MAX_VALUES: usize = 1 << 20;

    impl Value {
        /// A sequence becomes List, string keys become Map; mixed or other keys are an error.
        /// An empty table becomes an empty Map. A Lua function is an error (the
        /// callback id belongs to the program that keeps the function), and so
        /// is a value of more than 2^20 items or nested deeper than 64 tables.
        pub fn from_lua(v: &mlua::Value) -> Result<Value, ValueError> {
            let mut budget = MAX_VALUES;
            from_lua_at(v, 0, &mut budget)
        }

        /// The Lua value: List becomes a sequence, Map a table with string
        /// keys. `Function` is an error: an id cannot be turned back into a
        /// function here.
        pub fn to_lua(&self, lua: &mlua::Lua) -> mlua::Result<mlua::Value> {
            Ok(match self {
                Value::Nil => mlua::Value::Nil,
                Value::Bool(b) => mlua::Value::Boolean(*b),
                Value::Int(i) => mlua::Value::Integer(*i),
                Value::Float(x) => mlua::Value::Number(*x),
                Value::Str(s) => mlua::Value::String(lua.create_string(s)?),
                Value::List(items) => {
                    let table = lua.create_table_with_capacity(items.len(), 0)?;
                    for (index, item) in items.iter().enumerate() {
                        table.raw_set(index as i64 + 1, item.to_lua(lua)?)?;
                    }
                    mlua::Value::Table(table)
                }
                Value::Map(map) => {
                    let table = lua.create_table_with_capacity(0, map.len())?;
                    for (key, item) in map {
                        table.raw_set(key.as_str(), item.to_lua(lua)?)?;
                    }
                    mlua::Value::Table(table)
                }
                Value::Function(_) => {
                    return Err(mlua::Error::runtime(
                        "a Lua callback id cannot be converted back into a function",
                    ));
                }
            })
        }
    }

    fn from_lua_at(v: &mlua::Value, depth: usize, budget: &mut usize) -> Result<Value, ValueError> {
        match budget.checked_sub(1) {
            Some(left) => *budget = left,
            None => {
                return Err(ValueError::new(format!(
                    "the value is too large (more than {MAX_VALUES} items)"
                )));
            }
        }
        Ok(match v {
            mlua::Value::Nil => Value::Nil,
            mlua::Value::Boolean(b) => Value::Bool(*b),
            mlua::Value::Integer(i) => Value::Int(*i),
            mlua::Value::Number(x) => Value::Float(*x),
            mlua::Value::String(s) => Value::Str(lua_string(s)?),
            mlua::Value::Table(table) => table_value(table, depth, budget)?,
            mlua::Value::Function(_) => {
                return Err(ValueError::new("a Lua function is not a plain value"));
            }
            other => {
                return Err(ValueError::new(format!(
                    "a Lua {} cannot be a setting value",
                    other.type_name()
                )));
            }
        })
    }

    fn lua_string(s: &mlua::LuaString) -> Result<String, ValueError> {
        match s.to_str() {
            Ok(text) => Ok(text.to_owned()),
            Err(_) => Err(ValueError::new("string is not valid UTF-8")),
        }
    }

    fn table_value(
        table: &mlua::Table,
        depth: usize,
        budget: &mut usize,
    ) -> Result<Value, ValueError> {
        if depth >= MAX_DEPTH {
            return Err(ValueError::new(
                "tables are nested too deeply (or contain a cycle)",
            ));
        }
        let mut ints: Vec<(i64, mlua::Value)> = Vec::new();
        let mut strings: Vec<(String, mlua::Value)> = Vec::new();
        let mut bad_key: Option<&'static str> = None;
        table
            .for_each(|key: mlua::Value, value: mlua::Value| {
                match key {
                    mlua::Value::Integer(i) => ints.push((i, value)),
                    mlua::Value::String(s) => match s.to_str() {
                        Ok(text) => strings.push((text.to_owned(), value)),
                        Err(_) => bad_key = bad_key.or(Some("a table key is not valid UTF-8")),
                    },
                    _ => bad_key = bad_key.or(Some("table keys must be strings or 1..n")),
                }
                Ok(())
            })
            .map_err(|e| ValueError::new(format!("cannot read a table: {e}")))?;
        if let Some(message) = bad_key {
            return Err(ValueError::new(message));
        }
        match (ints.is_empty(), strings.is_empty()) {
            (true, _) => {
                let mut map = BTreeMap::new();
                for (key, value) in strings {
                    let converted = from_lua_at(&value, depth + 1, budget)
                        .map_err(|e| ValueError::new(format!("{key}: {}", e.message)))?;
                    map.insert(key, converted);
                }
                Ok(Value::Map(map))
            }
            (false, true) => {
                ints.sort_by_key(|(index, _)| *index);
                let mut items = Vec::with_capacity(ints.len());
                for (position, (index, value)) in ints.into_iter().enumerate() {
                    if index != position as i64 + 1 {
                        return Err(ValueError::new(
                            "a list must have the keys 1..n without holes",
                        ));
                    }
                    let converted = from_lua_at(&value, depth + 1, budget)
                        .map_err(|e| ValueError::new(format!("[{index}]: {}", e.message)))?;
                    items.push(converted);
                }
                Ok(Value::List(items))
            }
            (false, false) => Err(ValueError::new("a table mixes list items and named fields")),
        }
    }
}

#[cfg(feature = "serde")]
mod serde_impl {
    use super::Value;
    use serde::de::{self, MapAccess, SeqAccess, Visitor};
    use serde::ser::{SerializeMap, SerializeSeq};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::collections::BTreeMap;
    use std::fmt;

    impl Serialize for Value {
        /// Untagged: nil and functions as null, integers as integers, floats
        /// as floats (serde_json prints them with a fraction).
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            match self {
                Value::Nil | Value::Function(_) => serializer.serialize_unit(),
                Value::Bool(b) => serializer.serialize_bool(*b),
                Value::Int(i) => serializer.serialize_i64(*i),
                Value::Float(x) => serializer.serialize_f64(*x),
                Value::Str(s) => serializer.serialize_str(s),
                Value::List(items) => {
                    let mut seq = serializer.serialize_seq(Some(items.len()))?;
                    for item in items {
                        seq.serialize_element(item)?;
                    }
                    seq.end()
                }
                Value::Map(map) => {
                    let mut out = serializer.serialize_map(Some(map.len()))?;
                    for (key, item) in map {
                        out.serialize_entry(key, item)?;
                    }
                    out.end()
                }
            }
        }
    }

    impl<'de> Deserialize<'de> for Value {
        /// null becomes Nil (a serialised Function comes back as Nil);
        /// integers that do not fit an i64 become Float.
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Value, D::Error> {
            deserializer.deserialize_any(ValueVisitor)
        }
    }

    struct ValueVisitor;

    impl<'de> Visitor<'de> for ValueVisitor {
        type Value = Value;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a setting value")
        }

        fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
            Ok(Value::Nil)
        }

        fn visit_none<E: de::Error>(self) -> Result<Value, E> {
            Ok(Value::Nil)
        }

        fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
            Value::deserialize(deserializer)
        }

        fn visit_bool<E: de::Error>(self, b: bool) -> Result<Value, E> {
            Ok(Value::Bool(b))
        }

        fn visit_i64<E: de::Error>(self, i: i64) -> Result<Value, E> {
            Ok(Value::Int(i))
        }

        fn visit_u64<E: de::Error>(self, u: u64) -> Result<Value, E> {
            Ok(match i64::try_from(u) {
                Ok(i) => Value::Int(i),
                Err(_) => Value::Float(u as f64),
            })
        }

        fn visit_f64<E: de::Error>(self, x: f64) -> Result<Value, E> {
            Ok(Value::Float(x))
        }

        fn visit_str<E: de::Error>(self, s: &str) -> Result<Value, E> {
            Ok(Value::Str(s.to_owned()))
        }

        fn visit_string<E: de::Error>(self, s: String) -> Result<Value, E> {
            Ok(Value::Str(s))
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
            let mut items = Vec::with_capacity(seq.size_hint().unwrap_or(0));
            while let Some(item) = seq.next_element()? {
                items.push(item);
            }
            Ok(Value::List(items))
        }

        fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Value, A::Error> {
            let mut map = BTreeMap::new();
            while let Some((key, item)) = access.next_entry::<String, Value>()? {
                map.insert(key, item);
            }
            Ok(Value::Map(map))
        }
    }
}
