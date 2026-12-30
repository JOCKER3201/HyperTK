//! The keys a program knows: types, built-in defaults and metadata. HyperTK,
//! no upstream counterpart.
//!
//! A catalogue holds leaf keys. A path segment written `"*"` is a map
//! position: `notifications.apps.*.enable` describes
//! `notifications.apps["org.example.App"].enable` for every app id.
//! [`Catalogue::check`] validates a value against its key's type and returns
//! the normalised value:
//! - an `Int` accepts a float with an integral value and returns the integer;
//! - a `Double` accepts an integer and returns the float;
//! - `Array`, `Tuple`, `Struct` and `Map` are checked recursively; an empty
//!   table (which Lua cannot tell from an empty list) is accepted as an
//!   empty `Array` or `Tuple`;
//! - a `Struct` accepts a subset of its fields; unknown fields are errors;
//! - `Any` accepts everything as is (the program's own parser checks it).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use crate::value::{KeyPath, Value};

/// The type of a key's value.
#[derive(Clone, Debug, PartialEq)]
pub enum ValueType {
    /// A boolean.
    Bool,
    /// An integer in `min..=max`.
    Int {
        /// The smallest allowed value.
        min: i64,
        /// The largest allowed value.
        max: i64,
    },
    /// A number in `min..=max`.
    Double {
        /// The smallest allowed value.
        min: f64,
        /// The largest allowed value.
        max: f64,
    },
    /// A string.
    Str,
    /// One of these strings.
    Enum(Vec<String>),
    /// A list of values of one type.
    Array(Box<ValueType>),
    /// A list of exactly these types.
    Tuple(Vec<ValueType>),
    /// A table with these named fields (each optional).
    Struct(Vec<(String, ValueType)>),
    /// Dynamic string keys (notifications.apps).
    Map(Box<ValueType>),
    /// Checked by the program's own parser (HyperWM colours, gradients, gaps).
    Any,
}

/// When a change applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Apply {
    /// At the next generation.
    Live,
    /// At the next login.
    NextLogin,
}

/// Where a key is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Storage {
    /// In the settings files.
    Setting,
    /// In the machine-written state file.
    State,
}

/// How unknown keys are treated by the evaluator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strictness {
    /// Unknown keys are errors.
    Strict,
    /// Unknown keys are ignored (readers of a part of a file).
    Lenient,
}

/// One key of a catalogue.
#[derive(Clone, Debug)]
pub struct KeyDesc {
    /// Map positions written as "*": notifications.apps.*.enable
    pub path: KeyPath,
    /// The value's type.
    pub ty: ValueType,
    /// The built-in default.
    pub default: Value,
    /// One line.
    pub summary: String,
    /// More text.
    pub description: String,
    /// When a change applies.
    pub apply: Apply,
    /// Where the key is kept.
    pub storage: Storage,
    /// Old dconf id (settings-app KeyRef / migration).
    pub legacy_id: Option<String>,
    /// Never written to a Lua file.
    pub secret: bool,
    /// GNOME dconf key fed by the bridge (shell only).
    pub bridge: Option<String>,
}

/// Send + Sync; usually held as `Arc<Catalogue>`.
#[derive(Clone, Debug)]
pub struct Catalogue {
    keys: Vec<KeyDesc>,
    /// Keys without map positions, by path.
    exact: HashMap<KeyPath, usize>,
    /// Keys with at least one "*" segment.
    wildcard: Vec<usize>,
    /// Proper prefixes of the keys without map positions.
    sections: HashSet<KeyPath>,
    legacy: HashMap<String, usize>,
    strictness: Strictness,
}

const WILDCARD: &str = "*";

impl Catalogue {
    /// Validates: unique paths, unique legacy ids, no key below another key,
    /// and defaults that pass their own type (they are stored normalised).
    pub fn new(
        mut keys: Vec<KeyDesc>,
        strictness: Strictness,
    ) -> Result<Catalogue, CatalogueError> {
        let mut exact = HashMap::new();
        let mut wildcard = Vec::new();
        let mut sections = HashSet::new();
        let mut legacy = HashMap::new();
        let mut seen = HashSet::new();
        for (index, key) in keys.iter_mut().enumerate() {
            if key.path.0.is_empty() {
                return Err(CatalogueError::new("a key has an empty path"));
            }
            if !seen.insert(key.path.clone()) {
                return Err(CatalogueError::new(format!("duplicate key '{}'", key.path)));
            }
            match check_type(&key.ty, &key.default) {
                Ok(normalised) => key.default = normalised,
                Err(message) => {
                    return Err(CatalogueError::new(format!(
                        "the default of '{}' does not pass its type: {message}",
                        key.path
                    )));
                }
            }
            if let Some(id) = &key.legacy_id
                && legacy.insert(id.clone(), index).is_some()
            {
                return Err(CatalogueError::new(format!("duplicate legacy id '{id}'")));
            }
            if key.path.0.iter().any(|segment| segment == WILDCARD) {
                wildcard.push(index);
            } else {
                exact.insert(key.path.clone(), index);
                for len in 1..key.path.0.len() {
                    sections.insert(KeyPath(key.path.0[..len].to_vec()));
                }
            }
        }
        let catalogue = Catalogue {
            keys,
            exact,
            wildcard,
            sections,
            legacy,
            strictness,
        };
        for key in &catalogue.keys {
            if catalogue.is_section(&key.path) {
                return Err(CatalogueError::new(format!(
                    "'{}' is both a key and a section of other keys",
                    key.path
                )));
            }
        }
        Ok(catalogue)
    }

    /// Resolves map positions: an exact key first, else the matching key
    /// with "*" segments that has the most literal segments.
    pub fn get(&self, path: &KeyPath) -> Option<&KeyDesc> {
        if let Some(&index) = self.exact.get(path) {
            return Some(&self.keys[index]);
        }
        self.wildcard
            .iter()
            .map(|&index| &self.keys[index])
            .filter(|key| key.path.0.len() == path.0.len() && segments_match(&key.path.0, &path.0))
            .max_by_key(|key| key.path.0.iter().filter(|s| *s != WILDCARD).count())
    }

    /// The key whose `legacy_id` is `id`.
    pub fn by_legacy_id(&self, id: &str) -> Option<&KeyDesc> {
        self.legacy.get(id).map(|&index| &self.keys[index])
    }

    /// Stop recursing into a constructor here: true unless the path is a
    /// section (a proper prefix of a key). Unknown paths are leaves, so that
    /// an unknown key is reported where it starts.
    pub fn is_leaf(&self, path: &KeyPath) -> bool {
        !self.is_section(path)
    }

    /// True when `path` is a proper prefix of a key (the root included).
    fn is_section(&self, path: &KeyPath) -> bool {
        if path.0.is_empty() {
            return !self.keys.is_empty();
        }
        if self.sections.contains(path) {
            return true;
        }
        self.wildcard.iter().any(|&index| {
            let key = &self.keys[index].path.0;
            key.len() > path.0.len() && segments_match(&key[..path.0.len()], &path.0)
        })
    }

    /// Type, range and choices; returns the normalised value or the message
    /// (`unknown config key 'a.b'` or `error setting 'a.b': <reason>`).
    pub fn check(&self, path: &KeyPath, v: &Value) -> Result<Value, String> {
        let Some(key) = self.get(path) else {
            return Err(format!("unknown config key '{path}'"));
        };
        check_type(&key.ty, v).map_err(|reason| format!("error setting '{path}': {reason}"))
    }

    /// Every key, in catalogue order.
    pub fn keys(&self) -> impl Iterator<Item = &KeyDesc> {
        self.keys.iter()
    }

    /// How the evaluator treats unknown keys.
    pub fn strictness(&self) -> Strictness {
        self.strictness
    }
}

/// Segment-wise equality where a pattern segment "*" matches anything.
fn segments_match(pattern: &[String], path: &[String]) -> bool {
    pattern.len() == path.len()
        && pattern
            .iter()
            .zip(path)
            .all(|(p, s)| p == WILDCARD || p == s)
}

/// Checks `v` against `ty`; returns the normalised value or the reason.
pub(crate) fn check_type(ty: &ValueType, v: &Value) -> Result<Value, String> {
    if matches!(ty, ValueType::Any) {
        return Ok(v.clone());
    }
    if matches!(v, Value::Function(_)) {
        return Err("a Lua function is not allowed here".to_owned());
    }
    match ty {
        ValueType::Any => Ok(v.clone()),
        ValueType::Bool => match v {
            Value::Bool(_) => Ok(v.clone()),
            other => Err(expected("a boolean", other)),
        },
        ValueType::Int { min, max } => {
            let i = match v {
                Value::Int(i) => *i,
                Value::Float(x)
                    if x.fract() == 0.0 && *x >= -(2f64.powi(63)) && *x < 2f64.powi(63) =>
                {
                    *x as i64
                }
                Value::Float(x) => return Err(format!("{x} is not an integer")),
                other => return Err(expected("an integer", other)),
            };
            if i < *min || i > *max {
                return Err(format!("{i} is out of range [{min}, {max}]"));
            }
            Ok(Value::Int(i))
        }
        ValueType::Double { min, max } => {
            let x = match v {
                Value::Float(x) => *x,
                Value::Int(i) => *i as f64,
                other => return Err(expected("a number", other)),
            };
            if !(x >= *min && x <= *max) {
                return Err(format!("{x} is out of range [{min}, {max}]"));
            }
            Ok(Value::Float(x))
        }
        ValueType::Str => match v {
            Value::Str(_) => Ok(v.clone()),
            other => Err(expected("a string", other)),
        },
        ValueType::Enum(choices) => match v {
            Value::Str(s) if choices.iter().any(|c| c == s) => Ok(v.clone()),
            Value::Str(s) => Err(format!("'{s}' is not one of: {}", choices.join(", "))),
            other => Err(expected("a string", other)),
        },
        ValueType::Array(inner) => match v {
            Value::List(items) => items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    check_type(inner, item).map_err(|e| format!("item {}: {e}", index + 1))
                })
                .collect::<Result<Vec<_>, _>>()
                .map(Value::List),
            Value::Map(map) if map.is_empty() => Ok(Value::List(Vec::new())),
            other => Err(expected("a list", other)),
        },
        ValueType::Tuple(types) => {
            let items: &[Value] = match v {
                Value::List(items) => items,
                Value::Map(map) if map.is_empty() => &[],
                other => return Err(expected("a list", other)),
            };
            if items.len() != types.len() {
                return Err(format!(
                    "expected a list of {} items, got {}",
                    types.len(),
                    items.len()
                ));
            }
            types
                .iter()
                .zip(items)
                .enumerate()
                .map(|(index, (ty, item))| {
                    check_type(ty, item).map_err(|e| format!("item {}: {e}", index + 1))
                })
                .collect::<Result<Vec<_>, _>>()
                .map(Value::List)
        }
        ValueType::Struct(fields) => match v {
            Value::Map(map) => {
                let mut out = BTreeMap::new();
                for (name, item) in map {
                    let Some((_, ty)) = fields.iter().find(|(field, _)| field == name) else {
                        return Err(format!("unknown field '{name}'"));
                    };
                    out.insert(
                        name.clone(),
                        check_type(ty, item).map_err(|e| format!("{name}: {e}"))?,
                    );
                }
                Ok(Value::Map(out))
            }
            Value::List(items) if items.is_empty() => Ok(Value::Map(BTreeMap::new())),
            other => Err(expected("a table", other)),
        },
        ValueType::Map(inner) => match v {
            Value::Map(map) => {
                let mut out = BTreeMap::new();
                for (name, item) in map {
                    out.insert(
                        name.clone(),
                        check_type(inner, item).map_err(|e| format!("{name}: {e}"))?,
                    );
                }
                Ok(Value::Map(out))
            }
            Value::List(items) if items.is_empty() => Ok(Value::Map(BTreeMap::new())),
            other => Err(expected("a table", other)),
        },
    }
}

fn expected(what: &str, got: &Value) -> String {
    format!("expected {what}, got {}", got.type_name())
}

/// A catalogue that cannot be built.
#[derive(Debug)]
pub struct CatalogueError {
    /// What is wrong.
    pub message: String,
}

impl CatalogueError {
    fn new(message: impl Into<String>) -> CatalogueError {
        CatalogueError {
            message: message.into(),
        }
    }
}

impl fmt::Display for CatalogueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CatalogueError {}
