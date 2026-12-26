//! HyperTK, no upstream counterpart: dconf keys as props (ARCHITECTURE.md
//! section 13). Group A (tk-items).
//!
//! A [`Setting<T>`] binds one key of a `hypertk_dconf::Settings` (a
//! GSettings schema at a path) to a `Prop<T>`:
//! - creation reads the effective value (`Settings::get`, the default when
//!   the user value is missing or invalid) and watches the schema's path
//!   through `App::watch_dconf`;
//! - a change notification for the key re-reads it and sets the prop
//!   without writing back;
//! - every other change of the prop (a `set`, or a binding's new value)
//!   writes the key (`Settings::set`); a rejected write (type, range,
//!   lock) logs `log::warn!` and puts the prop back to the key's value.
//!
//! Values convert with `hypertk_gvariant::{ToVariant, FromVariant}`; a key
//! whose type does not convert to `T` is an error at creation.
//!
//! Without an [`App`] (or before `App::watch_dconf` works) a setting
//! created with [`Setting::new`] does not see external changes (logged
//! once); [`Setting::with_watcher`] takes the change source from the
//! caller instead.

use std::cell::Cell;
use std::rc::Rc;

use hypertk_dconf::{Change, Settings, SettingsError};
use hypertk_gvariant::{FromVariant, ToVariant};

use crate::app::App;
use crate::reactive::{Prop, Subscription};

/// A dconf key as a prop. Cheap to clone; the binding to the key lives
/// while a handle exists.
pub struct Setting<T: 'static> {
    prop: Prop<T>,
    inner: Rc<SettingInner>,
}

/// The binding of a prop to a key (alive while a handle exists).
struct SettingInner {
    settings: Rc<Settings>,
    key: String,
    _subscriptions: Vec<Subscription>,
}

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

/// Reads `key` as `T`.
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

impl<T: 'static> Clone for Setting<T> {
    fn clone(&self) -> Self {
        Setting {
            prop: self.prop.clone(),
            inner: self.inner.clone(),
        }
    }
}

impl<T: ToVariant + FromVariant + Clone + PartialEq + 'static> Setting<T> {
    /// Binds `key` of `settings` (fails on an unknown key or a type that
    /// does not convert).
    pub fn new(settings: Rc<Settings>, key: &str) -> Result<Setting<T>, SettingsError> {
        Setting::with_watcher(settings, key, |dir, handler| {
            let Some(app) = App::current() else {
                log::warn!(
                    "Setting: no App on this thread; external changes of {dir} are not followed"
                );
                return Subscription::empty();
            };
            match app.watch_dconf(dir, move |change| handler(change)) {
                Ok(subscription) => subscription,
                Err(e) => {
                    log::warn!("Setting: cannot watch {dir}: {e}");
                    Subscription::empty()
                }
            }
        })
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
        let prop = Prop::new(value);
        let applying = Rc::new(Cell::new(false));
        let path = format!("{}{key}", settings.path());

        // External changes: re-read and set without writing back.
        let handler: Rc<dyn Fn(&Change)> = {
            let (weak, settings, key, applying) = (
                prop.downgrade(),
                settings.clone(),
                key.to_owned(),
                applying.clone(),
            );
            Rc::new(move |change: &Change| {
                if !change_covers(change, &path) {
                    return;
                }
                let Some(prop) = weak.upgrade() else {
                    return;
                };
                match read::<T>(&settings, &key) {
                    Ok(value) => {
                        applying.set(true);
                        prop.set(value);
                        applying.set(false);
                    }
                    Err(e) => log::warn!("Setting {key}: {e}"),
                }
            })
        };
        let watch_subscription = watch(settings.path(), handler);

        // Every other change of the prop writes the key.
        let write_subscription = {
            let (weak, settings, key, applying) = (
                prop.downgrade(),
                settings.clone(),
                key.to_owned(),
                applying.clone(),
            );
            prop.on_change(move |value: &T| {
                // An external change set the prop: nothing to write back
                // (the check also holds when the change was batched).
                if applying.get() || read::<T>(&settings, &key).is_ok_and(|key| key == *value) {
                    return;
                }
                if let Err(e) = settings.set(&key, value.to_variant()) {
                    log::warn!("Setting {key}: write rejected: {e}");
                    if let (Some(prop), Ok(value)) = (weak.upgrade(), read::<T>(&settings, &key)) {
                        applying.set(true);
                        prop.set(value);
                        applying.set(false);
                    }
                }
            })
        };
        Ok(Setting {
            prop,
            inner: Rc::new(SettingInner {
                settings,
                key: key.to_owned(),
                _subscriptions: vec![watch_subscription, write_subscription],
            }),
        })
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

    /// Resets the key to its default (the prop follows the change
    /// notification).
    pub fn reset(&self) -> Result<(), SettingsError> {
        self.inner.settings.reset(&self.inner.key)
    }

    /// Whether the key can be written.
    pub fn is_writable(&self) -> bool {
        self.inner.settings.is_writable(&self.inner.key)
    }
}
