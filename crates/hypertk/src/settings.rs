//! HyperTK, no upstream counterpart: settings as props (ARCHITECTURE.md
//! section 13). Group A (tk-items); generalised over backends for the Lua
//! settings files.
//!
//! A [`Setting<T>`] binds one key of a settings backend to a `Prop<T>`:
//! - creation reads the effective value ([`SettingBackend::get`]) and
//!   watches the key ([`SettingBackend::watch`]);
//! - a change notification re-reads the key and sets the prop without
//!   writing back;
//! - every other change of the prop (a `set`, or a binding's new value)
//!   writes the key ([`SettingBackend::set`]); a rejected write (type,
//!   range, a locked key) logs `log::warn!` and puts the prop back to the
//!   key's value.
//!
//! Values cross the backend as GVariants, converted with
//! `hypertk_gvariant::{ToVariant, FromVariant}`; a key whose value does not
//! convert to `T` is an error at creation. Integers and doubles convert
//! between GVariant's number types when the value fits (a key typed `i` can
//! back a `Setting<u32>`), also inside arrays, dictionaries and tuples.
//!
//! Two backends:
//! - [`LuaSettings`] (module [`lua`]): a program's layered Lua settings file
//!   (`hyper-shell.lua`, `hyperde.lua`) and its machine-written state file,
//!   evaluated once per generation and shared by every setting of the
//!   program; writes of settings go through [`writer::DataFileWriter`],
//!   writes of state keys through the state file;
//! - dconf (feature `dconf`, on by default; module `dconf`): a key of a
//!   `hypertk_dconf::Settings` (a GSettings schema at a path), with the
//!   constructors [`Setting::new`] and [`Setting::with_watcher`].
//!
//! Without an [`App`](crate::App) (or before `App::watch_dconf` works) a
//! dconf setting created with [`Setting::new`] does not see external changes
//! (logged once); [`Setting::with_watcher`] takes the change source from the
//! caller instead. A Lua setting follows external changes once its
//! [`LuaSettings`] is attached to an event loop ([`LuaSettings::attach`],
//! or `App::lua_settings`, which attaches it to the app's loop).

use std::cell::Cell;
use std::fmt;
use std::path::PathBuf;
use std::rc::Rc;

use hypertk_gvariant::{FromVariant, ToVariant, Variant, VariantType};
use hypertk_luaconf::plan::LayerKind;
use hypertk_luaconf::value::KeyPath;

use crate::reactive::{Prop, Subscription};

#[cfg(feature = "dconf")]
mod dconf;
pub mod lua;
pub mod writer;

#[cfg(feature = "dconf")]
pub use dconf::DconfKey;
pub use lua::{
    LuaKey, LuaSettings, LuaSettingsOptions, main_override_from_env, main_override_from_vars,
};

/// Whether a key can be written, and why not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Writability {
    /// Writes go through.
    Writable,
    /// Writes are refused; the reason is meant for people ("Set by code in
    /// hyper-shell.lua.d/20-x.lua:12", "safe mode: ...").
    Locked(String),
}

impl Writability {
    /// Whether writes go through.
    pub fn is_writable(&self) -> bool {
        matches!(self, Writability::Writable)
    }

    /// The reason of a lock.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Writability::Writable => None,
            Writability::Locked(reason) => Some(reason),
        }
    }
}

/// Where a key's effective value comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum Provenance {
    /// The built-in default (the catalogue's or the schema's).
    Builtin,
    /// A settings file: the planned path (as discovered, or the helper's
    /// real path for a helper's write), the line of the call and the layer.
    File {
        /// The file.
        path: PathBuf,
        /// The line Lua records for the call.
        line: Option<u32>,
        /// The layer (defaults, mode defaults, module, main).
        layer: LayerKind,
    },
    /// The machine-written state file.
    StateFile {
        /// The state file.
        path: PathBuf,
    },
    /// A user value in dconf.
    Dconf,
}

/// An error of a setting or of a settings backend.
#[derive(Debug)]
pub enum SettingError {
    /// The backend has no such key.
    UnknownKey(String),
    /// A value does not fit the key's type (or does not convert to the
    /// prop's type).
    Type(String),
    /// The key cannot be written.
    Locked {
        /// The key.
        key: String,
        /// Why (as [`Writability::Locked`] gives it).
        reason: String,
    },
    /// The file changed on disk between reading and writing, also after a
    /// second resolution; nothing was written.
    Conflict {
        /// The file as people read it (relative to the configuration
        /// directory when inside it).
        file: String,
    },
    /// A write failed (the message names the file).
    Write(String),
    /// The settings cannot be opened (no home directory, an invalid
    /// `HYPERDE_*_DIR`).
    Unavailable(String),
    /// dconf.
    #[cfg(feature = "dconf")]
    Dconf(hypertk_dconf::SettingsError),
}

impl fmt::Display for SettingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SettingError::UnknownKey(key) => write!(f, "unknown setting '{key}'"),
            SettingError::Type(message) => f.write_str(message),
            SettingError::Locked { key, reason } => write!(f, "{key} cannot be changed: {reason}"),
            SettingError::Conflict { file } => {
                write!(f, "{file} changed on disk; your change was not saved")
            }
            SettingError::Write(message) => f.write_str(message),
            SettingError::Unavailable(message) => {
                write!(f, "settings are not available: {message}")
            }
            #[cfg(feature = "dconf")]
            SettingError::Dconf(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for SettingError {}

#[cfg(feature = "dconf")]
impl From<hypertk_dconf::SettingsError> for SettingError {
    fn from(e: hypertk_dconf::SettingsError) -> SettingError {
        SettingError::Dconf(e)
    }
}

/// One key of a settings store, as a [`Setting`] uses it. Main-thread and
/// object-safe; a backend value is bound to one key.
pub trait SettingBackend {
    /// The key's name for messages ("dark_mode", "/org/hyperde/shell/dark-mode").
    fn key_name(&self) -> String;
    /// The effective value, typed by the key.
    fn get(&self) -> Result<Variant, SettingError>;
    /// Writes `value` (converted to the key's type).
    fn set(&self, value: &Variant) -> Result<(), SettingError>;
    /// Resets the key to what applies without the user's value (a Lua
    /// file's winning literal removed, dconf's user value reset).
    fn reset(&self) -> Result<(), SettingError>;
    /// Whether [`SettingBackend::set`] can succeed, with the reason when not.
    fn writability(&self) -> Writability;
    /// Where the effective value comes from.
    fn provenance(&self) -> Provenance;
    /// Calls `on_change` after every change of the key's value (or of its
    /// provenance) made outside [`SettingBackend::set`] or by it; dropping
    /// the subscription stops the notifications.
    fn watch(&self, on_change: Rc<dyn Fn()>) -> Subscription;
}

/// A settings key as a prop. Cheap to clone; the binding to the key lives
/// while a handle exists.
pub struct Setting<T: 'static> {
    prop: Prop<T>,
    inner: Rc<SettingInner>,
}

/// The binding of a prop to a key (alive while a handle exists).
struct SettingInner {
    backend: Rc<dyn SettingBackend>,
    _subscriptions: Vec<Subscription>,
}

impl<T: 'static> Clone for Setting<T> {
    fn clone(&self) -> Self {
        Setting {
            prop: self.prop.clone(),
            inner: self.inner.clone(),
        }
    }
}

/// Converts `variant` to `ty` where only the number types differ (the
/// value must fit): integers to every integer type and to doubles, through
/// arrays, dictionary entries, tuples, maybes and variant boxes. `None`
/// when the shapes differ or a value does not fit.
pub fn coerce_variant(variant: &Variant, ty: &VariantType) -> Option<Variant> {
    if variant.variant_type() == *ty {
        return Some(variant.clone());
    }
    let code = ty.as_str();
    let integer = || -> Option<i128> {
        match variant {
            Variant::Byte(v) => Some(i128::from(*v)),
            Variant::Int16(v) => Some(i128::from(*v)),
            Variant::Uint16(v) => Some(i128::from(*v)),
            Variant::Int32(v) => Some(i128::from(*v)),
            Variant::Uint32(v) => Some(i128::from(*v)),
            Variant::Int64(v) => Some(i128::from(*v)),
            Variant::Uint64(v) => Some(i128::from(*v)),
            _ => None,
        }
    };
    match code {
        "y" => integer()
            .and_then(|v| u8::try_from(v).ok())
            .map(Variant::Byte),
        "n" => integer()
            .and_then(|v| i16::try_from(v).ok())
            .map(Variant::Int16),
        "q" => integer()
            .and_then(|v| u16::try_from(v).ok())
            .map(Variant::Uint16),
        "i" => integer()
            .and_then(|v| i32::try_from(v).ok())
            .map(Variant::Int32),
        "u" => integer()
            .and_then(|v| u32::try_from(v).ok())
            .map(Variant::Uint32),
        "x" => integer()
            .and_then(|v| i64::try_from(v).ok())
            .map(Variant::Int64),
        "t" => integer()
            .and_then(|v| u64::try_from(v).ok())
            .map(Variant::Uint64),
        // Integers of up to 53 bits are exact doubles.
        "d" => integer()
            .filter(|v| v.unsigned_abs() <= 1 << 53)
            .map(|v| Variant::Double(v as f64)),
        "v" => Some(Variant::Variant(Box::new(variant.clone()))),
        _ => {
            let element = ty.element();
            match (variant, code.as_bytes().first()) {
                (Variant::Variant(inner), _) => coerce_variant(inner, ty),
                (Variant::Array(_, items), Some(b'a')) => {
                    let element = element?;
                    let items = items
                        .iter()
                        .map(|item| coerce_variant(item, &element))
                        .collect::<Option<Vec<_>>>()?;
                    Some(Variant::Array(element, items))
                }
                (Variant::Maybe(_, value), Some(b'm')) => {
                    let element = element?;
                    let value = match value {
                        Some(value) => Some(Box::new(coerce_variant(value, &element)?)),
                        None => None,
                    };
                    Some(Variant::Maybe(element, value))
                }
                (Variant::Tuple(items), Some(b'(')) => {
                    let types = ty.items()?;
                    if types.len() != items.len() {
                        return None;
                    }
                    let items = items
                        .iter()
                        .zip(&types)
                        .map(|(item, ty)| coerce_variant(item, ty))
                        .collect::<Option<Vec<_>>>()?;
                    Some(Variant::Tuple(items))
                }
                (Variant::DictEntry(key, value), Some(b'{')) => {
                    let types = ty.items()?;
                    let [key_type, value_type] = types.as_slice() else {
                        return None;
                    };
                    Some(Variant::DictEntry(
                        Box::new(coerce_variant(key, key_type)?),
                        Box::new(coerce_variant(value, value_type)?),
                    ))
                }
                _ => None,
            }
        }
    }
}

/// Converts a backend's value to `T` (with [`coerce_variant`] when the
/// number types differ).
fn convert<T: ToVariant + FromVariant>(variant: &Variant, key: &str) -> Result<T, SettingError> {
    T::from_variant(variant)
        .or_else(|| coerce_variant(variant, &T::static_type()).and_then(|v| T::from_variant(&v)))
        .ok_or_else(|| {
            SettingError::Type(format!(
                "{key} has the type {}, which does not convert to {}",
                variant.variant_type().as_str(),
                std::any::type_name::<T>()
            ))
        })
}

/// Reads the backend's key as `T`.
fn read<T: ToVariant + FromVariant>(backend: &dyn SettingBackend) -> Result<T, SettingError> {
    convert(&backend.get()?, &backend.key_name())
}

impl<T: ToVariant + FromVariant + Clone + PartialEq + 'static> Setting<T> {
    /// Binds the key of `backend` (fails when the key cannot be read or its
    /// value does not convert to `T`); change notifications come from
    /// [`SettingBackend::watch`].
    pub fn with_backend(backend: Rc<dyn SettingBackend>) -> Result<Setting<T>, SettingError> {
        let value: T = read(&*backend)?;
        let watcher = backend.clone();
        Ok(Setting::bind(backend, value, move |handler| {
            watcher.watch(handler)
        }))
    }

    /// Binds `key` of a program's Lua settings (a setting of its file or a
    /// key of its state file). Fails on a key the catalogue does not know or
    /// a type that does not convert.
    pub fn lua(source: &LuaSettings, key: &KeyPath) -> Result<Setting<T>, SettingError> {
        Setting::with_backend(Rc::new(LuaKey::new(source, key)?))
    }

    /// [`Setting::lua`] with a dotted key ("idle.dim_ac"; no map keys).
    pub fn lua_dotted(source: &LuaSettings, key: &str) -> Result<Setting<T>, SettingError> {
        Setting::lua(source, &KeyPath::parse_dotted(key))
    }

    /// The binding: `initial` is the key's value, `watch` subscribes the
    /// change handler.
    fn bind(
        backend: Rc<dyn SettingBackend>,
        initial: T,
        watch: impl FnOnce(Rc<dyn Fn()>) -> Subscription,
    ) -> Setting<T> {
        let prop = Prop::new(initial);
        let applying = Rc::new(Cell::new(false));

        // External changes: re-read and set without writing back.
        let handler: Rc<dyn Fn()> = {
            let (weak, backend, applying) = (prop.downgrade(), backend.clone(), applying.clone());
            Rc::new(move || {
                let Some(prop) = weak.upgrade() else {
                    return;
                };
                match read::<T>(&*backend) {
                    Ok(value) => {
                        applying.set(true);
                        prop.set(value);
                        applying.set(false);
                    }
                    Err(e) => log::warn!("Setting {}: {e}", backend.key_name()),
                }
            })
        };
        let watch_subscription = watch(handler);

        // Every other change of the prop writes the key.
        let write_subscription = {
            let (weak, backend, applying) = (prop.downgrade(), backend.clone(), applying.clone());
            prop.on_change(move |value: &T| {
                // An external change set the prop: nothing to write back
                // (the check also holds when the change was batched).
                if applying.get() || read::<T>(&*backend).is_ok_and(|key| key == *value) {
                    return;
                }
                if let Err(e) = backend.set(&value.to_variant()) {
                    log::warn!("Setting {}: write rejected: {e}", backend.key_name());
                    if let (Some(prop), Ok(value)) = (weak.upgrade(), read::<T>(&*backend)) {
                        applying.set(true);
                        prop.set(value);
                        applying.set(false);
                    }
                }
            })
        };
        Setting {
            prop,
            inner: Rc::new(SettingInner {
                backend,
                _subscriptions: vec![watch_subscription, write_subscription],
            }),
        }
    }

    /// The prop (writing it writes the key).
    pub fn prop(&self) -> &Prop<T> {
        &self.prop
    }

    /// The value (tracked).
    pub fn get(&self) -> T {
        self.prop.get()
    }

    /// Writes the key (through the prop).
    pub fn set(&self, value: T) {
        self.prop.set(value);
    }

    /// Resets the key to what applies without the user's value (the prop
    /// follows the change notification).
    pub fn reset(&self) -> Result<(), SettingError> {
        self.inner.backend.reset()
    }

    /// Whether the key can be written.
    pub fn is_writable(&self) -> bool {
        self.inner.backend.writability().is_writable()
    }

    /// Whether the key can be written, with the reason when not.
    pub fn writability(&self) -> Writability {
        self.inner.backend.writability()
    }

    /// Where the key's value comes from.
    pub fn provenance(&self) -> Provenance {
        self.inner.backend.provenance()
    }

    /// The backend.
    pub fn backend(&self) -> &Rc<dyn SettingBackend> {
        &self.inner.backend
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ty(text: &str) -> VariantType {
        VariantType::new(text).unwrap()
    }

    #[test]
    fn integers_convert_when_they_fit() {
        assert_eq!(
            coerce_variant(&Variant::Int32(6500), &ty("u")),
            Some(Variant::Uint32(6500))
        );
        assert_eq!(coerce_variant(&Variant::Int32(-1), &ty("u")), None);
        assert_eq!(
            coerce_variant(&Variant::Int64(3), &ty("d")),
            Some(Variant::Double(3.0))
        );
        assert_eq!(coerce_variant(&Variant::Boolean(true), &ty("s")), None);
    }

    #[test]
    fn containers_convert_item_by_item() {
        let map = Variant::Array(
            ty("{si}"),
            vec![Variant::DictEntry(
                Box::new(Variant::String("a".into())),
                Box::new(Variant::Int32(7)),
            )],
        );
        assert_eq!(
            coerce_variant(&map, &ty("a{sx}")),
            Some(Variant::Array(
                ty("{sx}"),
                vec![Variant::DictEntry(
                    Box::new(Variant::String("a".into())),
                    Box::new(Variant::Int64(7)),
                )],
            ))
        );
        let tuple = Variant::Tuple(vec![Variant::Int32(1), Variant::Double(2.0)]);
        assert_eq!(
            coerce_variant(&tuple, &ty("(dd)")),
            Some(Variant::Tuple(vec![
                Variant::Double(1.0),
                Variant::Double(2.0)
            ]))
        );
        assert_eq!(coerce_variant(&tuple, &ty("(d)")), None);
    }

    #[test]
    fn convert_reports_the_types() {
        let error = convert::<String>(&Variant::Boolean(true), "dark_mode").unwrap_err();
        assert!(
            error.to_string().contains("dark_mode has the type b"),
            "{error}"
        );
        assert_eq!(convert::<u32>(&Variant::Int32(5), "k").unwrap(), 5);
    }

    #[test]
    fn writability_reason() {
        assert!(Writability::Writable.is_writable());
        let locked = Writability::Locked("safe mode".into());
        assert_eq!(locked.reason(), Some("safe mode"));
        assert!(!locked.is_writable());
    }
}
