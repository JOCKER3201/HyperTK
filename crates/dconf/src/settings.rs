//! HyperTK, no upstream counterpart: typed settings (GSettings semantics on
//! a [`Client`]).

use std::fmt;
use std::io;
use std::rc::Rc;

use hypertk_gvariant::Variant;

use crate::client::Client;
use crate::engine::is_dir;
use crate::schema::{Schema, SchemaKey, key_accepts};

/// A settings error.
#[derive(Debug)]
pub enum SettingsError {
    /// The schema has no such key.
    NoKey(String),
    /// The value has the wrong type, is out of range or not a choice.
    Invalid(String),
    /// The key is locked.
    NotWritable(String),
    /// A relocatable schema needs a path, or the path is not a directory.
    Path(String),
    /// The write could not be queued.
    Io(io::Error),
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SettingsError::NoKey(k) => write!(f, "no key {k}"),
            SettingsError::Invalid(m) => write!(f, "invalid value: {m}"),
            SettingsError::NotWritable(k) => write!(f, "key {k} is not writable"),
            SettingsError::Path(m) => write!(f, "bad path: {m}"),
            SettingsError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for SettingsError {}

impl From<io::Error> for SettingsError {
    fn from(e: io::Error) -> SettingsError {
        SettingsError::Io(e)
    }
}

/// A schema at a path on a client (`GSettings`).
pub struct Settings {
    client: Rc<Client>,
    schema: Schema,
    path: String,
}

impl Settings {
    /// Settings of `schema` at its own path, or at `path` for relocatable
    /// schemas.
    pub fn new(
        client: Rc<Client>,
        schema: Schema,
        path: Option<&str>,
    ) -> Result<Settings, SettingsError> {
        let path = match (&schema.path, path) {
            (Some(own), None) => own.clone(),
            (Some(own), Some(given)) if own == given => own.clone(),
            (Some(own), Some(given)) => {
                return Err(SettingsError::Path(format!(
                    "schema {} has the path {own}, not {given}",
                    schema.id
                )));
            }
            (None, Some(given)) => given.to_owned(),
            (None, None) => {
                return Err(SettingsError::Path(format!(
                    "schema {} is relocatable and needs a path",
                    schema.id
                )));
            }
        };
        if !is_dir(&path) {
            return Err(SettingsError::Path(format!(
                "{path} is not a dconf directory"
            )));
        }
        Ok(Settings {
            client,
            schema,
            path,
        })
    }

    fn key(&self, key: &str) -> Result<&SchemaKey, SettingsError> {
        self.schema
            .key(key)
            .ok_or_else(|| SettingsError::NoKey(key.to_owned()))
    }

    fn full_path(&self, key: &str) -> String {
        format!("{}{key}", self.path)
    }

    /// The schema.
    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    /// The path (a directory).
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The effective value: the user's value when it has the key's type and
    /// passes its range and choices, else the default.
    pub fn get(&self, key: &str) -> Result<Variant, SettingsError> {
        let schema_key = self.key(key)?;
        match self.client.read(&self.full_path(key)) {
            Some(value) if key_accepts(schema_key, &value) => Ok(value),
            _ => self.default_value(key),
        }
    }

    /// The schema default (system database overrides applied).
    pub fn default_value(&self, key: &str) -> Result<Variant, SettingsError> {
        let schema_key = self.key(key)?;
        match self.client.read_default(&self.full_path(key)) {
            Some(value) if key_accepts(schema_key, &value) => Ok(value),
            _ => Ok(schema_key.default.clone()),
        }
    }

    /// The user's value, if set.
    pub fn user_value(&self, key: &str) -> Result<Option<Variant>, SettingsError> {
        let schema_key = self.key(key)?;
        Ok(self
            .client
            .read_user(&self.full_path(key))
            .filter(|value| key_accepts(schema_key, value)))
    }

    /// Writes a value after checking type, range and choices.
    pub fn set(&self, key: &str, value: Variant) -> Result<(), SettingsError> {
        let schema_key = self.key(key)?;
        if !key_accepts(schema_key, &value) {
            return Err(SettingsError::Invalid(format!(
                "{} is not a valid value of {key} (type {})",
                value.print(true),
                schema_key.value_type
            )));
        }
        if !self.is_writable(key) {
            return Err(SettingsError::NotWritable(key.to_owned()));
        }
        Ok(self.client.write(&self.full_path(key), Some(value))?)
    }

    /// Resets a key to its default.
    pub fn reset(&self, key: &str) -> Result<(), SettingsError> {
        self.key(key)?;
        if !self.is_writable(key) {
            return Err(SettingsError::NotWritable(key.to_owned()));
        }
        Ok(self.client.write(&self.full_path(key), None)?)
    }

    /// Whether the key can be written.
    pub fn is_writable(&self, key: &str) -> bool {
        self.schema.key(key).is_some() && self.client.is_writable(&self.full_path(key))
    }

    /// Whether `value` is valid for the key.
    pub fn range_check(&self, key: &str, value: &Variant) -> bool {
        self.schema
            .key(key)
            .is_some_and(|schema_key| key_accepts(schema_key, value))
    }

    fn typed<T>(
        &self,
        key: &str,
        convert: impl FnOnce(&Variant) -> Option<T>,
    ) -> Result<T, SettingsError> {
        let value = self.get(key)?;
        convert(&value).ok_or_else(|| {
            SettingsError::Invalid(format!("{key} has type {}", value.variant_type()))
        })
    }

    /// `b` keys.
    pub fn get_bool(&self, key: &str) -> Result<bool, SettingsError> {
        self.typed(key, |v| match v {
            Variant::Boolean(b) => Some(*b),
            _ => None,
        })
    }

    /// `i` keys.
    pub fn get_i32(&self, key: &str) -> Result<i32, SettingsError> {
        self.typed(key, |v| match v {
            Variant::Int32(i) => Some(*i),
            _ => None,
        })
    }

    /// `u` keys.
    pub fn get_u32(&self, key: &str) -> Result<u32, SettingsError> {
        self.typed(key, |v| match v {
            Variant::Uint32(u) => Some(*u),
            _ => None,
        })
    }

    /// `d` keys.
    pub fn get_f64(&self, key: &str) -> Result<f64, SettingsError> {
        self.typed(key, |v| match v {
            Variant::Double(d) => Some(*d),
            _ => None,
        })
    }

    /// `s` keys (and enum keys: the nick).
    pub fn get_string(&self, key: &str) -> Result<String, SettingsError> {
        self.typed(key, |v| match v {
            Variant::String(s) => Some(s.clone()),
            _ => None,
        })
    }

    /// `as` keys (and flags keys: the nicks).
    pub fn get_strv(&self, key: &str) -> Result<Vec<String>, SettingsError> {
        self.typed(key, |v| {
            v.as_strv()
                .filter(|_| v.variant_type().as_str() == "as")
                .map(|items| items.into_iter().map(str::to_owned).collect())
        })
    }

    /// Enum keys: the value of the nick.
    pub fn get_enum(&self, key: &str) -> Result<i32, SettingsError> {
        let schema_key = self.key(key)?;
        if schema_key.enum_id.is_none() {
            return Err(SettingsError::Invalid(format!("{key} is not an enum key")));
        }
        let nick = self.get_string(key)?;
        schema_key
            .enum_values
            .iter()
            .find(|(n, _)| *n == nick)
            .map(|(_, value)| *value)
            .ok_or_else(|| SettingsError::Invalid(format!("{nick:?} is not a nick of {key}")))
    }

    /// Whether `path` (a full dconf key from a [`crate::Change`]) belongs
    /// to this settings object; the key name if so.
    pub fn key_for_path<'a>(&self, path: &'a str) -> Option<&'a str> {
        let name = path.strip_prefix(self.path.as_str())?;
        self.schema.key(name).map(|_| name)
    }
}
