//! HyperTK, no upstream counterpart: the dconf backend of [`Setting`]
//! (feature `dconf`).
//!
//! A [`DconfKey`] is one key of a `hypertk_dconf::Settings` (a GSettings
//! schema at a path): reads give the effective value (`Settings::get`, the
//! default when the user value is missing or invalid), writes go through
//! `Settings::set`, and change notifications come from `App::watch_dconf`
//! on the schema's path (or, with [`Setting::with_watcher`], from the
//! caller).

use std::rc::Rc;

use hypertk_dconf::{Change, Settings, SettingsError};
use hypertk_gvariant::{FromVariant, ToVariant, Variant};

use super::{Provenance, Setting, SettingBackend, SettingError, Writability};
use crate::app::App;
use crate::reactive::Subscription;

/// Whether `change` concerns `path` (a key path; a changed directory
/// covers everything under it).
fn change_covers(change: &Change, path: &str) -> bool {
    change.full_paths().iter().any(|changed| {
        if changed.ends_with('/') {
            path.starts_with(changed.as_str())
        } else {
            changed == path
        }
    })
}

/// Reads `key` as `T` (no number conversions: the schema fixes the type).
fn read<T: FromVariant>(settings: &Settings, key: &str) -> Result<T, SettingsError> {
    let variant = settings.get(key)?;
    T::from_variant(&variant).ok_or_else(|| {
        SettingsError::Invalid(format!(
            "{key} has the type {}, which does not convert to {}",
            variant.variant_type().as_str(),
            std::any::type_name::<T>()
        ))
    })
}

/// One key of a dconf `Settings` as a [`SettingBackend`]; its
/// [`SettingBackend::watch`] uses the thread's [`App`] (`App::watch_dconf`).
pub struct DconfKey {
    settings: Rc<Settings>,
    key: String,
}

impl DconfKey {
    /// The key `key` of `settings` (fails on an unknown key).
    pub fn new(settings: Rc<Settings>, key: &str) -> Result<DconfKey, SettingsError> {
        settings.get(key)?;
        Ok(DconfKey {
            settings,
            key: key.to_owned(),
        })
    }

    /// The key's dconf path.
    pub fn path(&self) -> String {
        format!("{}{}", self.settings.path(), self.key)
    }

    /// The schema's settings.
    pub fn settings(&self) -> &Rc<Settings> {
        &self.settings
    }
}

impl SettingBackend for DconfKey {
    fn key_name(&self) -> String {
        self.key.clone()
    }

    fn get(&self) -> Result<Variant, SettingError> {
        Ok(self.settings.get(&self.key)?)
    }

    fn set(&self, value: &Variant) -> Result<(), SettingError> {
        Ok(self.settings.set(&self.key, value.clone())?)
    }

    fn reset(&self) -> Result<(), SettingError> {
        Ok(self.settings.reset(&self.key)?)
    }

    fn writability(&self) -> Writability {
        if self.settings.is_writable(&self.key) {
            Writability::Writable
        } else {
            Writability::Locked(format!("{} is locked in dconf", self.path()))
        }
    }

    fn provenance(&self) -> Provenance {
        match self.settings.user_value(&self.key) {
            Ok(Some(_)) => Provenance::Dconf,
            _ => Provenance::Builtin,
        }
    }

    fn watch(&self, on_change: Rc<dyn Fn()>) -> Subscription {
        let dir = self.settings.path().to_owned();
        let Some(app) = App::current() else {
            log::warn!(
                "Setting: no App on this thread; external changes of {dir} are not followed"
            );
            return Subscription::empty();
        };
        let path = self.path();
        match app.watch_dconf(&dir, move |change| {
            if change_covers(change, &path) {
                on_change();
            }
        }) {
            Ok(subscription) => subscription,
            Err(e) => {
                log::warn!("Setting: cannot watch {dir}: {e}");
                Subscription::empty()
            }
        }
    }
}

impl<T: ToVariant + FromVariant + Clone + PartialEq + 'static> Setting<T> {
    /// Binds `key` of `settings` (fails on an unknown key or a type that
    /// does not convert); external changes come from `App::watch_dconf`.
    pub fn new(settings: Rc<Settings>, key: &str) -> Result<Setting<T>, SettingsError> {
        let value: T = read(&settings, key)?;
        let backend = Rc::new(DconfKey::new(settings, key)?);
        let watcher = backend.clone();
        Ok(Setting::bind(backend, value, move |handler| {
            watcher.watch(handler)
        }))
    }

    /// Binds `key` of `settings` like [`Setting::new`], with the change
    /// notifications from `watch`: it gets the schema's path (a dconf
    /// directory) and a handler to call with every change under it, and
    /// returns what keeps the watch (dropped with the last handle). For
    /// programs or tests that dispatch a dconf client themselves.
    pub fn with_watcher(
        settings: Rc<Settings>,
        key: &str,
        watch: impl FnOnce(&str, Rc<dyn Fn(&Change)>) -> Subscription,
    ) -> Result<Setting<T>, SettingsError> {
        let value: T = read(&settings, key)?;
        let backend = Rc::new(DconfKey::new(settings.clone(), key)?);
        let path = backend.path();
        Ok(Setting::bind(backend, value, move |handler| {
            let handler: Rc<dyn Fn(&Change)> = Rc::new(move |change: &Change| {
                if change_covers(change, &path) {
                    handler();
                }
            });
            watch(settings.path(), handler)
        }))
    }
}
